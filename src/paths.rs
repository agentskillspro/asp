//! Relative paths that come from somewhere we do not control.
//!
//! A bundle's tar entries and a kungfu server's file list both name files to be
//! written under a staging directory. Joining one onto a local path is only safe
//! if it cannot name anything outside it — on *any* platform. `std::path` parses
//! by the rules of the platform it runs on, so `..\..\victim` is one harmless
//! filename on Linux and two parent hops on Windows; `C:\x` and `\\host\share`
//! are absolute only on Windows; `file.md:stream` is an NTFS alternate data
//! stream. So the grammar here is defined on the string, identically everywhere,
//! and is stricter than any one platform needs:
//!
//! - `/`-separated components, none of them empty (no leading `/`, no `//`);
//! - no `.` or `..` component;
//! - no `\`, no `:` (drive prefixes, alternate data streams), no NUL or other
//!   control characters;
//! - no Windows device names (`CON`, `nul.txt`, `COM1`, …) and no component
//!   ending in `.` or space, which Windows silently rewrites.
//!
//! The same rules gate what `asp package` puts into a bundle, so anything it
//! produces is something `install` will accept.

use std::path::{Path, PathBuf};

/// Longest accepted relative path, in bytes.
pub const MAX_PATH_LEN: usize = 1024;
/// Longest accepted single component, in bytes.
pub const MAX_COMPONENT_LEN: usize = 255;

/// A relative path that passed [`RelPath::parse`]. Always `/`-separated.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelPath(String);

/// Why a path was refused. Carries the offending input, debug-escaped so a
/// control character in it cannot do anything to the terminal it is printed on.
#[derive(Debug, Clone, thiserror::Error)]
#[error("unsafe path {path:?}: {why}")]
pub struct PathError {
    path: String,
    why: &'static str,
}

const WINDOWS_DEVICES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9", "conin$",
    "conout$",
];

impl RelPath {
    pub fn parse(raw: &str) -> Result<Self, PathError> {
        let bad = |why| {
            Err(PathError {
                path: raw.to_string(),
                why,
            })
        };
        if raw.is_empty() {
            return bad("empty");
        }
        if raw.len() > MAX_PATH_LEN {
            return bad("too long");
        }
        if raw.chars().any(char::is_control) {
            return bad("contains a control character");
        }
        if raw.contains('\\') {
            return bad("contains a backslash");
        }
        if raw.contains(':') {
            return bad("contains `:` (a drive prefix or alternate data stream)");
        }
        if raw.starts_with('/') {
            return bad("absolute");
        }
        for c in raw.split('/') {
            match c {
                "" => return bad("has an empty component"),
                "." | ".." => return bad("has a `.` or `..` component"),
                _ => {}
            }
            if c.len() > MAX_COMPONENT_LEN {
                return bad("has a component longer than 255 bytes");
            }
            if c.ends_with('.') || c.ends_with(' ') {
                return bad("has a component ending in `.` or a space");
            }
            let stem = c
                .split('.')
                .next()
                .unwrap_or(c)
                .trim_end()
                .to_ascii_lowercase();
            if WINDOWS_DEVICES.contains(&stem.as_str()) {
                return bad("names a Windows device");
            }
        }
        Ok(Self(raw.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// `base` joined with each component in turn. Never escapes `base`: every
    /// component is a plain name by construction.
    pub fn under(&self, base: &Path) -> PathBuf {
        let mut p = base.to_path_buf();
        for c in self.components() {
            p.push(c);
        }
        p
    }
}

impl std::fmt::Display for RelPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_paths_are_accepted() {
        for ok in [
            "SKILL.md",
            "scripts/run.py",
            "a/b/c.txt",
            "references/notes v2.md",
            ".config/x",
        ] {
            assert!(RelPath::parse(ok).is_ok(), "{ok}");
        }
        assert_eq!(
            RelPath::parse("a/b").unwrap().under(Path::new("/r")),
            Path::new("/r/a/b")
        );
    }

    #[test]
    fn escapes_on_any_platform_are_refused() {
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "./SKILL.md",
            "a/./b",
            "a//b",
            "a/",
            "..\\..\\victim",
            "C:\\Windows\\x",
            "C:x",
            "\\\\host\\share\\x",
            "file.md:stream",
            "a\0b",
            "a\nb",
            "CON",
            "nul.txt",
            "dir/com1.log",
            "trailing.",
            "trailing ",
        ] {
            assert!(RelPath::parse(bad).is_err(), "{bad:?} must be refused");
        }
    }
}
