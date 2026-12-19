//! Stored configuration and credentials.
//!
//! One file, `<config dir>/agentskillspro/config.toml` (`$XDG_CONFIG_HOME` or
//! `~/.config` on Linux, `~/Library/Application Support` on macOS,
//! `%APPDATA%` on Windows), holding the configured cores. `ASP_CONFIG_DIR`
//! replaces the whole `<config dir>/agentskillspro` directory — for CI, test
//! sandboxes and anyone who keeps per-project credentials. Credentials live on
//! the profile they belong to and nowhere else — see `core.rs` for why.
//!
//! # Protection
//!
//! The file holds bearer credentials, so:
//!
//! - **Unix**: it is created `0600` (the private temporary file it is written to
//!   is created that way, so there is no world-readable window), an existing
//!   file found with looser permissions is tightened on read, and a directory
//!   created here is `0700`.
//! - **Windows**: no explicit ACL is set. The file inherits the ACL of the
//!   user's `%APPDATA%` profile directory, which by default grants access only
//!   to that user, SYSTEM and Administrators.
//! - **Everywhere**: every save writes a complete new file next to the old one
//!   and renames it into place, so an interrupted save leaves either the old
//!   config or the new one, never a truncated one; and a config path that is a
//!   symlink is refused rather than followed, so a planted link cannot redirect
//!   credentials into some other file.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// The production API. Overridable with `ASP_API_URL` for local development
/// against a laptop API; it is the URL of the `cloud` profile until that
/// profile is stored.
pub const DEFAULT_API_URL: &str = "https://api.agentskillspro.com";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    /// Default target for commands that work with local skills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<crate::skills_dir::Agent>,
    /// Configured backends. See `core.rs`.
    #[serde(default, flatten)]
    pub cores: crate::core::Cores,
}

impl Config {
    /// The configured cores, plus the built-in `cloud` one when it has not been
    /// stored yet.
    pub fn cores(&self) -> crate::core::Cores {
        let mut cores = self.cores.clone();
        cores
            .profiles
            .entry(crate::core::CLOUD.to_string())
            .or_insert_with(crate::core::Core::cloud);
        cores
    }
}

/// Directory under the platform config directory.
const CONFIG_DIR: &str = "agentskillspro";

const CONFIG_FILE: &str = "config.toml";

/// The directory holding `config.toml`.
fn base_dir() -> Result<PathBuf> {
    if let Some(d) = std::env::var_os("ASP_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(d));
    }
    Ok(dirs::config_dir()
        .context("cannot find a config directory to store credentials in; set ASP_CONFIG_DIR")?
        .join(CONFIG_DIR))
}

fn path_in(dir: &Path) -> PathBuf {
    dir.join(CONFIG_FILE)
}

/// Where the config lives, for `doctor`.
pub fn path() -> Result<PathBuf> {
    Ok(path_in(&base_dir()?))
}

pub fn load() -> Result<Config> {
    load_in(&base_dir()?)
}

/// Refuse a config path that is anything but a regular file.
fn check_not_link(p: &Path) -> Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_symlink() => bail!(
            "{} is a symlink. It holds credentials, so asp refuses to follow it; \
             replace it with a regular file.",
            p.display()
        ),
        Ok(m) if !m.file_type().is_file() => bail!("{} is not a regular file", p.display()),
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("stat {}", p.display())),
    }
}

fn load_in(base: &Path) -> Result<Config> {
    let p = path_in(base);
    // Not being signed in is an ordinary state, not an error: `search` and
    // installing free skills work fine without an account.
    let Some(meta) = check_not_link(&p)? else {
        return Ok(Config::default());
    };
    tighten(&p, &meta)?;
    let raw = std::fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
    toml::from_str(&raw).with_context(|| format!("parse {}", p.display()))
}

/// Bring an existing config's permissions back to 0600 (Unix).
#[cfg(unix)]
fn tighten(p: &Path, meta: &std::fs::Metadata) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if meta.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("restrict {} to 0600", p.display()))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn tighten(_: &Path, _: &std::fs::Metadata) -> Result<()> {
    Ok(())
}

pub fn save(cfg: &Config) -> Result<()> {
    save_in(&base_dir()?, cfg)
}

fn save_in(base: &Path, cfg: &Config) -> Result<()> {
    let p = path_in(base);
    let dir = p.parent().expect("config path has a parent");
    if !dir.exists() {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            b.mode(0o700);
        }
        b.create(dir)
            .with_context(|| format!("create {}", dir.display()))?;
    }
    check_not_link(&p)?;
    let body = toml::to_string_pretty(cfg).context("serialise config")?;

    // `tempfile` creates the file exclusively and 0600 on Unix, so the
    // credential is never readable by anyone else, not even briefly.
    let mut tmp = tempfile::Builder::new()
        .prefix(".config.toml~")
        .tempfile_in(dir)
        .with_context(|| format!("write {}", p.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(body.as_bytes())
        .with_context(|| format!("write {}", p.display()))?;
    tmp.as_file()
        .sync_all()
        .with_context(|| format!("write {}", p.display()))?;
    tmp.persist(&p)
        .map_err(|e| e.error)
        .with_context(|| format!("replace {}", p.display()))?;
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
    if check_not_link(&p)?.is_none() {
        return Ok(());
    }

    let mut cfg = load_in(base)?;
    for core in cfg.cores.profiles.values_mut() {
        core.clear_credentials();
    }
    save_in(base, &cfg)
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
    use crate::core::{Core, CLOUD};

    /// An environment built from pairs, standing in for `std::env::var`.
    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    fn signed_in() -> Config {
        let mut cfg = Config::default();
        let mut core = Core {
            url: "https://api.example".into(),
            ..Core::cloud()
        };
        core.set_token("aspk_x".into(), Some("ws".into()));
        cfg.cores.profiles.insert(CLOUD.into(), core);
        cfg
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
    fn a_top_level_token_is_not_a_credential() {
        // Credentials live on profiles only; an old top-level `token` must not
        // be folded into whatever profile happens to be called `cloud`.
        let cfg: Config = toml::from_str(
            "token = \"aspk_old\"\n[profiles.cloud]\nurl = \"https://elsewhere.example\"\n",
        )
        .unwrap();
        let (_, cloud) = cfg.cores().resolve(None).unwrap();
        assert!(cloud.token.is_none());
        assert!(!toml::to_string(&cfg).unwrap().contains("aspk_old"));
    }

    #[test]
    fn save_writes_0600_atomically_and_load_reads_it_back() {
        let tmp = tempfile::tempdir().unwrap();
        save_in(&tmp.path().join("agentskillspro"), &signed_in()).unwrap();

        let p = tmp.path().join("agentskillspro").join(CONFIG_FILE);
        assert!(p.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let dir_mode = std::fs::metadata(p.parent().unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(dir_mode & 0o777, 0o700);
        }
        // Nothing but the config itself is left in the directory.
        let names: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, [CONFIG_FILE]);

        let back = load_in(&tmp.path().join("agentskillspro")).unwrap();
        assert_eq!(back.cores.profiles[CLOUD].token.as_deref(), Some("aspk_x"));

        clear_in(&tmp.path().join("agentskillspro")).unwrap();
        assert!(load_in(&tmp.path().join("agentskillspro"))
            .unwrap()
            .cores
            .profiles[CLOUD]
            .token
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn loose_permissions_on_an_existing_config_are_tightened() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        save_in(&tmp.path().join("agentskillspro"), &signed_in()).unwrap();
        let p = tmp.path().join("agentskillspro").join(CONFIG_FILE);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        load_in(&tmp.path().join("agentskillspro")).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_config_is_refused_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tmp.path().join("victim");
        std::fs::write(&victim, "precious").unwrap();
        let dir = tmp.path().join("agentskillspro");
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(&victim, dir.join(CONFIG_FILE)).unwrap();
        assert!(save_in(&tmp.path().join("agentskillspro"), &signed_in()).is_err());
        assert!(load_in(&tmp.path().join("agentskillspro")).is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
    }
}
