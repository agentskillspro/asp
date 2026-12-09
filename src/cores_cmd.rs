//! `core list | add | use | remove` — managing backends.

use anyhow::{bail, Context, Result};

use crate::config;
use crate::core::{probe, Core, Kind, CLOUD};
use crate::transport;

pub fn list(json: bool) -> Result<()> {
    let cfg = config::load()?;
    let cores = cfg.cores();
    let (current, _) = cores.resolve(None).unwrap_or((CLOUD.into(), Core::cloud()));

    if json {
        // Never the credentials themselves. `--json` output is made to be piped
        // into scripts and CI logs. Say whether one is held instead.
        let redacted: serde_json::Map<String, serde_json::Value> = cores
            .profiles
            .iter()
            .map(|(name, core)| {
                let mut v = serde_json::json!({
                    "url": core.url,
                    "kind": core.kind,
                    "signed_in": core.is_authenticated(),
                    "capabilities": core.capabilities,
                });
                if core.has_stale_credential() {
                    v["stale_credential"] = true.into();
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
        let auth = if core.is_authenticated() {
            ""
        } else if core.has_stale_credential() {
            "  (credential issued for a different URL; not sent)"
        } else {
            "  (not signed in)"
        };
        println!(
            "{marker} {name:<12} {:<16} {}{auth}",
            core.kind.name(),
            core.url
        );
    }
    Ok(())
}

/// A profile name: it is typed after `--core` and printed in suggested
/// commands, so it is kept to characters that need no quoting.
fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !ok {
        bail!("core names use letters, digits, `-` and `_` (at most 64), e.g. `work`");
    }
    Ok(())
}

/// Add a core, probing it so a typo in the URL fails now rather than on the
/// next command. Re-adding an existing name replaces it — credential included.
pub async fn add(
    name: &str,
    url: &str,
    api_key: Option<String>,
    token: Option<String>,
) -> Result<()> {
    check_name(name)?;
    let url = url.trim_end_matches('/').to_string();
    // Before anything is sent: https, or plain http to this machine only.
    transport::check_url(&url, "core URL")?;

    let mut cfg = config::load()?;
    let http = transport::api_client(std::time::Duration::from_secs(15))?;
    let probed = probe(&http, Core::at(url.clone(), Kind::default()), true)
        .await
        .with_context(|| format!("could not add `{name}`"))?;

    // Refuse a credential that does not match what the server turned out to
    // be, rather than storing it where it will never be sent.
    let mut core = probed;
    match core.kind {
        Kind::Kungfu if token.is_some() && api_key.is_none() => bail!(
            "{url} is a kungfu server, which authenticates with --api-key, not an \
             AgentSkillsPro token. Nothing was saved."
        ),
        Kind::AgentSkillsPro if api_key.is_some() && token.is_none() => bail!(
            "{url} is an AgentSkillsPro API, which authenticates with an aspk_ token, \
             not --api-key. Run `asp --core {name} login` against it instead. Nothing was saved."
        ),
        Kind::Kungfu => {
            if let Some(k) = api_key {
                core.set_api_key(k);
            }
        }
        Kind::AgentSkillsPro => {
            if let Some(t) = token {
                core.set_token(t, None);
            }
        }
    }

    let kind = core.kind;
    let caps: Vec<&str> = core.capabilities.iter().map(|c| c.name()).collect();
    let caps = caps.join(", ");

    // Adding a core does not select it: `core use` does. Otherwise `core add
    // work ...` would silently redirect every later `publish` and `install`.
    cfg.cores.profiles.insert(name.to_string(), core);
    config::save(&cfg)?;

    println!("Added `{name}` -> {url} ({}).", kind.name());
    println!("supports: {caps}");
    println!("Use it with `--core {name}`, or make it the default with `asp core use {name}`.");
    Ok(())
}

pub fn use_core(name: &str) -> Result<()> {
    let mut cfg = config::load()?;
    if !cfg.cores().profiles.contains_key(name) {
        bail!("no core called `{name}` — see `asp core list`");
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
