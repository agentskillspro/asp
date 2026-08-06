//! Where skills go, and why.
//!
//! The single most important decision in this CLI. A skill installed anywhere
//! Claude Code does not read is a skill that silently does nothing, and the user
//! has no way to tell the difference between "installed" and "working".
//!
//! Resolution order, highest priority first:
//!
//! 1. `--dir`, when passed explicitly.
//! 2. `CLAUDE_SKILLS_DIR`, for CI and for people with unusual layouts.
//! 3. `./.claude/skills` — **if the directory already exists**. Project-local
//!    skills belong to the repo, and installing into the repo you are standing in
//!    is almost always what you meant. Existence is the signal, because creating
//!    it speculatively would litter every directory you ever run this in.
//! 4. `~/.claude/skills` — the default.
//!
//! This mirrors Claude Code's own precedence, which is the point: the CLI must
//! not invent a location and then have to explain it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The filename of the receipt written beside an installed skill.
///
/// Its presence is what makes an install reversible and re-runnable: it records
/// that *we* put the directory there, so uninstall knows what it may delete and
/// install knows what it may replace.
pub const RECEIPT: &str = ".claudeskillspro.json";

/// What we recorded when installing a skill.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Receipt {
    /// Marketplace slug.
    pub slug: String,
    /// Exact version installed — not "latest", so a reinstall is reproducible.
    pub version: String,
    /// RFC 3339 timestamp.
    pub installed_at: String,
    /// sha256 of the bundle, when the API supplied one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Held at this version — `upgrade` skips it and says so.
    ///
    /// On the receipt rather than in a central index, like everything else here.
    /// kungfu keeps installed state in SQLite, which disagrees with reality the
    /// moment somebody deletes a skill folder by hand — and people do, because
    /// it is just a folder. The receipt lives *in* the directory, so deleting
    /// the directory is the uninstall and nothing can drift.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Slugs this skill declares a dependency on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    /// Which core it came from, so `upgrade` asks the right one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
}

/// Rewrite a skill's receipt in place.
pub fn write_receipt(dir: &Path, receipt: &Receipt) -> Result<()> {
    std::fs::write(
        dir.join(RECEIPT),
        serde_json::to_string_pretty(receipt).context("serialise receipt")?,
    )
    .with_context(|| format!("write {}", dir.join(RECEIPT).display()))
}

/// Resolve the directory skills are installed into.
pub fn resolve(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir.to_path_buf());
    }
    if let Some(env) = std::env::var_os("CLAUDE_SKILLS_DIR") {
        return Ok(PathBuf::from(env));
    }
    let project = PathBuf::from(".claude/skills");
    if project.is_dir() {
        return Ok(project);
    }
    let home = dirs::home_dir().context(
        "cannot find a home directory. Pass --dir, or set CLAUDE_SKILLS_DIR, to say \
         where skills should be installed.",
    )?;
    Ok(home.join(".claude").join("skills"))
}

/// Read the receipt for an installed skill, if there is one.
pub fn read_receipt(dir: &Path) -> Option<Receipt> {
    let raw = std::fs::read_to_string(dir.join(RECEIPT)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Whether `dir` holds a skill this CLI installed.
///
/// A directory with no receipt is somebody's own work — hand-written, or copied
/// in from somewhere else — and must never be overwritten or deleted by us.
pub fn is_ours(dir: &Path) -> bool {
    dir.join(RECEIPT).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_dir_wins_over_everything() {
        let p = PathBuf::from("/tmp/somewhere");
        assert_eq!(resolve(Some(&p)).unwrap(), p);
    }

    #[test]
    fn a_directory_without_a_receipt_is_not_ours() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(
            !is_ours(tmp.path()),
            "an empty directory must not look like ours"
        );

        std::fs::write(tmp.path().join(RECEIPT), "{}").unwrap();
        assert!(is_ours(tmp.path()));
    }

    #[test]
    fn a_corrupt_receipt_reads_as_absent_rather_than_panicking() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(RECEIPT), "not json at all").unwrap();
        assert!(read_receipt(tmp.path()).is_none());
    }
}
