//! Stored credentials.
//!
//! One file, `~/.config/agentskillspro/config.toml` (the platform config
//! directory, so `~/Library/Application Support/...` on macOS), holding the
//! machine key the device-login flow granted. Written `0600`: it is a bearer
//! credential, and a world-readable token in a home directory on a shared build
//! box is a real way to lose an account.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// The production API. Overridable with `ASP_API_URL` for local development
/// against a laptop API.
pub const DEFAULT_API_URL: &str = "https://api.agentskillspro.com";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    /// The `aspk_` machine key for the cloud core, when signed in.
    ///
    /// Kept at the top level rather than moved onto the `cloud` profile so that
    /// a config written before cores existed still signs in. `cores()` folds it
    /// into the cloud profile on read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The workspace the token acts in. Cached only so `whoami` can say
    /// something useful while offline; the API is always the authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Configured backends. See `core.rs`.
    #[serde(default, flatten)]
    pub cores: crate::core::Cores,
}

impl Config {
    /// Cores with the top-level cloud credential (from before cores existed) folded in.
    ///
    /// Someone who signed in before this existed has a `token` and no profiles;
    /// they must not have to log in again to keep working.
    pub fn cores(&self) -> crate::core::Cores {
        let mut cores = crate::core::Cores {
            current: self.cores.current.clone(),
            profiles: self.cores.profiles.clone(),
        };
        let cloud = cores
            .profiles
            .entry(crate::core::CLOUD.to_string())
            .or_insert_with(crate::core::Core::cloud);
        if cloud.token.is_none() {
            cloud.token.clone_from(&self.token);
        }
        if cloud.workspace_id.is_none() {
            cloud.workspace_id.clone_from(&self.workspace_id);
        }
        cores
    }
}

/// Directory under the platform config directory.
const CONFIG_DIR: &str = "agentskillspro";

const CONFIG_FILE: &str = "config.toml";

fn base_dir() -> Result<PathBuf> {
    dirs::config_dir().context("cannot find a config directory to store credentials in")
}

fn path_in(base: &Path) -> PathBuf {
    base.join(CONFIG_DIR).join(CONFIG_FILE)
}

pub fn load() -> Result<Config> {
    load_in(&base_dir()?)
}

fn load_in(base: &Path) -> Result<Config> {
    let p = path_in(base);
    // Not being signed in is an ordinary state, not an error: `search` and
    // installing free skills work fine without an account.
    if !p.exists() {
        return Ok(Config::default());
    }
    let raw = std::fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
    toml::from_str(&raw).with_context(|| format!("parse {}", p.display()))
}

pub fn save(cfg: &Config) -> Result<()> {
    save_in(&base_dir()?, cfg)
}

fn save_in(base: &Path, cfg: &Config) -> Result<()> {
    let p = path_in(base);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let body = toml::to_string_pretty(cfg).context("serialise config")?;

    // Create with 0600 from the start rather than writing then chmod-ing: the
    // latter leaves a window where the token is world-readable.
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&p)
            .with_context(|| format!("write {}", p.display()))?;
        f.write_all(body.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(&p, body).with_context(|| format!("write {}", p.display()))?;

    Ok(())
}

/// Forget stored credentials, keeping configured cores.
///
/// Idempotent — signing out twice is not an error.
///
/// Deletes credentials, **not** the file. Removing the file would also forget
/// every on-prem server someone had configured, so `logout` would quietly
/// destroy setup that has nothing to do with being signed in.
pub fn clear() -> Result<()> {
    clear_in(&base_dir()?)
}

fn clear_in(base: &Path) -> Result<()> {
    let p = path_in(base);
    if !p.exists() {
        return Ok(());
    }

    let mut cfg = load_in(base)?;
    cfg.token = None;
    cfg.workspace_id = None;
    for core in cfg.cores.profiles.values_mut() {
        core.token = None;
        core.api_key = None;
        core.workspace_id = None;
    }

    // Nothing left worth keeping: remove the file so a fresh start really is one.
    if cfg.cores.profiles.is_empty() && cfg.cores.current.is_none() {
        std::fs::remove_file(&p).with_context(|| format!("remove {}", p.display()))?;
        return Ok(());
    }
    save_in(base, &cfg)?;
    Ok(())
}

/// The API base URL, honouring `ASP_API_URL`.
pub fn api_url() -> String {
    api_url_with(|k| std::env::var(k).ok())
}

/// [`api_url`] with the environment lookup injected, so tests need not mutate
/// the process-wide environment (which races with every other test thread).
fn api_url_with(lookup: impl Fn(&str) -> Option<String>) -> String {
    lookup("ASP_API_URL")
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_API_URL.to_string())
        .trim_end_matches('/')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_with_no_token_round_trips_without_null_keys() {
        let toml = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(
            !toml.contains("token"),
            "absent fields must be omitted, not null"
        );
        let back: Config = toml::from_str(&toml).unwrap();
        assert!(back.token.is_none());
    }

    /// An environment built from pairs, standing in for `std::env::var`.
    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn api_url_strips_a_trailing_slash() {
        // Otherwise every request path ends up with a double slash, which some
        // proxies normalise and some 404.
        let url = api_url_with(env(&[("ASP_API_URL", "http://localhost:8080/")]));
        assert_eq!(url, "http://localhost:8080");
    }

    #[test]
    fn api_url_defaults_to_production() {
        assert_eq!(api_url_with(env(&[])), DEFAULT_API_URL);
        assert_eq!(api_url_with(env(&[("ASP_API_URL", "")])), DEFAULT_API_URL);
    }

    #[test]
    fn save_writes_0600_under_agentskillspro_and_load_reads_it_back() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = Config {
            token: Some("aspk_x".into()),
            workspace_id: Some("ws".into()),
            ..Config::default()
        };
        save_in(tmp.path(), &cfg).unwrap();

        let p = tmp.path().join("agentskillspro").join(CONFIG_FILE);
        assert!(p.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(
            load_in(tmp.path()).unwrap().token.as_deref(),
            Some("aspk_x")
        );

        clear_in(tmp.path()).unwrap();
        assert!(load_in(tmp.path()).unwrap().token.is_none());
    }
}
