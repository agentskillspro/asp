//! `install`, `list`, `uninstall`.
//!
//! The whole point of the CLI. Resolve → download → verify → unpack into the
//! place Claude Code actually reads.

use std::path::Path;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::api::{ApiError, Client};
use crate::core::Kind;
use crate::skills_dir::{self, Receipt, RECEIPT};

/// Exit code for "you need to buy this first".
///
/// Distinct from a generic failure so a script can branch on it. 402 is a normal
/// answer for a marketplace, not an error.
pub const EXIT_PAYMENT_REQUIRED: i32 = 3;

pub async fn install(
    core: Option<&str>,
    slug: &str,
    dir: Option<&Path>,
    force: bool,
) -> Result<i32> {
    let target_root = skills_dir::resolve(dir)?;
    let target = target_root.join(slug);

    // Refuse to touch a directory that is not ours. Someone's hand-written skill
    // living under the same name is a coincidence we must not resolve by
    // deleting their work.
    if target.exists() && !skills_dir::is_ours(&target) {
        bail!(
            "{} already exists and was not installed by claudeskillspro.\n\
             Refusing to overwrite it. Move it aside, or install elsewhere with --dir.",
            target.display()
        );
    }

    let client = Client::resolve(core)?;

    // Check what is already here before downloading anything. Fetching a bundle
    // only to discover the same version is installed wastes the user's time and
    // bandwidth, and prints a confusing "unverified" warning about a bundle that
    // is then thrown away.
    if !force {
        if let (Some(receipt), Ok(listing)) =
            (skills_dir::read_receipt(&target), client.skill(slug).await)
        {
            if receipt.version == listing.version {
                println!("`{slug}` {} is already installed.", receipt.version);
                return Ok(0);
            }
        }
    }

    // On-prem there is no packaged bundle: the server holds the skill as files,
    // so fetch them directly. Same command, same destination, same receipt --
    // only the transport differs.
    if client.core_kind() == Kind::Kungfu {
        let version = client
            .skill(slug)
            .await
            .map(|s| s.version)
            .unwrap_or_else(|_| "unknown".into());
        let files = client.kungfu_fetch(slug, &version).await?;
        if !files.iter().any(|(p, _)| p == "SKILL.md") {
            bail!("`{slug}` has no SKILL.md on that server — refusing to install it");
        }
        return finish_install(
            slug,
            &target_root,
            &target,
            &version,
            None,
            client.core_name(),
            |staging| {
                for (rel, body) in &files {
                    let dest = staging.join(rel);
                    // The server returns paths from its own tree; a `..` in one
                    // must not write outside the staging directory.
                    if rel.starts_with('/') || rel.split('/').any(|c| c == "..") {
                        bail!("server returned an unsafe path: {rel}");
                    }
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&dest, body)
                        .with_context(|| format!("write {}", dest.display()))?;
                }
                Ok(())
            },
        );
    }

    let download = match client.download(slug).await {
        Ok(d) => d,
        Err(ApiError::PaymentRequired(_)) => {
            // Fetch the price so the message is actionable rather than just "no".
            let price = client
                .skill(slug)
                .await
                .map(|s| s.price())
                .unwrap_or_else(|_| "a fee".to_string());
            eprintln!("`{slug}` costs {price} and has not been purchased on this workspace.");
            eprintln!();
            eprintln!("    claudeskillspro buy {slug}");
            eprintln!("    claudeskillspro buy {slug} --crypto     # 12% off");
            return Ok(EXIT_PAYMENT_REQUIRED);
        }
        Err(ApiError::Unauthorized(_)) => {
            eprintln!("`{slug}` needs an account. Run `claudeskillspro login` first.");
            return Ok(EXIT_PAYMENT_REQUIRED);
        }
        // Signed in, but the workspace may not have it. Suggesting sign-in here
        // would send someone round a loop their credential was never the cause of.
        Err(ApiError::Forbidden(msg)) => {
            eprintln!("{msg}");
            return Ok(EXIT_PAYMENT_REQUIRED);
        }
        Err(e) => return Err(e.into()),
    };

    let bytes = client.fetch_bundle(&download.bundle_url).await?;

    match &download.sha256 {
        Some(expected) => {
            let actual = hex(&Sha256::digest(&bytes));
            if &actual != expected {
                bail!(
                    "bundle for `{slug}` does not match its published checksum.\n\
                     expected {expected}\n\
                     got      {actual}\n\
                     Nothing was installed."
                );
            }
        }
        // Explicit, and on stderr: silence here would let an unverified install
        // look identical to a verified one.
        None => eprintln!("warning: `{slug}` has no published checksum; bundle not verified."),
    }

    let version = download.version.clone().unwrap_or_else(|| "unknown".into());

    finish_install(
        slug,
        &target_root,
        &target,
        &version,
        download.sha256.clone(),
        client.core_name(),
        |staging| unpack(&bytes, staging),
    )
}

/// Stage, record and swap — the half of installing that is the same whichever
/// core the files came from.
///
/// `populate` writes the skill into a staging directory next door; only once it
/// has succeeded, and only once a SKILL.md is confirmed present, is anything
/// moved into place. A half-written skill left behind by an interrupted install
/// is worse than no skill at all: Claude Code would load it and act on it.
fn finish_install(
    slug: &str,
    target_root: &Path,
    target: &Path,
    version: &str,
    sha256: Option<String>,
    core_name: &str,
    populate: impl FnOnce(&Path) -> Result<()>,
) -> Result<i32> {
    let staging = target_root.join(format!(".{slug}.incoming"));
    if staging.exists() {
        std::fs::remove_dir_all(&staging).ok();
    }
    std::fs::create_dir_all(&staging).with_context(|| format!("create {}", staging.display()))?;

    if let Err(e) = populate(&staging) {
        std::fs::remove_dir_all(&staging).ok();
        return Err(e);
    }

    if !staging.join("SKILL.md").is_file() {
        std::fs::remove_dir_all(&staging).ok();
        bail!("`{slug}` arrived with no SKILL.md — refusing to install it");
    }

    // Dependencies are read from the skill we just fetched, so `deps` has
    // something real to report rather than an empty list nothing populates.
    let dependencies = crate::depscan::scan(&staging);

    // Preserve a pin across a reinstall: someone who pinned a skill and then ran
    // `install --force` still means it to be held.
    let was_pinned = skills_dir::read_receipt(target)
        .map(|r| r.pinned)
        .unwrap_or(false);
    let receipt = Receipt {
        slug: slug.to_string(),
        version: version.to_string(),
        installed_at: now_rfc3339(),
        sha256,
        pinned: was_pinned,
        dependencies,
        core: Some(core_name.to_string()),
    };
    std::fs::write(
        staging.join(RECEIPT),
        serde_json::to_string_pretty(&receipt)?,
    )
    .context("write install receipt")?;

    if target.exists() {
        std::fs::remove_dir_all(target).with_context(|| format!("replace {}", target.display()))?;
    }
    std::fs::rename(&staging, target)
        .with_context(|| format!("move into place: {}", target.display()))?;

    println!("Installed `{slug}` {version} -> {}", target.display());
    Ok(0)
}

fn unpack(bytes: &[u8], into: &Path) -> Result<()> {
    let decoded = zstd::stream::decode_all(bytes).context("decompress bundle (expected zstd)")?;
    let mut archive = tar::Archive::new(std::io::Cursor::new(decoded));

    // `tar` follows `..` and absolute paths unless told otherwise. A malicious
    // or malformed bundle must not be able to write outside the target.
    archive.set_overwrite(false);
    for entry in archive.entries().context("read bundle entries")? {
        let mut entry = entry.context("read bundle entry")?;
        let path = entry
            .path()
            .context("bundle entry has no path")?
            .into_owned();
        if path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            bail!("bundle contains an unsafe path: {}", path.display());
        }
        entry
            .unpack_in(into)
            .with_context(|| format!("unpack {}", path.display()))?;
    }
    Ok(())
}

/// What this workspace has bought — which is not the same question as what is
/// installed. A skill bought on the website is entitled but absent here until
/// somebody installs it, and that gap is exactly what people come to the CLI to
/// close.
pub async fn purchased(core: Option<&str>, json: bool) -> Result<()> {
    let mut client = Client::resolve(core)?;
    // Purchases are a marketplace concept. Without this a kungfu core was sent
    // GET /v1/entitlements and its 404 surfaced as "no skill called
    // `entitlements`".
    client.require(crate::core::Capability::Purchase).await?;
    if !client.is_authenticated() {
        bail!("this needs an account — run `claudeskillspro login` first");
    }
    let ent = client.entitlements().await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&ent)?);
        return Ok(());
    }

    let items = ent["entitlements"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        println!("Nothing purchased on this workspace yet.");
        return Ok(());
    }

    let root = skills_dir::resolve(None)?;
    for item in &items {
        let slug = item["slug"].as_str().unwrap_or("?");
        let installed = root.join(slug).is_dir();
        println!(
            "  {slug}{}",
            if installed {
                String::new()
            } else {
                format!("   (not installed — claudeskillspro install {slug})")
            }
        );
    }
    Ok(())
}

pub fn list(dir: Option<&Path>, json: bool) -> Result<()> {
    let root = skills_dir::resolve(dir)?;
    let mut found: Vec<(String, Receipt)> = Vec::new();
    let mut foreign: Vec<String> = Vec::new();

    if root.is_dir() {
        for entry in std::fs::read_dir(&root).with_context(|| format!("read {}", root.display()))? {
            let entry = entry?;
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            match skills_dir::read_receipt(&entry.path()) {
                Some(r) => found.push((name, r)),
                // Listed separately rather than hidden: a user needs to see
                // everything Claude Code will load, not only what we installed.
                None => foreign.push(name),
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    foreign.sort();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "dir": root,
                "installed": found.iter().map(|(_, r)| r).collect::<Vec<_>>(),
                "other": foreign,
            }))?
        );
        return Ok(());
    }

    println!("{}", root.display());
    if found.is_empty() && foreign.is_empty() {
        println!("  (no skills)");
        return Ok(());
    }
    for (name, r) in &found {
        println!("  {name}  {}", r.version);
    }
    for name in &foreign {
        println!("  {name}  (not installed by claudeskillspro)");
    }
    Ok(())
}

pub fn uninstall(slug: &str, dir: Option<&Path>) -> Result<()> {
    let target = skills_dir::resolve(dir)?.join(slug);
    if !target.exists() {
        bail!("`{slug}` is not installed");
    }
    if !skills_dir::is_ours(&target) {
        bail!(
            "{} was not installed by claudeskillspro. Refusing to delete it.",
            target.display()
        );
    }
    std::fs::remove_dir_all(&target).with_context(|| format!("remove {}", target.display()))?;
    println!("Removed `{slug}`.");
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn now_rfc3339() -> String {
    // Avoiding a chrono dependency for one timestamp. Seconds since the epoch
    // rendered by the platform's `date` is not worth a subprocess either, so a
    // fixed-format UTC string is assembled by hand.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let tod = secs % 86_400;
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// Howard Hinnant's `civil_from_days`. Small, exact, and avoids a date crate.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_rfc3339_and_plausible() {
        let ts = now_rfc3339();
        assert_eq!(ts.len(), 20, "{ts}");
        assert!(ts.ends_with('Z'));
        let year: i64 = ts[..4].parse().unwrap();
        assert!((2020..2200).contains(&year), "implausible year in {ts}");
    }

    #[test]
    fn known_dates_convert_exactly() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        // A leap day, which is where naive date maths usually breaks.
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    /// Build a tar containing one entry, writing the header bytes by hand.
    ///
    /// The `tar` crate refuses to *write* a path containing `..`, so a malicious
    /// archive cannot be produced with its builder — but nothing stops an
    /// attacker emitting the bytes directly, which is exactly the case the guard
    /// in `unpack` exists for. So the test emits them directly too.
    fn raw_tar(name: &str, payload: &[u8]) -> Vec<u8> {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..107].copy_from_slice(b"0000644"); // mode
        header[108..115].copy_from_slice(b"0000000"); // uid
        header[116..123].copy_from_slice(b"0000000"); // gid
        header[124..135].copy_from_slice(format!("{:011o}", payload.len()).as_bytes());
        header[136..147].copy_from_slice(b"00000000000"); // mtime
        header[156] = b'0'; // typeflag: regular file
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");

        // Checksum is computed with the checksum field itself read as spaces.
        header[148..156].fill(b' ');
        let sum: u32 = header.iter().map(|&b| b as u32).sum();
        let chk = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(chk.as_bytes());

        let mut out = header.to_vec();
        out.extend_from_slice(payload);
        out.resize(out.len().div_ceil(512) * 512, 0); // pad to a block
        out.extend_from_slice(&[0u8; 1024]); // two empty blocks terminate a tar
        out
    }

    #[test]
    fn a_bundle_escaping_its_directory_is_rejected() {
        let compressed =
            zstd::stream::encode_all(&raw_tar("../escaped.txt", b"pwned")[..], 0).unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let err = unpack(&compressed, tmp.path()).unwrap_err();
        assert!(
            err.to_string().contains("unsafe path"),
            "expected a path-traversal refusal, got: {err}"
        );
        assert!(!tmp.path().parent().unwrap().join("escaped.txt").exists());
    }

    #[test]
    fn an_absolute_path_in_a_bundle_is_rejected() {
        let compressed =
            zstd::stream::encode_all(&raw_tar("/etc/cron.d/pwn", b"pwned")[..], 0).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let err = unpack(&compressed, tmp.path()).unwrap_err();
        assert!(err.to_string().contains("unsafe path"), "got: {err}");
    }

    #[test]
    fn something_that_is_not_a_bundle_fails_clearly() {
        let tmp = tempfile::tempdir().unwrap();
        let err = unpack(b"this is not zstd at all", tmp.path()).unwrap_err();
        assert!(
            format!("{err:#}").contains("decompress"),
            "the error should name the stage that failed, got: {err:#}"
        );
    }

    #[test]
    fn a_well_formed_bundle_unpacks() {
        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            let mut header = tar::Header::new_gnu();
            let payload = b"---\nname: test\n---\nbody";
            header.set_size(payload.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "SKILL.md", &payload[..])
                .unwrap();
            builder.finish().unwrap();
        }
        let compressed = zstd::stream::encode_all(&tar_bytes[..], 0).unwrap();

        let tmp = tempfile::tempdir().unwrap();
        unpack(&compressed, tmp.path()).unwrap();
        assert!(tmp.path().join("SKILL.md").is_file());
    }
}
