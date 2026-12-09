//! `core list | add | use | remove` — managing backends.

use anyhow::{bail, Context, Result};

use crate::config;
use crate::core::{probe, Capability, Core, Kind, CLOUD};

pub fn list(json: bool) -> Result<()> {
    let cfg = config::load()?;
    let cores = cfg.cores();
    let (current, _) = cores.resolve(None).unwrap_or((CLOUD.into(), Core::cloud()));

    if json {
        // Never the credentials themselves. `--json` output is made to be piped
        // into scripts and CI logs, and this used to print every stored cspk_
        // token and kungfu API key in the clear. Say whether one is held instead.
        let redacted: serde_json::Map<String, serde_json::Value> = cores
            .profiles
            .iter()
            .map(|(name, core)| {
                let mut v = serde_json::to_value(core).unwrap_or_default();
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("token");
                    obj.remove("api_key");
                    obj.insert("signed_in".into(), core.is_authenticated().into());
                }
                (name.clone(), v)
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "current": current,
                "cores": redacted,
            }))?
        );
        return Ok(());
    }

    for (name, core) in &cores.profiles {
        let marker = if *name == current { "*" } else { " " };
        let kind = match core.kind {
            Kind::ClaudeSkillPro => "claudeskillspro",
            Kind::Kungfu => "kungfu",
        };
        let auth = if core.is_authenticated() {
            ""
        } else {
            "  (not signed in)"
        };
        println!("{marker} {name:<12} {kind:<16} {}{auth}", core.url);
    }
    Ok(())
}

/// Add a core, probing it so a typo in the URL fails now rather than on the
/// next command.
pub async fn add(
    name: &str,
    url: &str,
    api_key: Option<String>,
    token: Option<String>,
) -> Result<()> {
    let mut cfg = config::load()?;
    let url = url.trim_end_matches('/').to_string();

    let http = reqwest::Client::builder()
        .user_agent(concat!("claudeskillspro/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(15))
        .build()?;

    let probed = probe(
        &http,
        Core {
            url: url.clone(),
            kind: Kind::default(),
            token,
            api_key,
            workspace_id: None,
            capabilities: Vec::new(),
            probed_at: None,
        },
    )
    .await
    .with_context(|| format!("could not add `{name}`"))?;

    // Warn on a credential that does not match what the server turned out to
    // be, rather than storing it where it will never be sent.
    match probed.kind {
        Kind::Kungfu if probed.token.is_some() && probed.api_key.is_none() => {
            bail!(
                "{url} is a kungfu server, which authenticates with --api-key, not a \
                 ClaudeSkillPro token. Nothing was saved."
            )
        }
        Kind::ClaudeSkillPro if probed.api_key.is_some() && probed.token.is_none() => {
            bail!(
                "{url} is a ClaudeSkillPro API, which authenticates with a cspk_ token, \
                 not --api-key. Run `claudeskillspro login` against it instead. Nothing was saved."
            )
        }
        _ => {}
    }

    let kind = probed.kind;
    let caps: Vec<&str> = probed
        .capabilities
        .iter()
        .map(|c| match c {
            Capability::Search => "search",
            Capability::Install => "install",
            Capability::Publish => "publish",
            Capability::Purchase => "purchase",
            Capability::Rate => "rate",
            Capability::Execute => "execute",
        })
        .collect();

    // Adding a core does not select it. It used to, whenever nothing had been
    // selected explicitly -- which is the normal state for someone using the
    // default cloud core -- so `core add work ...` silently redirected every
    // later `publish` and `install` to a different server. Selecting is
    // `core use`, as the README says.
    cfg.cores.profiles.insert(name.to_string(), probed);
    config::save(&cfg)?;

    println!(
        "Added `{name}` -> {url} ({}).",
        match kind {
            Kind::ClaudeSkillPro => "claudeskillspro",
            Kind::Kungfu => "kungfu",
        }
    );
    println!("supports: {}", caps.join(", "));
    println!("Use it with `--core {name}`, or make it the default with `claudeskillspro core use {name}`.");
    Ok(())
}

pub fn use_core(name: &str) -> Result<()> {
    let mut cfg = config::load()?;
    if !cfg.cores().profiles.contains_key(name) {
        bail!("no core called `{name}` — see `claudeskillspro core list`");
    }
    cfg.cores.current = Some(name.to_string());
    config::save(&cfg)?;
    println!("Now using `{name}`.");
    Ok(())
}

pub fn remove(name: &str) -> Result<()> {
    let mut cfg = config::load()?;
    if cfg.cores.profiles.remove(name).is_none() {
        bail!("no core called `{name}`");
    }
    // Clear the selection rather than leaving it dangling, so the next command
    // falls back to cloud explicitly instead of erroring.
    if cfg.cores.current.as_deref() == Some(name) {
        cfg.cores.current = None;
    }
    config::save(&cfg)?;
    println!("Removed `{name}`.");
    Ok(())
}
