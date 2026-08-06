//! `login`, `logout`, `whoami`.
//!
//! Login is the device-code flow: this process shows a short code, the user
//! approves it in a browser wherever they have one, and we poll until a machine
//! key comes back. See `csp_auth::device` on the API side for why the handoff is
//! split that way.

use anyhow::{bail, Context, Result};

use crate::api::Client;
use crate::config;

/// Sign in.
pub async fn login(with_key: Option<String>, no_browser: bool) -> Result<()> {
    // The non-interactive path, for CI: a key minted in the console and handed
    // over as a secret. Verified before storing, so a typo fails now rather than
    // on some later command.
    if let Some(key) = with_key {
        let client = Client::new(Some(key.clone()))?;
        let session = client
            .session()
            .await
            .context("that key was not accepted")?;
        let workspace_id = session["workspace_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        // Mutate rather than replace: constructing a fresh Config here would
        // discard every configured core, so signing in would silently forget
        // the on-prem servers someone had set up.
        let mut cfg = config::load()?;
        cfg.token = Some(key);
        cfg.workspace_id = Some(workspace_id.clone());
        config::save(&cfg)?;
        println!("Signed in to workspace {workspace_id}.");
        return Ok(());
    }

    let client = Client::new(None)?;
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
    // The server tells us how fast it will tolerate being polled. Honour it
    // rather than picking our own interval — a client that ignores it gets 429s
    // and looks broken to the user.
    let interval = std::time::Duration::from_secs(start.interval.max(1));

    loop {
        if std::time::Instant::now() >= deadline {
            bail!("that sign-in expired before it was approved");
        }
        tokio::time::sleep(interval).await;

        if let Some(grant) = client.device_poll(&start.device_code).await? {
            let mut cfg = config::load()?;
            cfg.token = Some(grant.token);
            cfg.workspace_id = Some(grant.workspace_id.clone());
            config::save(&cfg)?;
            println!();
            println!("Signed in to workspace {}.", grant.workspace_id);
            println!(
                "A key named `cli` now exists on that workspace; revoke it any time \
                 from the console."
            );
            return Ok(());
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

/// Who the stored credential belongs to.
pub async fn whoami(json: bool) -> Result<()> {
    let cfg = config::load()?;
    if cfg.token.is_none() {
        if json {
            println!("{}", serde_json::json!({ "signed_in": false }));
        } else {
            println!("Not signed in. Run `claudeskillspro login`.");
        }
        return Ok(());
    }

    let client = Client::resolve(None)?;
    let session = client.session().await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&session)?);
        return Ok(());
    }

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
