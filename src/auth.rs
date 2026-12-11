//! `login`, `logout`, `whoami`.
//!
//! Login is the device-code flow: this process shows a short code, the user
//! approves it in a browser wherever they have one, and we poll until a machine
//! key comes back. It signs in to — and stores the key on — the core it was
//! pointed at (`--core`, else the selected one, else `cloud`), bound to that
//! core's origin. There is no other place a credential lives.

use anyhow::{bail, Context, Result};

use crate::api::Client;
use crate::config;
use crate::core::Kind;
use crate::hint;

/// Sign in to an AgentSkillsPro core.
pub async fn login(core: Option<&str>, with_key: Option<String>, no_browser: bool) -> Result<()> {
    let cfg = config::load()?;
    let (name, mut target) = cfg.cores().resolve(core)?;
    if target.kind == Kind::Kungfu {
        bail!(
            "`{name}` is a kungfu server, which has no accounts to sign in to. It takes an \
             API key: `asp core add {name} {} --api-key ...`",
            target.url
        );
    }
    // The client signs in without whatever credential the profile held.
    target.clear_credentials();

    // The non-interactive path, for CI: a key minted in the console and handed
    // over as a secret. Verified before storing, so a typo fails now rather than
    // on some later command.
    let (token, workspace_id) = if let Some(key) = with_key {
        let mut probe = target.clone();
        probe.set_token(key.clone(), None);
        let session = Client::for_core(&name, probe)?
            .session()
            .await
            .context("that key was not accepted")?;
        let ws = session["workspace_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        (key, ws)
    } else {
        let client = Client::for_core(&name, target.clone())?;
        let grant = device_flow(&client, no_browser).await?;
        (grant.token, grant.workspace_id)
    };

    // Mutate rather than replace: constructing a fresh Config here would
    // discard every configured core.
    let mut cfg = config::load()?;
    let stored = cfg
        .cores
        .profiles
        .entry(name.clone())
        .or_insert_with(|| target.clone());
    stored.set_token(token, Some(workspace_id.clone()));
    config::save(&cfg)?;

    println!("Signed in to workspace {workspace_id} on `{name}`.");
    Ok(())
}

async fn device_flow(client: &Client, no_browser: bool) -> Result<crate::api::DeviceGrant> {
    let start = client.device_start().await?;

    let url = if no_browser {
        start.verification_uri.clone()
    } else {
        format!("{}?code={}", start.verification_uri, start.user_code)
    };

    println!();
    println!("  Open:  {url}");
    println!("  Code:  {}", start.user_code);
    println!();
    println!("Waiting for approval… (Ctrl-C to cancel)");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(start.expires_in);
    // The server tells us how fast it will tolerate being polled. Honour it.
    let interval = std::time::Duration::from_secs(start.interval.max(1));

    loop {
        if std::time::Instant::now() >= deadline {
            bail!("that sign-in expired before it was approved");
        }
        tokio::time::sleep(interval).await;

        if let Some(grant) = client.device_poll(&start.device_code).await? {
            println!();
            println!(
                "A key named `cli` now exists on that workspace; revoke it any time \
                 from the console."
            );
            return Ok(grant);
        }
    }
}

/// Sign out locally.
///
/// Deliberately does not revoke the key server-side. `logout` on a laptop should
/// not break the same key on a colleague's machine or in CI — revoking is an
/// explicit act, done from the console's keys page.
pub fn logout() -> Result<()> {
    config::clear()?;
    println!("Signed out. The key still exists on the workspace — revoke it in the console if it was lost.");
    Ok(())
}

/// Who the stored credential belongs to, on the selected core.
///
/// A kungfu server has no notion of accounts -- it takes one shared API key --
/// so there is nobody to ask about.
pub async fn whoami(core: Option<&str>, json: bool) -> Result<()> {
    let client = Client::resolve(core)?;

    if client.core_kind() == Kind::Kungfu {
        let signed_in = client.is_authenticated();
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "core": client.core_name(),
                    "kind": "kungfu",
                    "url": client.core_url(),
                    "signed_in": signed_in,
                    "principal": if signed_in { Some("api_key") } else { None },
                }))?
            );
        } else {
            println!(
                "core:       {} (kungfu, {})",
                client.core_name(),
                client.core_url()
            );
            println!(
                "credential: {}",
                if signed_in {
                    "X-API-Key (a kungfu server has no per-user accounts)"
                } else {
                    "none — re-add the core with --api-key"
                }
            );
        }
        return Ok(());
    }

    if !client.is_authenticated() {
        if json {
            println!(
                "{}",
                serde_json::json!({ "signed_in": false, "core": client.core_name() })
            );
        } else {
            println!("Not signed in. Run `{} login`.", hint::asp(core));
        }
        return Ok(());
    }

    let session = client.session().await?;

    if json {
        // The same `signed_in` and `core` fields the signed-out answer has, so
        // a script can test one field whichever way it went.
        let mut out = session.clone();
        if let Some(o) = out.as_object_mut() {
            o.insert("signed_in".into(), true.into());
            o.insert("core".into(), client.core_name().into());
        }
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!("core:       {} ({})", client.core_name(), client.core_url());
    println!(
        "workspace:  {}",
        session["workspace_id"].as_str().unwrap_or("?")
    );
    if let Some(email) = session["email"].as_str() {
        println!("account:    {email}");
    }
    println!(
        "credential: {}",
        session["principal"].as_str().unwrap_or("?")
    );
    Ok(())
}
