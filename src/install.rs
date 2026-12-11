//! `install`, `list`, `uninstall`.
//!
//! The whole point of the CLI. Resolve → download → verify → unpack into the
//! place Claude Code actually reads. The filesystem half (locking, staging,
//! swapping) is [`crate::skills_dir`]; unpacking is [`crate::bundle`];
//! signature policy is [`crate::signing`]. This module orchestrates them.

use std::path::Path;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::api::{ApiError, Client};
use crate::bundle::{self, LIMITS};
use crate::core::Kind;
use crate::hint;
use crate::signing::{self, Verdict};
use crate::skills_dir::{self, Occupant, Receipt, Source};
use crate::slug::SkillSlug;

/// Exit code for "you need to buy this first, or sign in, or are not allowed".
///
/// Distinct from a generic failure so a script can branch on it. 402 is a normal
/// answer for a marketplace, not an error.
pub const EXIT_PAYMENT_REQUIRED: i32 = 3;

/// What `install` was asked to do beyond the slug.
#[derive(Debug, Default, Clone, Copy)]
pub struct Options {
    /// Reinstall even if this version is already present.
    pub force: bool,
    /// Allow replacing a skill installed from a different core.
    pub switch_source: bool,
}

/// Install `slug`: its current release, or with `version` that release, held
/// there by a pin so `upgrade` leaves it alone.
pub async fn install(
    core: Option<&str>,
    slug: &SkillSlug,
    version: Option<&str>,
    dir: Option<&Path>,
    opts: Options,
) -> Result<i32> {
    let root = skills_dir::resolve(dir)?;
    let mut client = Client::resolve(core)?;
    let asp = hint::asp(core);

    // kungfu serves each skill's files as they are now; it has no releases to
    // choose between. Refused before anything is touched, the way other
    // features a core lacks are.
    if let (Some(v), Kind::Kungfu) = (version, client.core_kind()) {
        bail!(
            "`{}` is a kungfu server, which serves only the current version of a skill and \
             cannot install {slug}@{v}. Install `{slug}` without `@{v}`, or install it from \
             the marketplace with --core cloud.",
            client.core_name()
        );
    }

    // Everything below happens holding the per-skill lock, so a concurrent
    // install of the same skill waits rather than interleaving.
    let lock = skills_dir::lock(&root, slug)?;
    let target = root.join(slug);
    let source = Source {
        core: client.core_name().to_string(),
        origin: client.core_origin(),
    };

    // Refuse to touch a directory that is not ours. Someone's hand-written skill
    // living under the same name is a coincidence we must not resolve by
    // deleting their work.
    let previous = match skills_dir::occupant(&root, slug) {
        Occupant::Foreign => bail!(
            "{} already exists and was not installed by asp.\n\
             Refusing to overwrite it. Move it aside, or install elsewhere with --dir.",
            target.display()
        ),
        Occupant::Ours(r) => Some(*r),
        Occupant::Nothing => None,
    };

    // The same slug on two servers is two different skills. Replacing one with
    // the other has to be asked for.
    if let Some(prev) = &previous {
        if prev.source.origin != source.origin && !opts.switch_source {
            bail!(
                "`{slug}` is installed from `{}` ({}), not `{}` ({}).\n\
                 These are different skills that share a name. To replace it with this \
                 one:\n\n    {asp} install {slug} --switch-source",
                prev.source.core,
                prev.source.origin,
                source.core,
                source.origin
            );
        }
    }

    // Check what is already here before downloading anything. Fetching a bundle
    // only to discover the same version is installed wastes the user's time.
    if !opts.force {
        if let Some(prev) = &previous {
            if prev.source.origin == source.origin {
                if let Some(want) = version {
                    if crate::version::same(want, &prev.version) {
                        println!("`{slug}` {} is already installed.", prev.version);
                        // Asked for by version: hold it there, as a fresh
                        // install of that version would.
                        if !prev.pinned {
                            let mut held = prev.clone();
                            held.pinned = true;
                            skills_dir::rewrite_receipt(&target, &held)?;
                            print_pinned(&asp, slug, &held.version);
                        }
                        return Ok(0);
                    }
                } else if let Ok(listing) = client.skill(slug).await {
                    if listing.version == prev.version {
                        println!("`{slug}` {} is already installed.", prev.version);
                        return Ok(0);
                    }
                }
            }
        }
    }

    // On-prem there is no packaged bundle: the server holds the skill as files,
    // so fetch them directly. Same destination, same receipt -- only the
    // transport differs.
    if client.core_kind() == Kind::Kungfu {
        let version = client
            .skill(slug)
            .await
            .map(|s| s.version)
            .unwrap_or_else(|_| "unknown".to_string());
        let files = client.kungfu_fetch(slug, &version, &LIMITS).await?;
        let staged = skills_dir::staging(&lock, &root, slug)?;
        for (rel, body) in &files {
            let dest = rel.under(staged.path());
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).with_context(|| format!("create {rel}"))?;
            }
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest)
                .and_then(|mut f| std::io::Write::write_all(&mut f, body))
                .with_context(|| format!("write {rel} (listed twice?)"))?;
        }
        return finish(
            &lock,
            &root,
            slug,
            staged,
            Installed {
                version,
                sha256: None,
                signed_by: None,
                source,
                previous,
                pin: false,
            },
            &asp,
        );
    }

    let download = match client.download(slug, version).await {
        Ok(d) => d,
        // With a version, a 404 is usually that release rather than the skill.
        Err(ApiError::NotFound(msg)) if version.is_some() => {
            let v = version.unwrap_or_default();
            match client.skill(slug).await {
                Ok(current) => bail!(
                    "`{slug}` has no published version {v} on `{}` (its current version is \
                     {}). Nothing was installed.",
                    client.core_name(),
                    current.version
                ),
                Err(_) => bail!("{msg}"),
            }
        }
        Err(ApiError::PaymentRequired(_)) => {
            // Fetch the price so the message is actionable rather than just "no".
            let price = client
                .skill(slug)
                .await
                .map(|s| s.price())
                .unwrap_or_else(|_| "a fee".to_string());
            eprintln!("`{slug}` costs {price} and has not been purchased on this workspace.");
            eprintln!();
            eprintln!("    {asp} buy {slug}");
            eprintln!("    {asp} buy {slug} --crypto     # 12% off");
            return Ok(EXIT_PAYMENT_REQUIRED);
        }
        Err(ApiError::Unauthorized(_)) => {
            eprintln!("`{slug}` needs an account. Run `{asp} login` first.");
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

    // What the bytes must turn out to be, established before fetching them.
    if download.slug.as_deref().is_some_and(|s| s != slug.as_str()) {
        bail!("the core answered with a download for a different skill; refusing it");
    }
    let Some(served) = download.version.clone().filter(|v| !v.is_empty()) else {
        bail!(
            "the core did not say which version of `{slug}` it is serving; refusing to install it"
        );
    };
    // The signature covers the version, so a validly signed bundle of another
    // release would pass every check below. Asked for one; must get that one.
    if let Some(want) = version {
        if !crate::version::same(want, &served) {
            bail!(
                "`{slug}` {want} was asked for, but the core served {served}; refusing to \
                 install it"
            );
        }
    }
    let pin = version.is_some();
    let version = served;
    let Some(expected) = download.sha256.as_deref().map(str::to_ascii_lowercase) else {
        bail!(
            "`{slug}` has no published checksum, so the download cannot be verified; \
             refusing to install it"
        );
    };
    if !signing::is_sha256_hex(&expected) {
        bail!("`{slug}`'s published checksum is not a sha256; refusing to install it");
    }

    let check = |keys: &[signing::PublishedKey]| {
        signing::check(
            keys,
            slug.as_str(),
            &version,
            &expected,
            download.signature.as_deref(),
            download.key_id.as_deref(),
        )
    };
    let keys = client.signing_keys(false).await?;
    let verdict = match check(&keys) {
        // A cached key set may predate a rotation, or the core starting to sign:
        // look again before deciding.
        Err(_) | Ok(Verdict::Unsigned) if download.signature.is_some() || !keys.is_empty() => {
            check(&client.signing_keys(true).await?)
        }
        other => other,
    }
    .with_context(|| format!("refusing to install `{slug}`"))?;
    let signed_by = match verdict {
        Verdict::Signed { key_id } => Some(key_id),
        Verdict::Unsigned => {
            eprintln!(
                "warning: unsigned: `{}` does not sign bundles. `{slug}` is checked against \
                 the sha256 the core returned, but its publisher is not authenticated.",
                client.core_name()
            );
            None
        }
    };

    let bytes = client
        .fetch_bundle(&download.bundle_url, LIMITS.compressed)
        .await?;
    let actual = hex(&Sha256::digest(&bytes));
    if actual != expected {
        bail!(
            "bundle for `{slug}` does not match its published checksum.\n\
             expected {expected}\n\
             got      {actual}\n\
             Nothing was installed."
        );
    }

    let staged = skills_dir::staging(&lock, &root, slug)?;
    bundle::unpack(&bytes, staged.path(), &LIMITS)
        .with_context(|| format!("`{slug}`'s bundle was refused; nothing was installed"))?;
    finish(
        &lock,
        &root,
        slug,
        staged,
        Installed {
            version,
            sha256: Some(expected),
            signed_by,
            source,
            previous,
            pin,
        },
        &asp,
    )
}

fn print_pinned(asp: &str, slug: &SkillSlug, version: &str) {
    println!("  pinned at {version}; `{asp} unpin {slug}` to allow upgrades");
}

/// What is known about an install once its files are staged.
struct Installed {
    version: String,
    sha256: Option<String>,
    signed_by: Option<String>,
    source: Source,
    previous: Option<Receipt>,
    /// Installed by explicit version: pin it there.
    pin: bool,
}

/// Record and swap — the half of installing that is the same whichever core
/// the files came from. Only once a SKILL.md is confirmed to be a regular file
/// is anything moved into place: a half-written skill is worse than none,
/// because Claude Code would load it and act on it.
fn finish(
    lock: &skills_dir::SkillLock,
    root: &Path,
    slug: &SkillSlug,
    staged: tempfile::TempDir,
    i: Installed,
    asp: &str,
) -> Result<i32> {
    let skill_md = std::fs::symlink_metadata(staged.path().join("SKILL.md"));
    if !skill_md.is_ok_and(|m| m.file_type().is_file()) {
        bail!("`{slug}` arrived with no SKILL.md — refusing to install it");
    }

    // Dependencies are read from the skill we just fetched, so `deps` has
    // something real to report.
    let dependencies = crate::depscan::scan(staged.path());

    let receipt = Receipt {
        slug: slug.to_string(),
        version: i.version.clone(),
        installed_at: now_rfc3339(),
        sha256: i.sha256,
        signed_by: i.signed_by.clone(),
        // An explicit `<slug>@<version>` pins. And a pin survives a reinstall:
        // someone who pinned a skill and then ran `install --force` still means
        // it to be held.
        pinned: i.pin || i.previous.as_ref().is_some_and(|r| r.pinned),
        dependencies,
        source: i.source,
    };
    skills_dir::write_new_receipt(staged.path(), &receipt).context("write install receipt")?;
    skills_dir::commit(lock, root, slug, staged)?;

    println!(
        "Installed `{slug}` {} -> {}",
        i.version,
        root.join(slug).display()
    );
    // Its own line: the path can be long, and this is the line that matters.
    if let Some(k) = &i.signed_by {
        println!("  signature verified, key {k}");
    }
    if receipt.pinned {
        print_pinned(asp, slug, &i.version);
    }
    Ok(0)
}

/// What this workspace has bought — which is not the same question as what is
/// installed. A skill bought on the website is entitled but absent here until
/// somebody installs it, and that gap is exactly what people come to the CLI to
/// close.
pub async fn purchased(core: Option<&str>, json: bool) -> Result<()> {
    let mut client = Client::resolve(core)?;
    // Purchases are a marketplace concept.
    client.require(crate::core::Capability::Purchase).await?;
    if !client.is_authenticated() {
        bail!(
            "this needs an account — run `{} login` first",
            hint::asp(core)
        );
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
        let raw = item["slug"].as_str().unwrap_or("?");
        match SkillSlug::parse(raw) {
            Ok(slug) if skills_dir::installed(&root, &slug).is_some() => println!("  {slug}"),
            Ok(slug) => println!(
                "  {slug}   (not installed — {} install {slug})",
                hint::asp(core)
            ),
            Err(_) => println!("  {raw:?}   (not a valid slug; cannot be installed)"),
        }
    }
    Ok(())
}

pub fn list(dir: Option<&Path>, json: bool) -> Result<()> {
    let root = skills_dir::resolve(dir)?;
    let mut found: Vec<Receipt> = Vec::new();
    let mut foreign: Vec<String> = Vec::new();

    if root.is_dir() {
        for entry in std::fs::read_dir(&root).with_context(|| format!("read {}", root.display()))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || !entry.path().is_dir() {
                continue;
            }
            match SkillSlug::parse(&name)
                .ok()
                .and_then(|s| skills_dir::installed(&root, &s))
            {
                Some(r) => found.push(r),
                // Listed separately rather than hidden: a user needs to see
                // everything Claude Code will load, not only what we installed.
                None => foreign.push(name),
            }
        }
    }
    found.sort_by(|a, b| a.slug.cmp(&b.slug));
    foreign.sort();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "dir": root,
                "installed": found,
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
    for r in &found {
        let pin = if r.pinned { "  (pinned)" } else { "" };
        println!("  {}  {}  from {}{pin}", r.slug, r.version, r.source.core);
    }
    for name in &foreign {
        println!("  {name}  (not installed by asp)");
    }
    Ok(())
}

pub fn uninstall(slug: &SkillSlug, dir: Option<&Path>) -> Result<()> {
    let root = skills_dir::resolve(dir)?;
    let refuse = |occupant: Occupant| -> Result<()> {
        match occupant {
            Occupant::Nothing => bail!("`{slug}` is not installed"),
            Occupant::Foreign => bail!(
                "{} was not installed by asp. Refusing to delete it.",
                root.join(slug).display()
            ),
            Occupant::Ours(_) => Ok(()),
        }
    };
    // Checked before taking the lock (which creates the directory), and again
    // after, in case another process changed it in between.
    refuse(skills_dir::occupant(&root, slug))?;
    let lock = skills_dir::lock(&root, slug)?;
    refuse(skills_dir::occupant(&root, slug))?;
    skills_dir::remove(&lock, &root, slug)?;
    println!("Removed `{slug}`.");
    Ok(())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn now_rfc3339() -> String {
    // Avoiding a chrono dependency for one timestamp: a fixed-format UTC string
    // assembled by hand.
    let secs = crate::core::now_secs();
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
}
