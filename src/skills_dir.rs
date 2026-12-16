//! Where skills go, and how they get there without ever being half-installed.
//!
//! An explicit directory or CLAUDE_SKILLS_DIR overrides agent selection.
//! Prefer an existing project directory, otherwise use the agent's user
//! directory. Never create a project directory just because asp ran there.
//!
//! # Replacing a skill
//!
//! Every change to `<root>/<slug>` happens under a per-skill lock
//! (`<root>/.<slug>~lock`), so two `asp` processes never interleave on one
//! skill. A new version is unpacked into a unique staging directory
//! (`.<slug>~incoming-XXXXXX`) next to the destination, then swapped in with
//! renames: the old install moves aside to `.<slug>~old-XXXXXX`, the new one
//! moves into place, and only then is the old one deleted. If the second rename
//! fails the old install is moved back. If the process dies between the two,
//! the next command to take the lock finds the `~old` directory with no live
//! install beside it and restores it. At no point is there a partially
//! written skill at `<root>/<slug>` for Claude Code to load.
//!
//! `~` cannot occur in a slug, so these names can never collide with a skill.

use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::slug::SkillSlug;

/// The filename of the receipt written beside an installed skill.
///
/// Its presence is what makes an install reversible and re-runnable: it records
/// that *we* put the directory there, so uninstall knows what it may delete and
/// install knows what it may replace. Reserved: a bundle containing a file of
/// this name is refused.
pub const RECEIPT: &str = ".agentskillspro.json";

/// Where an installed skill came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// The profile name it was installed through, so `upgrade` asks the same one.
    pub core: String,
    /// That profile's normalised origin (`https://host[:port]`) at install time.
    /// The stable identity: a profile can be re-pointed, an origin cannot.
    pub origin: String,
}

/// What we recorded when installing a skill.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    /// Marketplace slug. Must match the directory name for the receipt to count.
    pub slug: String,
    /// Exact version installed — not "latest", so a reinstall is reproducible.
    pub version: String,
    /// RFC 3339 timestamp.
    pub installed_at: String,
    /// sha256 of the bundle, as verified at install time (cloud cores).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Key that signed the bundle, when the core signs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<String>,
    /// Held at this version — `upgrade` skips it and says so.
    ///
    /// On the receipt rather than in a central index, like everything else here.
    /// The receipt lives *in* the directory, so deleting the directory is the
    /// uninstall and nothing can drift.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Dependencies detected at install time (`skill:x`, `python:y`, `system:z`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    /// Which core it came from.
    pub source: Source,
}

#[derive(Debug, Clone, Copy, Default, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    #[default]
    Claude,
    Codex,
    Opencode,
    Gemini,
    Cursor,
}

impl Agent {
    // Project and user paths relative to the working directory and home.
    fn paths(self) -> (&'static str, &'static str) {
        match self {
            // https://code.claude.com/docs/en/skills
            Self::Claude => (".claude/skills", ".claude/skills"),
            // https://developers.openai.com/codex/skills/
            Self::Codex => (".agents/skills", ".agents/skills"),
            // https://opencode.ai/docs/skills/
            Self::Opencode => (".opencode/skills", ".config/opencode/skills"),
            // https://geminicli.com/docs/cli/skills/
            Self::Gemini => (".gemini/skills", ".gemini/skills"),
            // https://cursor.com/docs/context/skills
            Self::Cursor => (".cursor/skills", ".cursor/skills"),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Opencode => "OpenCode",
            Self::Gemini => "Gemini",
            Self::Cursor => "Cursor",
        }
    }

    fn resolve_in(self, cwd: &Path, home: Option<&Path>) -> Result<PathBuf> {
        let (project, user) = self.paths();
        let local = cwd.join(project);
        if local.is_dir() {
            return Ok(local);
        }
        Ok(home
            .context("cannot find a home directory. Pass --dir or set CLAUDE_SKILLS_DIR")?
            .join(user))
    }
}

#[derive(clap::Args, Default)]
pub struct Target {
    /// Override the skills directory for this command.
    #[arg(long)]
    dir: Option<PathBuf>,
    /// Select a skills directory by agent (overrides ASP_AGENT and config).
    #[arg(long, value_enum)]
    agent: Option<Agent>,
}

impl Target {
    pub fn resolve(&self) -> Result<PathBuf> {
        if let Some(dir) = &self.dir {
            return Ok(dir.clone());
        }
        if let Some(env) = std::env::var_os("CLAUDE_SKILLS_DIR").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(env));
        }
        let agent = if let Some(agent) = self.agent {
            agent
        } else if let Some(name) = std::env::var_os("ASP_AGENT").filter(|v| !v.is_empty()) {
            Agent::from_str(&name.to_string_lossy(), false)
                .map_err(|e| anyhow::anyhow!("ASP_AGENT: {e}"))?
        } else {
            crate::config::load()?.agent.unwrap_or_default()
        };
        agent.resolve_in(Path::new(""), dirs::home_dir().as_deref())
    }
}

#[derive(Serialize)]
pub struct Directory {
    pub agent: Agent,
    pub scope: &'static str,
    pub path: PathBuf,
    pub exists: bool,
    pub installed: Option<usize>,
}

pub fn count_installed(root: &Path) -> Option<usize> {
    let mut count = 0;
    for entry in std::fs::read_dir(root).ok()? {
        let name = entry.ok()?.file_name();
        if let Ok(slug) = SkillSlug::parse(&name.to_string_lossy()) {
            if installed(root, &slug).is_some() {
                count += 1;
            }
        }
    }
    Some(count)
}

pub fn directories() -> Vec<Directory> {
    let home = dirs::home_dir();
    let mut result = Vec::new();
    for &agent in Agent::value_variants() {
        let (project, user) = agent.paths();
        let paths = [
            ("project", Some(PathBuf::from(project))),
            ("user", home.as_ref().map(|h| h.join(user))),
        ];
        for (scope, path) in paths {
            if let Some(path) = path {
                result.push(Directory {
                    agent,
                    scope,
                    exists: path.is_dir(),
                    installed: count_installed(&path),
                    path,
                });
            }
        }
    }
    result
}

/// Read the receipt in `dir`, if there is a well-formed one. The receipt must
/// be a regular file: a symlink named like a receipt is not ours.
pub fn read_receipt(dir: &Path) -> Option<Receipt> {
    let p = dir.join(RECEIPT);
    let meta = std::fs::symlink_metadata(&p).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()
}

/// The receipt of the skill installed as `slug` under `root` — only if
/// `<root>/<slug>` is a real directory (not a symlink) and its receipt names
/// that slug.
pub fn installed(root: &Path, slug: &SkillSlug) -> Option<Receipt> {
    let dir = root.join(slug);
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    if !meta.file_type().is_dir() {
        return None;
    }
    read_receipt(&dir).filter(|r| r.slug == slug.as_str())
}

/// What occupies `<root>/<slug>`.
pub enum Occupant {
    Nothing,
    /// Installed by asp, with a matching receipt.
    Ours(Box<Receipt>),
    /// Something else: a hand-written skill, a symlink, a file.
    Foreign,
}

pub fn occupant(root: &Path, slug: &SkillSlug) -> Occupant {
    if std::fs::symlink_metadata(root.join(slug)).is_err() {
        return Occupant::Nothing;
    }
    match installed(root, slug) {
        Some(r) => Occupant::Ours(Box::new(r)),
        None => Occupant::Foreign,
    }
}

/// Write a receipt into a freshly staged directory. Create-new: if anything at
/// all is already at that name, this fails rather than writing through it.
pub fn write_new_receipt(dir: &Path, receipt: &Receipt) -> Result<()> {
    use std::io::Write as _;
    let p = dir.join(RECEIPT);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&p)
        .with_context(|| format!("write {}", p.display()))?;
    f.write_all(serde_json::to_string_pretty(receipt)?.as_bytes())
        .with_context(|| format!("write {}", p.display()))
}

/// Replace the receipt of an installed skill (`pin`/`unpin`): written to a
/// private temporary file in the same directory and renamed over the old one,
/// so a crash never leaves a truncated receipt, and a symlink planted at the
/// receipt's name is replaced rather than written through.
pub fn rewrite_receipt(dir: &Path, receipt: &Receipt) -> Result<()> {
    use std::io::Write as _;
    let mut tmp = tempfile::Builder::new()
        .prefix(".receipt~")
        .tempfile_in(dir)
        .with_context(|| format!("write a receipt in {}", dir.display()))?;
    tmp.write_all(serde_json::to_string_pretty(receipt)?.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(RECEIPT))
        .map_err(|e| e.error)
        .with_context(|| format!("replace the receipt in {}", dir.display()))?;
    Ok(())
}

/// An exclusive lock on one skill's directory, released on drop.
pub struct SkillLock {
    _file: File,
}

/// Take the lock for `slug`, waiting while another `asp` holds it. Also
/// recovers from an install that was interrupted mid-swap.
pub fn lock(root: &Path, slug: &SkillSlug) -> Result<SkillLock> {
    std::fs::create_dir_all(root).with_context(|| format!("create {}", root.display()))?;
    let path = root.join(format!(".{slug}~lock"));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            eprintln!("waiting for another asp process working on `{slug}`…");
            file.lock()
                .with_context(|| format!("lock {}", path.display()))?;
        }
        Err(std::fs::TryLockError::Error(e)) => {
            return Err(e).with_context(|| format!("lock {}", path.display()))
        }
    }
    recover(root, slug);
    Ok(SkillLock { _file: file })
}

/// Clean up after an interrupted install. Called with the lock held, so no
/// other process is mid-way through one.
fn recover(root: &Path, slug: &SkillSlug) {
    let target = root.join(slug);
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let incoming = format!(".{slug}~incoming-");
    let old = format!(".{slug}~old-");
    let mut olds = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with(&incoming) {
            std::fs::remove_dir_all(e.path()).ok();
        } else if name.starts_with(&old) {
            olds.push(e.path());
        }
    }
    for o in olds {
        let restorable = std::fs::symlink_metadata(&target).is_err()
            && read_receipt(&o).is_some_and(|r| r.slug == slug.as_str());
        if restorable && std::fs::rename(&o, &target).is_ok() {
            eprintln!("note: restored `{slug}` after an interrupted install");
            continue;
        }
        std::fs::remove_dir_all(&o).ok();
    }
}

/// A fresh, unique, empty staging directory for `slug`, next to where it will
/// be installed (same filesystem, so the final move is a rename). Removed on
/// drop unless committed.
pub fn staging(_lock: &SkillLock, root: &Path, slug: &SkillSlug) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(&format!(".{slug}~incoming-"))
        .tempdir_in(root)
        .with_context(|| format!("create a staging directory in {}", root.display()))
}

/// Move `staged` into place as `<root>/<slug>`, replacing whatever asp
/// installed there before. The caller holds the lock and has checked that the
/// current occupant, if any, is ours.
pub fn commit(
    _lock: &SkillLock,
    root: &Path,
    slug: &SkillSlug,
    staged: tempfile::TempDir,
) -> Result<()> {
    let target = root.join(slug);
    let staged = staged.keep();

    let backup = if std::fs::symlink_metadata(&target).is_ok() {
        let backup = aside(root, slug)?;
        if let Err(e) = std::fs::rename(&target, &backup) {
            std::fs::remove_dir_all(&staged).ok();
            return Err(e).with_context(|| format!("move the old {} aside", target.display()));
        }
        Some(backup)
    } else {
        None
    };

    if let Err(e) = std::fs::rename(&staged, &target) {
        if let Some(b) = &backup {
            std::fs::rename(b, &target).ok();
        }
        std::fs::remove_dir_all(&staged).ok();
        return Err(e).with_context(|| format!("move into place: {}", target.display()));
    }
    if let Some(b) = backup {
        if let Err(e) = std::fs::remove_dir_all(&b) {
            eprintln!(
                "warning: could not remove the previous version at {}: {e}",
                b.display()
            );
        }
    }
    Ok(())
}

/// Remove `<root>/<slug>`: moved aside first, so an interrupted delete never
/// leaves a half-deleted skill where Claude Code would load it.
pub fn remove(_lock: &SkillLock, root: &Path, slug: &SkillSlug) -> Result<()> {
    let target = root.join(slug);
    let gone = aside(root, slug)?;
    std::fs::rename(&target, &gone).with_context(|| format!("remove {}", target.display()))?;
    std::fs::remove_dir_all(&gone).with_context(|| format!("remove {}", gone.display()))
}

/// A unique, currently unused `.<slug>~old-XXXXXX` path.
fn aside(root: &Path, slug: &SkillSlug) -> Result<PathBuf> {
    let reserved = tempfile::Builder::new()
        .prefix(&format!(".{slug}~old-"))
        .tempdir_in(root)
        .with_context(|| format!("create a directory in {}", root.display()))?;
    // Renaming a directory onto an existing (even empty) one is not portable,
    // so free the unique name again; the lock keeps it ours.
    let p = reserved.path().to_path_buf();
    reserved.close().ok();
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slug(s: &str) -> SkillSlug {
        SkillSlug::parse(s).unwrap()
    }

    pub(crate) fn receipt(s: &str, v: &str) -> Receipt {
        Receipt {
            slug: s.into(),
            version: v.into(),
            installed_at: "2026-01-01T00:00:00Z".into(),
            sha256: None,
            signed_by: None,
            pinned: false,
            dependencies: vec![],
            source: Source {
                core: "cloud".into(),
                origin: "https://api.example".into(),
            },
        }
    }

    fn stage(l: &SkillLock, root: &Path, s: &str, v: &str) -> tempfile::TempDir {
        let st = staging(l, root, &slug(s)).unwrap();
        std::fs::write(st.path().join("SKILL.md"), v).unwrap();
        write_new_receipt(st.path(), &receipt(s, v)).unwrap();
        st
    }

    #[test]
    fn project_and_user_paths_for_each_agent() {
        for (agent, project, user) in [
            (Agent::Claude, ".claude/skills", ".claude/skills"),
            (Agent::Codex, ".agents/skills", ".agents/skills"),
            (
                Agent::Opencode,
                ".opencode/skills",
                ".config/opencode/skills",
            ),
            (Agent::Gemini, ".gemini/skills", ".gemini/skills"),
            (Agent::Cursor, ".cursor/skills", ".cursor/skills"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let cwd = tmp.path().join("repo");
            let home = tmp.path().join("home");
            assert_eq!(
                agent.resolve_in(&cwd, Some(&home)).unwrap(),
                home.join(user)
            );
            std::fs::create_dir_all(cwd.join(project)).unwrap();
            assert_eq!(agent.resolve_in(&cwd, None).unwrap(), cwd.join(project));
        }
    }

    #[test]
    fn explicit_dir_wins_over_everything() {
        let p = PathBuf::from("/tmp/somewhere");
        assert_eq!(
            Target {
                dir: Some(p.clone()),
                agent: Some(Agent::Cursor)
            }
            .resolve()
            .unwrap(),
            p
        );
    }

    #[test]
    fn a_directory_is_ours_only_with_a_matching_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a");
        std::fs::create_dir(&dir).unwrap();
        assert!(matches!(
            occupant(tmp.path(), &slug("a")),
            Occupant::Foreign
        ));
        write_new_receipt(&dir, &receipt("b", "1")).unwrap();
        assert!(
            matches!(occupant(tmp.path(), &slug("a")), Occupant::Foreign),
            "a receipt for another slug does not make it ours"
        );
        rewrite_receipt(&dir, &receipt("a", "1")).unwrap();
        assert!(matches!(
            occupant(tmp.path(), &slug("a")),
            Occupant::Ours(_)
        ));
        assert!(matches!(
            occupant(tmp.path(), &slug("zz")),
            Occupant::Nothing
        ));
    }

    #[test]
    fn a_corrupt_receipt_reads_as_absent_rather_than_panicking() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(RECEIPT), "not json at all").unwrap();
        assert!(read_receipt(tmp.path()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn writing_a_receipt_never_follows_a_planted_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tmp.path().join("victim");
        std::fs::write(&victim, "precious").unwrap();
        let dir = tmp.path().join("skill");
        std::fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(&victim, dir.join(RECEIPT)).unwrap();
        assert!(write_new_receipt(&dir, &receipt("skill", "1")).is_err());
        assert!(
            read_receipt(&dir).is_none(),
            "a symlinked receipt is not a receipt"
        );
        rewrite_receipt(&dir, &receipt("skill", "1")).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
    }

    #[test]
    fn commit_replaces_and_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let l = lock(root, &slug("a")).unwrap();
        commit(&l, root, &slug("a"), stage(&l, root, "a", "1")).unwrap();
        commit(&l, root, &slug("a"), stage(&l, root, "a", "2")).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("a/SKILL.md")).unwrap(),
            "2"
        );
        let leftovers: Vec<_> = std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n != "a" && !n.ends_with("~lock"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        remove(&l, root, &slug("a")).unwrap();
        assert!(!root.join("a").exists());
    }

    #[test]
    fn an_interrupted_swap_is_recovered() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        {
            let l = lock(root, &slug("a")).unwrap();
            commit(&l, root, &slug("a"), stage(&l, root, "a", "1")).unwrap();
            // Simulate dying between "old aside" and "new into place", with a
            // staging directory left behind.
            std::fs::rename(root.join("a"), root.join(".a~old-dead")).unwrap();
            let _ = staging(&l, root, &slug("a")).unwrap().keep();
        }
        let _l = lock(root, &slug("a")).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("a/SKILL.md")).unwrap(),
            "1"
        );
        assert!(!root.join(".a~old-dead").exists());
        assert!(std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().contains("incoming")));
    }

    #[test]
    fn concurrent_lockers_are_serialised() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let first = lock(&root, &slug("a")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let r2 = root.clone();
        let t = std::thread::spawn(move || {
            let _second = lock(&r2, &slug("a")).unwrap();
            tx.send(()).unwrap();
        });
        assert!(rx
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err());
        drop(first);
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        t.join().unwrap();
    }
}
