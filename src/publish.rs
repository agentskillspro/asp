//! `buy`, `verify`, `publish` — the commerce and publisher side.

use std::cmp::Ordering;
use std::path::Path;

use anyhow::{anyhow, bail, Result};
use sha2::{Digest, Sha256};

use crate::api::{ApiError, Client};
use crate::checks::{self, PLACEHOLDER};
use crate::core::{Capability, Kind};
use crate::hint;
use crate::install;
use crate::manifest::{self, Manifest};
use crate::scan::{self, SecurityStatus};
use crate::slug::{self, SkillSlug};
use crate::version;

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
    let then_install = || async {
        let root = crate::skills_dir::Target::default().resolve()?;
        install::install(core, slug, None, &root, install::Options::default()).await
    };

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
/// checked first (structure, scan, packaging, size, SemVer); "Published" is
/// printed only after the bundle is confirmed; and if an upload step fails
/// after this run created the listing, the exit code is
/// [`EXIT_PUBLISH_INCOMPLETE`] and the message says how to finish:
/// `asp publish <path> --resume`, which skips creating the listing and uploads
/// the bundle to the one you already own.
///
/// # Versions
///
/// Every bundle is published as a named version: SKILL.md's `version`, or the
/// listing's current version when SKILL.md has none. The marketplace keeps
/// each published version installable and never replaces one, so publishing
/// to a listing you already own is how a new release goes out (bump `version`
/// and publish again), and re-publishing a version, or publishing an older
/// one, is refused with exit code 1.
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

    // The marketplace files each bundle under its version and orders releases
    // by it, so it must be SemVer. Checked here, before a listing exists, rather
    // than discovered by the upload after one does.
    let local_version = match p.version.as_deref() {
        Some(v) => Some(
            version::parse(v)
                .map_err(|e| {
                    anyhow!("refusing to publish: `version:` in SKILL.md: {e}. The marketplace orders releases by it.")
                })?
                .to_string(),
        ),
        None => None,
    };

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
    let mut created = false;
    if !resume {
        let mut listing = serde_json::json!({
            "slug": slug.as_str(),
            "name": p.name,
            "description": p.description,
            "price_cents": price_cents,
            "private": private,
        });
        if let Some(v) = &local_version {
            listing["version"] = serde_json::Value::String(v.clone());
        }

        match client.publish(listing).await {
            Ok(res) => {
                created = true;
                let note = local_version
                    .as_deref()
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default();
                match res["listing_id"].as_str() {
                    Some(id) => println!("Created listing `{slug}`{note} ({id})."),
                    None => println!("Created listing `{slug}`{note}."),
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
            // Already listed. If it is ours this publishes a new version (or
            // finishes an earlier publish whose upload failed); if it is
            // somebody else's, the upload below is refused and says so.
            Err(ApiError::Conflict(_)) => {
                if price_cents != 0 || private {
                    eprintln!(
                        "note: `{slug}` is already listed, so --price-cents and --private \
                         are not applied: they only take effect when a listing is created."
                    );
                }
            }
            Err(e) => return Err(e.into()),
        }
    }

    let ctx = UploadCtx {
        client: &client,
        slug,
        path,
        asp: &asp,
        resume,
    };
    match upload_bundle(&ctx, local_version.as_deref(), bundle).await {
        Ok(done) => {
            if done.already {
                println!(
                    "`{slug}` {} was already published with exactly this bundle; nothing to do.",
                    done.version
                );
            } else {
                println!("Published `{slug}` {}.", done.version);
            }
            Ok(0)
        }
        // The marketplace said no to this version, or this listing: nothing
        // was changed, and retrying the same thing cannot help.
        Err(UploadError::Refused(e)) => Err(e),
        Err(UploadError::Failed(e)) => {
            eprintln!("error: {e:#}");
            eprintln!();
            if created || resume {
                eprintln!(
                    "`{slug}` is listed but this bundle did not land. Fix the problem above, \
                     then finish publishing with:\n\n    {asp} publish {} --resume",
                    path.display()
                );
                Ok(EXIT_PUBLISH_INCOMPLETE)
            } else {
                eprintln!(
                    "This version of `{slug}` was not published. Fix the problem above, then \
                     publish again:\n\n    {asp} publish {}",
                    path.display()
                );
                Ok(1)
            }
        }
    }
}

/// What [`upload_bundle`] works with.
struct UploadCtx<'a> {
    client: &'a Client,
    slug: &'a SkillSlug,
    path: &'a Path,
    asp: &'a str,
    resume: bool,
}

/// A bundle the marketplace now serves as `version`.
#[derive(Debug)]
struct Delivered {
    version: String,
    /// It was already published with these exact bytes (a `--resume` after a
    /// confirm whose answer was lost).
    already: bool,
}

/// How an upload failed, which decides the exit code.
#[derive(Debug)]
enum UploadError {
    /// The marketplace refused this version or this listing. Nothing changed.
    Refused(anyhow::Error),
    /// Anything else: storage, the network, the scan. Worth retrying once fixed.
    Failed(anyhow::Error),
}

/// Why the marketplace refused a named version, from its 409.
#[derive(Debug, PartialEq, Eq)]
enum VersionConflict {
    /// That version already has a confirmed bundle, which is never replaced.
    AlreadyPublished,
    /// It is not newer than the listing's current version.
    NotNewer { published: String },
    /// Some other 409, in the server's words.
    Other(String),
}

fn version_conflict(said: &str) -> VersionConflict {
    if said.contains("already published") {
        return VersionConflict::AlreadyPublished;
    }
    // "version X is not newer than the published Y; bump the version"
    if let Some((_, rest)) = said.split_once("than the published ") {
        let published = rest
            .split(|c: char| c == ';' || c.is_whitespace())
            .next()
            .unwrap_or("");
        if !published.is_empty() {
            return VersionConflict::NotNewer {
                published: published.to_string(),
            };
        }
    }
    VersionConflict::Other(said.to_string())
}

/// What to tell the publisher about a refused version.
fn explain_version_conflict(slug: &SkillSlug, version: &str, said: &str) -> String {
    match version_conflict(said) {
        VersionConflict::AlreadyPublished => format!(
            "`{slug}` {version} is already published; bump `version` in SKILL.md to publish \
             a new release.\n\n    A published version is never replaced, so everyone who \
             installs {version} gets the same bytes."
        ),
        VersionConflict::NotNewer { published } => {
            let older = version::compare(version, &published) == Some(Ordering::Less);
            let rel = if older {
                "older than"
            } else {
                "not newer than"
            };
            format!(
                "{version} is {rel} the published {published} of `{slug}`; bump `version` in \
                 SKILL.md past {published}.\n\n    Releases only move forward, so \
                 `asp upgrade` never offers anyone a downgrade."
            )
        }
        VersionConflict::Other(said) => {
            format!("the marketplace refused `{slug}` {version}: {said}")
        }
    }
}

/// The version to publish when SKILL.md names none: the listing's current one,
/// still by name, so the server's "never replace a published version" rule
/// applies to it too.
async fn listed_version(ctx: &UploadCtx<'_>) -> Result<String, UploadError> {
    let slug = ctx.slug;
    let listed = match ctx.client.skill(slug).await {
        Ok(s) => s.version,
        Err(ApiError::NotFound(_)) => {
            return Err(UploadError::Refused(anyhow!(
                "there is no listing `{slug}` to upload to; publish without --resume to create it"
            )))
        }
        Err(e) => return Err(UploadError::Failed(e.into())),
    };
    version::parse(&listed).map(|v| v.to_string()).map_err(|_| {
        UploadError::Refused(anyhow!(
            "SKILL.md names no `version`, and the listing `{slug}` is at {listed:?}, which is \
             not SemVer. Add `version: 1.0.0` (or newer) to SKILL.md and publish again."
        ))
    })
}

/// Upload the bundle as `version` (SKILL.md's, else the listing's current one)
/// to a listing the caller owns, and have the server verify what landed.
///
/// The digest recorded is the one the SERVER computes from the object in the
/// bucket, not one we claim here — that is what every future `install` checks
/// against, so it has to describe the bytes rather than the uploader.
async fn upload_bundle(
    ctx: &UploadCtx<'_>,
    local_version: Option<&str>,
    bundle: Vec<u8>,
) -> Result<Delivered, UploadError> {
    use UploadError::{Failed, Refused};
    let (client, slug) = (ctx.client, ctx.slug);
    let version = match local_version {
        Some(v) => v.to_string(),
        None => listed_version(ctx).await?,
    };

    let target = match client.bundle_upload_url(slug, &version).await {
        Ok(t) => t,
        // A `--resume` after a confirm that succeeded but whose answer never
        // arrived: the version is published, and confirming it again is a
        // no-op when the bytes are the same.
        Err(ApiError::Conflict(said))
            if ctx.resume && version_conflict(&said) == VersionConflict::AlreadyPublished =>
        {
            return reconfirm(ctx, &version, &bundle, &said).await;
        }
        Err(ApiError::Conflict(said)) => {
            return Err(Refused(anyhow!(
                "{}",
                explain_version_conflict(slug, &version, &said)
            )))
        }
        Err(ApiError::BadRequest(msg)) => return Err(Refused(anyhow!("{msg}"))),
        Err(ApiError::NotImplemented(msg)) => {
            return Err(Failed(anyhow!(
                "the server cannot accept bundles yet ({msg}); ask its operator to configure \
                 object storage"
            )))
        }
        Err(ApiError::NotFound(_)) => {
            return Err(Refused(anyhow!(
                "there is no listing `{slug}` to upload to; publish without --resume to create it"
            )))
        }
        Err(ApiError::Forbidden(_)) => {
            return Err(Refused(anyhow!(
                "the slug `{slug}` is already listed on this server by another workspace, so \
                 you cannot publish to it.\n\n    The slug comes from the `name:` in SKILL.md \
                 — change it there and publish again."
            )))
        }
        Err(other) => return Err(Failed(other.into())),
    };

    // A server that predates versioned publishing ignores the version and
    // answers with the listing's own. Uploading anyway would serve (and sign)
    // these bytes as a different version, or replace a published release.
    if let Some(listed) = target["version"].as_str() {
        if !version::same(listed, &version) {
            return Err(Refused(anyhow!(
                "`{}` offered an upload for `{slug}` {listed}, not {version}: it does not \
                 support publishing a new version. Nothing was uploaded.",
                client.core_name()
            )));
        }
    }
    if let Some(max) = target["max_bytes"].as_u64() {
        if bundle.len() as u64 > max {
            return Err(Failed(anyhow!(
                "the packaged skill is {} bytes; the server accepts at most {max}",
                bundle.len()
            )));
        }
    }
    let url = target["upload_url"]
        .as_str()
        .ok_or_else(|| Failed(anyhow!("the server did not return an upload URL")))?;

    println!("Uploading the bundle ({} bytes)…", bundle.len());
    client.put_bundle(url, bundle).await.map_err(Failed)?;

    let confirmed = confirm(ctx, &version).await?;
    report_confirmed(&confirmed);
    Ok(Delivered {
        version,
        already: false,
    })
}

/// Confirm `version`'s upload: the server hashes and scans what landed and
/// makes it the listing's current version.
async fn confirm(ctx: &UploadCtx<'_>, version: &str) -> Result<serde_json::Value, UploadError> {
    let slug = ctx.slug;
    let confirmed = ctx
        .client
        .confirm_bundle(slug, version)
        .await
        .map_err(|e| match e {
            // The scanner rejected it. This is the one refusal an author can fix
            // by editing the skill, so it must not read like a server fault.
            ApiError::Unprocessable(_) => UploadError::Failed(anyhow!(
                "the bundle was refused by the server's security scan.\n\n    \
                 Run `{} scan {}` to see what was flagged.",
                ctx.asp,
                ctx.path.display()
            )),
            ApiError::Conflict(said) => UploadError::Refused(anyhow!(
                "{}",
                explain_version_conflict(slug, version, &said)
            )),
            other => UploadError::Failed(other.into()),
        })?;
    if let Some(v) = confirmed["version"].as_str() {
        if !version::same(v, version) {
            return Err(UploadError::Failed(anyhow!(
                "`{}` confirmed `{slug}` {v}, not {version}",
                ctx.client.core_name()
            )));
        }
    }
    Ok(confirmed)
}

/// `--resume` of a version that is already published: confirm it again (a
/// no-op on the server), and succeed only if what is published is exactly this
/// bundle.
async fn reconfirm(
    ctx: &UploadCtx<'_>,
    version: &str,
    bundle: &[u8],
    said: &str,
) -> Result<Delivered, UploadError> {
    let refused = || {
        UploadError::Refused(anyhow!(
            "{}",
            explain_version_conflict(ctx.slug, version, said)
        ))
    };
    let confirmed = confirm(ctx, version).await?;
    let local = install::hex(&Sha256::digest(bundle));
    match confirmed["sha256"].as_str() {
        Some(sha) if sha.eq_ignore_ascii_case(&local) => {
            report_confirmed(&confirmed);
            Ok(Delivered {
                version: version.to_string(),
                already: true,
            })
        }
        // Published, but with different contents than these.
        _ => Err(refused()),
    }
}

fn report_confirmed(confirmed: &serde_json::Value) {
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

    /// The API's own wording for each refusal, as `asp-api` writes it.
    #[test]
    fn version_conflicts_are_told_apart() {
        assert_eq!(
            version_conflict("notes 1.1.0 is already published; bump the version"),
            VersionConflict::AlreadyPublished
        );
        assert_eq!(
            version_conflict(
                "version 1.0.5 is not newer than the published 1.1.0; bump the version"
            ),
            VersionConflict::NotNewer {
                published: "1.1.0".into()
            }
        );
        assert_eq!(
            version_conflict("`x` is already taken on this server"),
            VersionConflict::Other("`x` is already taken on this server".into())
        );
        assert_eq!(
            version_conflict("than the published ;"),
            VersionConflict::Other("than the published ;".into())
        );
    }

    #[test]
    fn version_conflicts_say_what_to_do() {
        let slug = SkillSlug::parse("notes").unwrap();
        let msg = explain_version_conflict(
            &slug,
            "1.0.0",
            "notes 1.0.0 is already published; bump the version",
        );
        assert!(
            msg.starts_with("`notes` 1.0.0 is already published; bump `version` in SKILL.md"),
            "{msg}"
        );
        let msg = explain_version_conflict(
            &slug,
            "1.0.5",
            "version 1.0.5 is not newer than the published 1.1.0; bump the version",
        );
        assert!(
            msg.starts_with("1.0.5 is older than the published 1.1.0 of `notes`"),
            "{msg}"
        );
        assert!(msg.contains("past 1.1.0"), "{msg}");
        // Same precedence, different spelling: not "older".
        let msg = explain_version_conflict(
            &slug,
            "1.1.0+b2",
            "version 1.1.0+b2 is not newer than the published 1.1.0; bump the version",
        );
        assert!(msg.starts_with("1.1.0+b2 is not newer than"), "{msg}");
        let msg = explain_version_conflict(&slug, "2.0.0", "something new");
        assert_eq!(msg, "the marketplace refused `notes` 2.0.0: something new");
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
