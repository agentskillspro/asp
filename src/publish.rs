//! `buy`, `verify`, `publish` — the commerce and publisher side.

use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};

use crate::api::{ApiError, Client};
use crate::checks::{self, PLACEHOLDER};
use crate::core::{Capability, Kind};
use crate::hint;
use crate::install;
use crate::manifest::{self, Manifest};
use crate::scan::{self, SecurityStatus};
use crate::slug::{self, SkillSlug};

/// Exit code for a publish that created the listing but could not finish
/// uploading its bundle. The listing exists and is not installable;
/// `publish --resume` finishes it.
pub const EXIT_PUBLISH_INCOMPLETE: i32 = 6;

/// Largest bundle the marketplace accepts (compressed). Checked locally so an
/// oversized skill is refused before a listing exists.
const MAX_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

/// Buy a skill, then install it.
pub async fn buy(
    core: Option<&str>,
    slug: &SkillSlug,
    crypto: bool,
    no_install: bool,
) -> Result<i32> {
    let asp = hint::asp(core);
    let mut client = Client::resolve(core)?;
    // There is nothing to buy on a server you own, so say that plainly rather
    // than letting the request 404 somewhere confusing.
    client.require(Capability::Purchase).await?;
    if !client.is_authenticated() {
        bail!("buying needs an account — run `{asp} login` first");
    }
    let then_install = || install::install(core, slug, None, install::Options::default());

    let skill = client.skill(slug).await?;
    if skill.price_cents == 0 {
        println!("`{slug}` is free — no purchase needed.");
        return if no_install {
            Ok(0)
        } else {
            then_install().await
        };
    }

    let res = match client.purchase(slug, crypto).await {
        Ok(r) => r,
        Err(ApiError::Unauthorized(_)) => bail!("not signed in — run `{asp} login`"),
        Err(ApiError::Forbidden(msg)) => bail!("{msg}"),
        // The server answers 409 when the workspace already owns the skill,
        // rather than opening a second checkout for it. That is good news, not
        // a failure: go straight to installing.
        Err(ApiError::Conflict(_)) => {
            println!("This workspace already owns `{slug}`.");
            return if no_install {
                Ok(0)
            } else {
                then_install().await
            };
        }
        Err(e) => return Err(e.into()),
    };

    let url = res["checkout"]["url"]
        .as_str()
        .or_else(|| res["url"].as_str())
        .or_else(|| res["checkout_url"].as_str());
    if let Some(url) = url {
        println!("Complete the purchase here:");
        println!();
        println!("    {url}");
        println!();
    }
    if let Some(d) = res.get("discount").filter(|d| !d.is_null()) {
        let cents = |k: &str| d[k].as_i64().map(|c| format!("${:.2}", c as f64 / 100.0));
        match (cents("list_cents"), cents("crypto_cents")) {
            (Some(list), Some(paid)) => println!("Crypto discount applied: {list} -> {paid}"),
            _ => println!("Crypto discount applied: {d}"),
        }
    }

    // The entitlement is granted by the payment provider's webhook when the
    // payment settles, not by this response. Installing now would only meet a
    // 402 and tell the buyer to `buy` again. Say what is actually happening.
    if res["status"].as_str() == Some("pending") {
        if let Some(id) = res["purchase_id"].as_str() {
            println!("Purchase {id} is pending.");
        }
        println!("`{slug}` unlocks when the payment settles. Then:\n\n    {asp} install {slug}");
        return Ok(if no_install {
            0
        } else {
            install::EXIT_PAYMENT_REQUIRED
        });
    }

    if no_install {
        return Ok(0);
    }
    println!("Installing…");
    then_install().await
}

/// Check a skill directory looks publishable. Returns whether it passed.
pub fn verify(path: &Path, json: bool) -> Result<bool> {
    let problems = checks::check(path).problems;
    let ok = problems.is_empty();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "path": path,
                "ok": ok,
                "problems": problems,
            }))?
        );
        return Ok(ok);
    }

    if ok {
        println!("{}: looks publishable.", path.display());
        println!(
            "Run `pruf check {}` for a full quality report.",
            path.display()
        );
    } else {
        println!("{}: {} problem(s)", path.display(), problems.len());
        for p in &problems {
            println!("  - {p}");
        }
    }
    Ok(ok)
}

/// What a skill directory publishes as, once everything local has passed.
struct Prepared {
    slug: SkillSlug,
    name: String,
    description: String,
    version: Option<String>,
    manifest: Manifest,
    body: String,
}

/// Every local check publish makes, in order, before any request that
/// changes anything on the server: structure, placeholder, packaging, scan.
fn prepare(path: &Path) -> Result<Prepared> {
    // Verify before uploading. Publishing something that cannot fire wastes the
    // publisher's time and pollutes the catalogue.
    let checked = checks::check(path);
    if !checked.problems.is_empty() {
        let mut msg = format!("refusing to publish {}:", path.display());
        for p in &checked.problems {
            msg.push_str(&format!("\n  - {p}"));
        }
        bail!(msg);
    }
    let doc = checked
        .doc
        .expect("no problems means the frontmatter parsed");
    let name = doc.name.clone().unwrap_or_default().trim().to_string();
    let description = doc
        .description
        .clone()
        .unwrap_or_default()
        .trim()
        .to_string();

    // `new` scaffolds a placeholder description on purpose -- it is the one
    // line that decides whether the skill fires, so a person has to write it.
    if description.starts_with(PLACEHOLDER) {
        bail!(
            "refusing to publish: `description:` is still the scaffold's placeholder.\n\n    \
             Replace it with a sentence or two saying when the skill applies."
        );
    }

    // Exactly the files that will be uploaded — and exactly the ones scanned.
    let manifest = manifest::collect(path)?;
    let report = scan::scan_manifest(&manifest);
    match report.overall_status {
        SecurityStatus::Critical => {
            scan::print_scan_result(&report, false);
            bail!(
                "refusing to publish: the security scan found critical issues.\n\n    \
                 The server rejects these too, so fix them rather than retrying."
            );
        }
        SecurityStatus::Incomplete => {
            scan::print_scan_result(&report, false);
            bail!("refusing to publish: some files could not be read, so the scan is incomplete");
        }
        _ => {}
    }

    Ok(Prepared {
        slug: slug::slug_for_name(&name)?,
        name,
        description,
        version: doc.version,
        manifest,
        body: doc.body,
    })
}

/// Publish a skill.
///
/// On the marketplace this is three server steps — create the listing, upload
/// its bundle, have the server confirm (hash and scan) it — and only the last
/// makes the skill installable. So everything that can be checked locally is
/// checked first (structure, scan, packaging, size); "Published" is printed
/// only after the bundle is confirmed; and if an upload step fails after the
/// listing exists, the exit code is [`EXIT_PUBLISH_INCOMPLETE`] and the
/// message says how to finish: `asp publish <path> --resume`, which skips
/// creating the listing and uploads the bundle to the one you already own.
pub async fn publish(
    core: Option<&str>,
    path: &Path,
    price_cents: i64,
    private: bool,
    resume: bool,
) -> Result<i32> {
    let p = prepare(path)?;
    let asp = hint::asp(core);

    let mut client = Client::resolve(core)?;
    client.require(Capability::Publish).await?;
    if !client.is_authenticated() {
        bail!("publishing needs an account — run `{asp} login` first");
    }

    if client.core_kind() == Kind::Kungfu {
        if resume {
            bail!("--resume is for the marketplace's bundle upload; kungfu publishes in one step");
        }
        return publish_to_kungfu(&client, path, &p).await.map(|_| 0);
    }

    // Packaged before the listing exists, so a skill that cannot be packaged
    // or is too big is refused without leaving anything behind.
    let bundle = crate::bundle::build(&p.manifest)?;
    if bundle.len() > MAX_UPLOAD_BYTES {
        bail!(
            "the packaged skill is {} bytes; the marketplace accepts at most {} MiB. \
             See what is in it with `asp package --list {}`.",
            bundle.len(),
            MAX_UPLOAD_BYTES / 1024 / 1024,
            path.display()
        );
    }

    let slug = &p.slug;
    let version_note = p
        .version
        .as_deref()
        .map(|v| format!(" {v}"))
        .unwrap_or_default();

    if !resume {
        let mut listing = serde_json::json!({
            "slug": slug.as_str(),
            "name": p.name,
            "description": p.description,
            "price_cents": price_cents,
            "private": private,
        });
        if let Some(v) = &p.version {
            listing["version"] = serde_json::Value::String(v.clone());
        }

        match client.publish(listing).await {
            Ok(res) => {
                if let Some(id) = res["listing_id"].as_str() {
                    println!("Created listing `{slug}`{version_note} ({id}).");
                }
            }
            // 402 on publish does NOT mean "buy this skill" — it means the
            // workspace has no connected publisher account to be paid through.
            Err(ApiError::PaymentRequired(_)) => bail!(
                "this workspace has no connected publisher account yet, so there is \
                 nowhere to pay out to.\n\n    Connect one at https://console.agentskillspro.com/publisher"
            ),
            Err(ApiError::Forbidden(_)) if private => bail!(
                "private listings need the Enterprise plan; this workspace can publish \
                 publicly. See https://console.agentskillspro.com/billing"
            ),
            Err(ApiError::Forbidden(msg)) => bail!("{msg}"),
            Err(ApiError::Conflict(_)) => bail!(
                "the slug `{slug}` is already listed on this server.\n\n    \
                 If it is your listing and an earlier publish did not finish uploading, \
                 finish it with:\n\n        {asp} publish {} --resume\n\n    \
                 Otherwise the slug comes from the `name:` in SKILL.md — change it there \
                 and publish again.",
                path.display()
            ),
            Err(e) => return Err(e.into()),
        }
    }

    match upload_bundle(&client, slug, p.version.as_deref(), bundle, path).await {
        Ok(()) => {
            println!("Published `{slug}`{version_note}.");
            Ok(0)
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            eprintln!();
            eprintln!(
                "`{slug}` is listed but has no installable bundle yet. Fix the problem above, \
                 then finish publishing with:\n\n    {asp} publish {} --resume",
                path.display()
            );
            Ok(EXIT_PUBLISH_INCOMPLETE)
        }
    }
}

/// Upload the bundle to a listing the caller owns and have the server verify
/// what landed.
///
/// The digest recorded is the one the SERVER computes from the object in the
/// bucket, not one we claim here — that is what every future `install` checks
/// against, so it has to describe the bytes rather than the uploader.
async fn upload_bundle(
    client: &Client,
    slug: &SkillSlug,
    local_version: Option<&str>,
    bundle: Vec<u8>,
    path: &Path,
) -> Result<()> {
    let target = client.bundle_upload_url(slug).await.map_err(|e| match e {
        ApiError::NotImplemented(msg) => anyhow!(
            "the server cannot accept bundles yet ({msg}); ask its operator to configure \
             object storage"
        ),
        ApiError::NotFound(_) => anyhow!(
            "there is no listing `{slug}` to upload to; publish without --resume to create it"
        ),
        ApiError::Forbidden(_) => anyhow!(
            "the listing `{slug}` belongs to another workspace; you cannot upload a bundle to it"
        ),
        other => other.into(),
    })?;

    // The listing's version is fixed when it is created; a bundle uploaded to
    // it is served (and signed) as that version.
    if let (Some(listed), Some(local)) = (target["version"].as_str(), local_version) {
        if listed != local {
            bail!(
                "the listing `{slug}` is version {listed}, but SKILL.md says {local}. The \
                 marketplace cannot change a listing's version yet, so this bundle would be \
                 served under the wrong version; nothing was uploaded."
            );
        }
    }
    if let Some(max) = target["max_bytes"].as_u64() {
        if bundle.len() as u64 > max {
            bail!(
                "the packaged skill is {} bytes; the server accepts at most {max}",
                bundle.len()
            );
        }
    }
    let url = target["upload_url"]
        .as_str()
        .context("the server did not return an upload URL")?;

    println!("Uploading the bundle ({} bytes)…", bundle.len());
    client.put_bundle(url, bundle).await?;

    let confirmed = client.confirm_bundle(slug).await.map_err(|e| match e {
        // The scanner rejected it. This is the one refusal an author can fix by
        // editing the skill, so it must not read like a server fault.
        ApiError::Unprocessable(_) => anyhow!(
            "the bundle was refused by the server's security scan.\n\n    \
             Run `asp scan {}` to see what was flagged.",
            path.display()
        ),
        other => other.into(),
    })?;

    if let Some(sha) = confirmed["sha256"].as_str().filter(|s| s.len() >= 16) {
        println!(
            "Bundle verified: sha256 {}…{}",
            &sha[..8],
            &sha[sha.len() - 8..]
        );
    }
    if let Some(scan) = confirmed["scan"].as_str() {
        println!("Security scan: {scan}");
    }
    Ok(())
}

/// Publish to a kungfu server, through its `POST /v1/skills`.
///
/// kungfu's create API takes the instructions and the files as text and writes
/// its own SKILL.md, so -- like installing from it -- the round trip keeps
/// `name` and `description` but not other frontmatter. The files sent are the
/// same manifest the marketplace bundle would hold.
async fn publish_to_kungfu(client: &Client, path: &Path, p: &Prepared) -> Result<()> {
    let mut files = Vec::new();
    let mut binary = Vec::new();
    for e in &p.manifest.files {
        if e.rel.as_str() == "SKILL.md" {
            continue;
        }
        match String::from_utf8(manifest::read(e)?) {
            Ok(text) => files.push(serde_json::json!({ "path": e.rel.as_str(), "content": text })),
            Err(_) => binary.push(e.rel.to_string()),
        }
    }
    if !binary.is_empty() {
        bail!(
            "kungfu's publish API takes text files only, and this skill has binary ones: {}.\n\n    \
             Copy the skill into the server's skills directory instead.",
            binary.join(", ")
        );
    }

    let res = client
        .kungfu_create(serde_json::json!({
            "name": p.slug.as_str(),
            "description": p.description,
            "instructions": p.body,
            "files": files,
        }))
        .await;
    match res {
        Ok(_) => {}
        Err(ApiError::Conflict(_)) => bail!(
            "a skill called `{}` already exists on `{}`.",
            p.slug,
            client.core_name()
        ),
        Err(ApiError::Unprocessable(_)) => bail!(
            "`{}` refused the skill on its security scan.\n\n    \
             Run `asp scan {}` to see what was flagged.",
            client.core_name(),
            path.display()
        ),
        Err(e) => return Err(e.into()),
    }

    println!("Published `{}` to `{}`.", p.slug, client.core_name());
    println!(
        "note: kungfu rebuilds SKILL.md from the name, description and instructions; \
         other frontmatter keys (version, license, ...) are not kept."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_rejects_a_directory_with_no_skill_md() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!verify(tmp.path(), true).unwrap());
    }

    #[test]
    fn verify_rejects_frontmatter_missing_a_description() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("SKILL.md"), "---\nname: X\n---\nbody").unwrap();
        assert!(!verify(tmp.path(), true).unwrap());
    }

    #[test]
    fn verify_accepts_a_well_formed_skill() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("SKILL.md"),
            "---\nname: Contract Review\ndescription: Flags risky clauses and missing terms in contracts\n---\nbody",
        )
        .unwrap();
        assert!(verify(tmp.path(), true).unwrap());
    }

    /// The exact shape `asp new` scaffolds is refused by publish, locally,
    /// before anything is sent.
    #[test]
    fn a_scaffold_is_refused_before_any_request() {
        let tmp = tempfile::tempdir().unwrap();
        crate::local::new("My Test Skill", Some(tmp.path())).unwrap();
        let err = prepare(&tmp.path().join("my-test-skill"))
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("placeholder"), "{err}");
    }

    #[test]
    fn prepare_names_the_slug_and_version() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("SKILL.md"),
            "---\nname: Contract Review\ndescription: >-\n  Flags risky clauses and\n  missing terms.\nversion: 1.2.3\n---\nbody",
        )
        .unwrap();
        let p = prepare(tmp.path()).unwrap();
        assert_eq!(p.slug.as_str(), "contract-review");
        assert_eq!(p.description, "Flags risky clauses and missing terms.");
        assert_eq!(p.version.as_deref(), Some("1.2.3"));
    }
}
