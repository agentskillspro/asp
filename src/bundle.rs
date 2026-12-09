//! The `.tar.zst` skill bundle: building one, and unpacking one safely.
//!
//! # Building
//!
//! From a [`Manifest`] only, so a bundle holds exactly the files `package
//! --list` showed and `scan` inspected. Entries sit at the archive root (no
//! `./`, no wrapping directory — `install` unpacks into a directory it has
//! already chosen), are regular files only, and carry normalised metadata
//! (mode 0644 or 0755, uid/gid 0, mtime 0) so the same skill always packs to
//! the same bytes.
//!
//! # Unpacking
//!
//! A bundle is untrusted input. Unpacking writes only what it can prove is
//! safe, into a fresh, empty staging directory that nothing else writes to:
//!
//! - every path passes [`RelPath::parse`] (no `..`, no absolute paths, no
//!   Windows-only escapes) and is created component by component;
//! - only regular files and directories are accepted — symlinks, hard links,
//!   devices, FIFOs and sparse files are refused, so nothing in staging can
//!   point anywhere else;
//! - files are created with create-new semantics, so a duplicate entry fails
//!   instead of overwriting;
//! - the receipt filename is reserved: a bundle carrying one is refused;
//! - decompression runs through a byte counter: at most
//!   [`Limits::expanded`] bytes of tar, [`Limits::entries`] entries and
//!   [`Limits::entry`] bytes per file, so a small compressed bomb fails fast
//!   instead of filling memory or the disk.
//!
//! The caller removes the staging directory on any error.

use std::io::{Read, Write};
use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::manifest::{self, Manifest};
use crate::paths::RelPath;
use crate::skills_dir::RECEIPT;

/// Resource limits for unpacking.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Most bytes downloaded (compressed).
    pub compressed: u64,
    /// Most bytes of tar stream after decompression.
    pub expanded: u64,
    /// Most entries.
    pub entries: usize,
    /// Most bytes in any one file.
    pub entry: u64,
}

pub const LIMITS: Limits = Limits {
    compressed: 64 * 1024 * 1024,
    expanded: 256 * 1024 * 1024,
    entries: 10_000,
    entry: 64 * 1024 * 1024,
};

/// zstd level for published bundles: small downloads matter more than a second
/// of packaging time.
const LEVEL: i32 = 19;

/// Pack a manifest into a `.tar.zst`.
pub fn build(m: &Manifest) -> Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    for e in &m.files {
        let bytes = manifest::read(e)?;
        let mut h = tar::Header::new_ustar();
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(bytes.len() as u64);
        h.set_mode(if e.executable { 0o755 } else { 0o644 });
        h.set_uid(0);
        h.set_gid(0);
        h.set_mtime(0);
        tar.append_data(&mut h, e.rel.as_str(), &bytes[..])
            .with_context(|| format!("add {} to the archive", e.rel))?;
    }
    let tar = tar.into_inner().context("finish the archive")?;
    zstd::stream::encode_all(&tar[..], LEVEL).context("compress")
}

/// A reader that fails once more than `remaining` bytes have passed through.
struct Capped<R> {
    inner: R,
    remaining: u64,
    cap: u64,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n as u64 > self.remaining {
            return Err(std::io::Error::other(format!(
                "the bundle expands to more than {} MiB",
                self.cap / 1024 / 1024
            )));
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// Unpack `compressed` into the empty directory `into`.
pub fn unpack(compressed: &[u8], into: &Path, limits: &Limits) -> Result<()> {
    let decoder = zstd::stream::read::Decoder::new(compressed)
        .context("decompress bundle (expected zstd)")?;
    let mut archive = tar::Archive::new(Capped {
        inner: decoder,
        remaining: limits.expanded,
        cap: limits.expanded,
    });

    let mut count = 0usize;
    for entry in archive.entries().context("read bundle entries")? {
        let mut entry = entry.context("decompress bundle (expected zstd-compressed tar)")?;
        count += 1;
        if count > limits.entries {
            bail!("the bundle has more than {} entries", limits.entries);
        }

        let kind = entry.header().entry_type();
        let raw = std::str::from_utf8(&entry.path_bytes())
            .map_err(|_| anyhow::anyhow!("bundle contains an unsafe path: not UTF-8"))?
            .to_string();

        // A pax global header describes the archive, not a file.
        if kind == tar::EntryType::XGlobalHeader {
            continue;
        }
        let is_dir = kind == tar::EntryType::Directory;
        let is_file = matches!(kind, tar::EntryType::Regular | tar::EntryType::Continuous);
        if !is_dir && !is_file {
            bail!(
                "bundle entry {raw:?} is a {}; bundles may contain only regular files and \
                 directories",
                describe(kind)
            );
        }
        let trimmed = if is_dir {
            raw.strip_suffix('/').unwrap_or(&raw)
        } else {
            &raw
        };
        let rel = RelPath::parse(trimmed).map_err(|e| anyhow::anyhow!("bundle contains an {e}"))?;
        if rel.components().any(|c| c.eq_ignore_ascii_case(RECEIPT)) {
            bail!("bundle contains {RECEIPT}, a name reserved for asp's install receipt");
        }
        let dest = rel.under(into);

        if is_dir {
            std::fs::create_dir_all(&dest).with_context(|| format!("create {rel}"))?;
            continue;
        }

        let size = entry.header().size().context("read entry size")?;
        if size > limits.entry {
            bail!(
                "bundle entry {rel} is larger than {} MiB",
                limits.entry / 1024 / 1024
            );
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("create {rel}"))?;
        }
        let mode = entry.header().mode().unwrap_or(0o644);
        let mut out = create_new(&dest, mode & 0o111 != 0)
            .with_context(|| format!("unpack {rel} (a duplicate entry?)"))?;
        let copied = std::io::copy(&mut (&mut entry).take(limits.entry + 1), &mut out)
            .with_context(|| format!("unpack {rel}"))?;
        if copied > limits.entry {
            bail!(
                "bundle entry {rel} is larger than {} MiB",
                limits.entry / 1024 / 1024
            );
        }
        out.flush().with_context(|| format!("unpack {rel}"))?;
    }
    Ok(())
}

fn describe(kind: tar::EntryType) -> &'static str {
    match kind {
        tar::EntryType::Symlink => "symlink",
        tar::EntryType::Link => "hard link",
        tar::EntryType::Char | tar::EntryType::Block => "device",
        tar::EntryType::Fifo => "FIFO",
        tar::EntryType::GNUSparse => "sparse file",
        _ => "special entry",
    }
}

/// Create a file that must not exist yet (and so cannot be a planted link).
fn create_new(path: &Path, executable: bool) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(if executable { 0o755 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = executable;
    o.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tar with one entry, header bytes written by hand.
    ///
    /// The `tar` crate refuses to *write* `..` paths or links to absolute
    /// targets, so hostile archives are produced the way an attacker would:
    /// directly.
    pub(crate) fn raw_entry(name: &str, kind: u8, link: &str, payload: &[u8]) -> Vec<u8> {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..107].copy_from_slice(b"0000644");
        header[108..115].copy_from_slice(b"0000000");
        header[116..123].copy_from_slice(b"0000000");
        header[124..135].copy_from_slice(format!("{:011o}", payload.len()).as_bytes());
        header[136..147].copy_from_slice(b"00000000000");
        header[156] = kind;
        header[157..157 + link.len()].copy_from_slice(link.as_bytes());
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[148..156].fill(b' ');
        let sum: u32 = header.iter().map(|&b| b as u32).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        let mut out = header.to_vec();
        out.extend_from_slice(payload);
        out.resize(out.len().div_ceil(512) * 512, 0);
        out
    }

    fn bundle(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut tar: Vec<u8> = entries.concat();
        tar.extend_from_slice(&[0u8; 1024]);
        zstd::stream::encode_all(&tar[..], 0).unwrap()
    }

    fn skill_md() -> Vec<u8> {
        raw_entry("SKILL.md", b'0', "", b"---\nname: x\n---\n")
    }

    fn refuse(entries: &[Vec<u8>], needle: &str) {
        let tmp = tempfile::tempdir().unwrap();
        let err = format!(
            "{:#}",
            unpack(&bundle(entries), tmp.path(), &LIMITS).unwrap_err()
        );
        assert!(err.contains(needle), "expected {needle:?}, got: {err}");
    }

    #[test]
    fn a_well_formed_bundle_unpacks() {
        let tmp = tempfile::tempdir().unwrap();
        let b = bundle(&[
            raw_entry("refs/", b'5', "", b""),
            skill_md(),
            raw_entry("refs/a.md", b'0', "", b"a"),
        ]);
        unpack(&b, tmp.path(), &LIMITS).unwrap();
        assert!(tmp.path().join("SKILL.md").is_file());
        assert_eq!(std::fs::read(tmp.path().join("refs/a.md")).unwrap(), b"a");
    }

    #[test]
    fn traversal_and_absolute_paths_are_refused() {
        refuse(
            &[raw_entry("../escaped.txt", b'0', "", b"x")],
            "unsafe path",
        );
        refuse(
            &[raw_entry("/etc/cron.d/pwn", b'0', "", b"x")],
            "unsafe path",
        );
        refuse(&[raw_entry("..\\..\\x", b'0', "", b"x")], "unsafe path");
        refuse(&[raw_entry("./SKILL.md", b'0', "", b"x")], "unsafe path");
    }

    #[test]
    fn links_and_special_files_are_refused() {
        refuse(
            &[skill_md(), raw_entry("l", b'2', "/etc/passwd", b"")],
            "symlink",
        );
        refuse(
            &[skill_md(), raw_entry("h", b'1', "SKILL.md", b"")],
            "hard link",
        );
        refuse(&[skill_md(), raw_entry("f", b'6', "", b"")], "FIFO");
        refuse(&[skill_md(), raw_entry("d", b'3', "", b"")], "device");
    }

    #[test]
    fn the_receipt_name_is_reserved() {
        refuse(
            &[skill_md(), raw_entry(RECEIPT, b'0', "", b"{}")],
            "reserved",
        );
    }

    #[test]
    fn a_duplicate_entry_does_not_overwrite() {
        refuse(&[skill_md(), skill_md()], "duplicate");
    }

    #[test]
    fn limits_are_enforced() {
        let small = Limits {
            compressed: 1 << 20,
            expanded: 1 << 20,
            entries: 2,
            entry: 10,
        };
        let tmp = tempfile::tempdir().unwrap();
        let err = unpack(
            &bundle(&[raw_entry("a", b'0', "", &[0u8; 11])]),
            tmp.path(),
            &small,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("larger than"), "{err:#}");

        let tmp = tempfile::tempdir().unwrap();
        let three: Vec<_> = (0..3)
            .map(|i| raw_entry(&format!("f{i}"), b'0', "", b"x"))
            .collect();
        let err = unpack(&bundle(&three), tmp.path(), &small).unwrap_err();
        assert!(
            format!("{err:#}").contains("more than 2 entries"),
            "{err:#}"
        );

        let tmp = tempfile::tempdir().unwrap();
        let big = Limits {
            entry: 1 << 30,
            ..small
        };
        let err = unpack(
            &bundle(&[raw_entry("z", b'0', "", &vec![0u8; 2 << 20])]),
            tmp.path(),
            &big,
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("expands to more than"),
            "{err:#}"
        );
    }

    #[test]
    fn something_that_is_not_a_bundle_fails_clearly() {
        let tmp = tempfile::tempdir().unwrap();
        let err = unpack(b"this is not zstd at all", tmp.path(), &LIMITS).unwrap_err();
        assert!(format!("{err:#}").contains("decompress"), "{err:#}");
    }

    #[test]
    fn build_then_unpack_round_trips_the_manifest() {
        let src = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("references")).unwrap();
        std::fs::write(src.path().join("SKILL.md"), "---\nname: X\n---\nbody").unwrap();
        std::fs::write(src.path().join("references/notes.md"), "notes").unwrap();
        std::fs::write(src.path().join(".env"), "SECRET").unwrap();
        let m = manifest::collect(src.path()).unwrap();
        let b = build(&m).unwrap();
        assert_eq!(b, build(&m).unwrap(), "packaging must be deterministic");

        let out = tempfile::tempdir().unwrap();
        unpack(&b, out.path(), &LIMITS).unwrap();
        assert_eq!(
            std::fs::read_to_string(out.path().join("references/notes.md")).unwrap(),
            "notes"
        );
        assert_eq!(
            std::fs::read_to_string(out.path().join("SKILL.md")).unwrap(),
            "---\nname: X\n---\nbody"
        );
        assert!(!out.path().join(".env").exists());
    }
}
