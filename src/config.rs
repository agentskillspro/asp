//! Stored credentials.
//!
//! One file, `~/.config/agentskillspro/config.toml` (the platform config
//! directory, so `~/Library/Application Support/...` on macOS), holding the
//! machine key the device-login flow granted. Written `0600`: it is a bearer
//! credential, and a world-readable token in a home directory on a shared build
//! box is a real way to lose an account.
//!
//! Before the rename the file lived under a `claudeskillspro/` directory. It is
//! still read from there when the new one does not exist, and the first write
//! moves it, so nobody has to sign in again.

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
    /// Cores with the legacy top-level cloud credential folded in.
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

/// Directory names under the platform config directory, newest first. Writes
/// always go to the first; the others are only read, and only when the first
/// holds no config yet.
const CONFIG_DIRS: &[&str] = &[
    "agentskillspro",
    "claudeskillspro", // legacy: pre-rename location, read and migrated
];

const CONFIG_FILE: &str = "config.toml";

fn base_dir() -> Result<PathBuf> {
    dirs::config_dir().context("cannot find a config directory to store credentials in")
}

/// Where the config is written.
fn write_path_in(base: &Path) -> PathBuf {
    base.join(CONFIG_DIRS[0]).join(CONFIG_FILE)
}

/// Where the config is read from: the current location if it exists, else the
/// first legacy one that does, else the current location.
fn read_path_in(base: &Path) -> PathBuf {
    CONFIG_DIRS
        .iter()
        .map(|d| base.join(d).join(CONFIG_FILE))
        .find(|p| p.exists())
        .unwrap_or_else(|| write_path_in(base))
}

pub fn load() -> Result<Config> {
    load_in(&base_dir()?)
}

fn load_in(base: &Path) -> Result<Config> {
    let p = read_path_in(base);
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
    let p = write_path_in(base);
    // Reading from a legacy location means this write is the migration.
    let legacy = Some(read_path_in(base)).filter(|r| *r != p && r.exists());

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

    // Remove the old file once the new one is safely written. Leaving it would
    // leave a second copy of the credential behind, and `logout` (which deletes
    // the new file when nothing is left in it) would bring it back to life.
    if let Some(old) = legacy {
        std::fs::remove_file(&old).with_context(|| format!("remove {}", old.display()))?;
        // Only succeeds when nothing else lives there, which is the point.
        if let Some(dir) = old.parent() {
            let _ = std::fs::remove_dir(dir);
        }
        eprintln!("note: moved {} to {}", old.display(), p.display());
    }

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
    let p = read_path_in(base);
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

/// An `ASP_<name>` environment variable, falling back to the pre-rename
/// `CSP_<name>`. Empty values count as unset.
pub fn env_var(name: &str) -> Option<String> {
    env_var_with(name, |k| std::env::var(k).ok())
}

/// [`env_var`] with the lookup injected, so tests need not mutate the
/// process-wide environment (which races with every other test thread).
fn env_var_with(name: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    let get = |k: String| lookup(&k).filter(|v| !v.trim().is_empty());
    get(format!("ASP_{name}")).or_else(|| get(format!("CSP_{name}"))) // legacy: CSP_* env
}

/// The API base URL, honouring `ASP_API_URL` (or the legacy `CSP_API_URL`).
pub fn api_url() -> String {
    api_url_with(|k| std::env::var(k).ok())
}

fn api_url_with(lookup: impl Fn(&str) -> Option<String>) -> String {
    env_var_with("API_URL", lookup)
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
    fn asp_env_wins_and_legacy_csp_env_is_still_honoured() {
        // legacy: CSP_* names predate the rename.
        let both = env(&[("ASP_API_URL", "http://new"), ("CSP_API_URL", "http://old")]);
        assert_eq!(api_url_with(both), "http://new");
        let old = env(&[("CSP_API_URL", "http://old/")]);
        assert_eq!(api_url_with(old), "http://old");

        let key = env(&[("CSP_API_KEY", "cspk_x")]);
        assert_eq!(env_var_with("API_KEY", key).as_deref(), Some("cspk_x"));
        let core = env(&[("ASP_CORE", "work"), ("CSP_CORE", "cloud")]);
        assert_eq!(env_var_with("CORE", core).as_deref(), Some("work"));
        // An empty new variable does not hide a set old one.
        let empty = env(&[("ASP_CORE", ""), ("CSP_CORE", "cloud")]);
        assert_eq!(env_var_with("CORE", empty).as_deref(), Some("cloud"));
    }

    fn signed_in() -> Config {
        Config {
            token: Some("cspk_legacy".into()),
            workspace_id: Some("ws".into()),
            ..Config::default()
        }
    }

    fn legacy_path(base: &Path) -> PathBuf {
        base.join("claudeskillspro").join(CONFIG_FILE) // legacy: pre-rename dir
    }

    fn write_legacy(base: &Path, cfg: &Config) {
        let old = legacy_path(base);
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, toml::to_string_pretty(cfg).unwrap()).unwrap();
    }

    #[test]
    fn a_config_in_the_legacy_directory_is_read() {
        let tmp = tempfile::tempdir().unwrap();
        write_legacy(tmp.path(), &signed_in());
        let cfg = load_in(tmp.path()).unwrap();
        assert_eq!(cfg.token.as_deref(), Some("cspk_legacy"));
    }

    #[test]
    fn the_new_directory_wins_over_the_legacy_one() {
        let tmp = tempfile::tempdir().unwrap();
        write_legacy(tmp.path(), &signed_in());
        save_in(
            tmp.path(),
            &Config {
                token: Some("aspk_new".into()),
                ..Config::default()
            },
        )
        .unwrap();
        assert_eq!(
            load_in(tmp.path()).unwrap().token.as_deref(),
            Some("aspk_new")
        );
    }

    #[test]
    fn a_write_migrates_the_legacy_config_to_the_new_directory() {
        let tmp = tempfile::tempdir().unwrap();
        write_legacy(tmp.path(), &signed_in());

        let cfg = load_in(tmp.path()).unwrap();
        save_in(tmp.path(), &cfg).unwrap();

        let new = tmp.path().join("agentskillspro").join(CONFIG_FILE);
        assert!(new.is_file(), "writes go to the new directory");
        assert!(
            !legacy_path(tmp.path()).exists(),
            "the old copy of the credential must not linger"
        );
        assert!(
            !legacy_path(tmp.path()).parent().unwrap().exists(),
            "an emptied legacy directory is tidied away"
        );
        assert_eq!(
            load_in(tmp.path()).unwrap().token.as_deref(),
            Some("cspk_legacy")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&new).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn logout_from_a_legacy_config_does_not_leave_the_token_behind() {
        let tmp = tempfile::tempdir().unwrap();
        write_legacy(tmp.path(), &signed_in());
        clear_in(tmp.path()).unwrap();
        assert!(load_in(tmp.path()).unwrap().token.is_none());
    }
}
