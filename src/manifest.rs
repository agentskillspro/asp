//! The exact set of files a skill directory contributes to its bundle.
//!
//! `package`, `publish` and `scan` all start here, so what the scanner inspects
//! is exactly what is uploaded, and `asp package --list` shows it before
//! anything leaves the machine.
//!
//! # What is left out
//!
//! - anything whose name starts with `.` — `.env`, `.git/`, `.DS_Store`, editor
//!   swap files and the install receipt: secrets and history, never skill content;
//! - build and dependency output: `target/`, `node_modules/`, `dist/`,
//!   `__pycache__/`;
//! - bundles `asp package` itself writes (`*.tar.zst`) and `*.zip` archives, so
//!   packaging twice does not nest the first bundle inside the second.
//!
//! # What is refused
//!
//! - **symlinks**, anywhere: following one could package a file from outside
//!   the skill (`notes.md -> ~/.ssh/id_ed25519`), and a bundle cannot carry one
//!   safely to the other end either;
//! - sockets, FIFOs and devices;
//! - names that are not valid UTF-8 or that `install` would refuse (see
//!   [`crate::paths`]);
//! - more than [`MAX_FILES`] files or [`MAX_BYTES`] bytes in total.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::paths::RelPath;

/// Most files a skill may contain.
pub const MAX_FILES: usize = 1000;
/// Most bytes (uncompressed) a skill may contain.
pub const MAX_BYTES: u64 = 50 * 1024 * 1024;

/// Directory names that are build or dependency output, never skill content.
const EXCLUDED_DIRS: &[&str] = &["target", "node_modules", "dist", "__pycache__"];
/// File suffixes that are archives, typically an earlier `asp package`.
const EXCLUDED_SUFFIXES: &[&str] = &[".tar.zst", ".zip"];

/// One file to package.
#[derive(Debug, Clone)]
pub struct Entry {
    pub rel: RelPath,
    pub path: PathBuf,
    pub size: u64,
    /// Any execute bit set (Unix); carried into the bundle as 0755.
    pub executable: bool,
}

/// The files of a skill, sorted by path.
#[derive(Debug, Clone)]
pub struct Manifest {
    pub root: PathBuf,
    pub files: Vec<Entry>,
    /// What was left out, `/`-terminated for directories, for `--list`.
    pub excluded: Vec<String>,
    pub total_bytes: u64,
}

/// Why a name is left out, or `None` to include it.
fn exclusion(name: &str, is_dir: bool) -> Option<&'static str> {
    if name.starts_with('.') {
        return Some("hidden");
    }
    if is_dir && EXCLUDED_DIRS.contains(&name) {
        return Some("build output");
    }
    if !is_dir && EXCLUDED_SUFFIXES.iter().any(|s| name.ends_with(s)) {
        return Some("archive");
    }
    None
}

/// Walk a skill directory. Fails, rather than skipping, on anything in the
/// "refused" list in the module docs.
pub fn collect(root: &Path) -> Result<Manifest> {
    let meta =
        std::fs::metadata(root).with_context(|| format!("{} does not exist", root.display()))?;
    if !meta.is_dir() {
        bail!(
            "{} is not a directory — point at a skill directory containing SKILL.md",
            root.display()
        );
    }
    match std::fs::symlink_metadata(root.join("SKILL.md")) {
        Ok(m) if m.file_type().is_file() => {}
        Ok(m) if m.file_type().is_symlink() => {
            bail!(
                "{}/SKILL.md is a symlink; it must be a regular file",
                root.display()
            )
        }
        _ => bail!(
            "no SKILL.md in {} — is that a skill directory?",
            root.display()
        ),
    }

    let mut m = Manifest {
        root: root.to_path_buf(),
        files: Vec::new(),
        excluded: Vec::new(),
        total_bytes: 0,
    };
    walk(root, "", &mut m)?;
    m.files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(m)
}

fn walk(dir: &Path, prefix: &str, m: &mut Manifest) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .collect::<std::io::Result<_>>()
        .with_context(|| format!("read {}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            bail!(
                "{} has a name that is not valid UTF-8; rename it",
                path.display()
            );
        };
        let rel_str = format!("{prefix}{name}");
        // `file_type()` describes the entry itself, never a symlink's target.
        let ft = entry
            .file_type()
            .with_context(|| format!("stat {}", path.display()))?;

        // Hidden entries are left out whatever they are, and never read — so a
        // `.env -> ../.env` link is excluded rather than an error.
        if name.starts_with('.') {
            m.excluded.push(if ft.is_dir() {
                format!("{rel_str}/")
            } else {
                rel_str
            });
            continue;
        }
        if ft.is_symlink() {
            bail!(
                "{} is a symlink. Skills are packaged without symlinks — following one \
                 could publish a file from outside the skill. Replace it with a copy of \
                 the file, or remove it.",
                path.display()
            );
        }
        if let Some(_why) = exclusion(name, ft.is_dir()) {
            m.excluded.push(if ft.is_dir() {
                format!("{rel_str}/")
            } else {
                rel_str
            });
            continue;
        }
        if ft.is_dir() {
            walk(&path, &format!("{rel_str}/"), m)?;
            continue;
        }
        if !ft.is_file() {
            bail!("{} is not a regular file or directory", path.display());
        }

        let rel = RelPath::parse(&rel_str).map_err(|e| {
            anyhow::anyhow!("{e}. Rename it: asp install refuses such names on every platform.")
        })?;
        let meta = entry
            .metadata()
            .with_context(|| format!("stat {}", path.display()))?;
        m.total_bytes += meta.len();
        if m.files.len() + 1 > MAX_FILES {
            bail!("the skill has more than {MAX_FILES} files; that is not a skill, it is a repository");
        }
        if m.total_bytes > MAX_BYTES {
            bail!(
                "the skill is larger than {} MiB; leave large assets out of it",
                MAX_BYTES / 1024 / 1024
            );
        }
        m.files.push(Entry {
            rel,
            path,
            size: meta.len(),
            executable: is_executable(&meta),
        });
    }
    Ok(())
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}

/// Read one manifest file, refusing if it stopped being the regular file of
/// the size that was listed (it was swapped for a symlink, or grew).
pub fn read(entry: &Entry) -> Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(&entry.path)
        .with_context(|| format!("stat {}", entry.path.display()))?;
    if !meta.file_type().is_file() {
        bail!("{} changed while packaging", entry.path.display());
    }
    let bytes =
        std::fs::read(&entry.path).with_context(|| format!("read {}", entry.path.display()))?;
    if bytes.len() as u64 != entry.size {
        bail!("{} changed while packaging", entry.path.display());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn rels(m: &Manifest) -> Vec<&str> {
        m.files.iter().map(|e| e.rel.as_str()).collect()
    }

    #[test]
    fn secrets_vcs_and_build_output_are_left_out() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        write(d, "SKILL.md", "---\nname: x\n---\n");
        write(d, "scripts/run.py", "print(1)");
        write(d, ".env", "SECRET=1");
        write(d, ".git/config", "[core]");
        write(d, "scripts/.cache/x", "x");
        write(d, "target/debug/x", "x");
        write(d, "node_modules/x/index.js", "x");
        write(d, "dist/out.js", "x");
        write(d, "x.tar.zst", "x");
        write(d, ".agentskillspro.json", "{}");
        let m = collect(d).unwrap();
        assert_eq!(rels(&m), ["SKILL.md", "scripts/run.py"]);
        for gone in [
            ".env",
            ".git/",
            "target/",
            "node_modules/",
            "dist/",
            "x.tar.zst",
            ".agentskillspro.json",
            "scripts/.cache/",
        ] {
            assert!(
                m.excluded.iter().any(|e| e == gone),
                "{gone} not reported in {:?}",
                m.excluded
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_refused_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "id_ed25519", "PRIVATE KEY");
        let d = tmp.path();
        write(d, "SKILL.md", "---\nname: x\n---\n");
        std::os::unix::fs::symlink(outside.path().join("id_ed25519"), d.join("notes.md")).unwrap();
        let err = collect(d).unwrap_err().to_string();
        assert!(err.contains("symlink"), "{err}");

        // A symlinked directory too, even a hidden-looking target.
        std::fs::remove_file(d.join("notes.md")).unwrap();
        std::os::unix::fs::symlink(outside.path(), d.join("refs")).unwrap();
        assert!(collect(d).unwrap_err().to_string().contains("symlink"));
    }

    #[test]
    fn a_file_or_a_dir_without_skill_md_is_not_a_skill() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(collect(tmp.path())
            .unwrap_err()
            .to_string()
            .contains("no SKILL.md"));
        write(tmp.path(), "f.md", "x");
        assert!(collect(&tmp.path().join("f.md"))
            .unwrap_err()
            .to_string()
            .contains("not a directory"));
    }
}
