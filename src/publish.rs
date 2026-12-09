//! `buy`, `verify`, `publish` — the commerce and publisher side.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::api::{ApiError, Client};
use crate::core::Capability;
use crate::install;

/// Buy a skill, then install it.
pub async fn buy(core: Option<&str>, slug: &str, crypto: bool, no_install: bool) -> Result<i32> {
    let mut client = Client::resolve(core)?;
    // There is nothing to buy on a server you own, so say that plainly rather
    // than letting the request 404 somewhere confusing.
    client.require(Capability::Purchase).await?;
    if !client.is_authenticated() {
        bail!("buying needs an account — run `claudeskillspro login` first");
    }

    let skill = client.skill(slug).await?;
    if skill.price_cents == 0 {
        println!("`{slug}` is free — no purchase needed.");
        return if no_install {
            Ok(0)
        } else {
            install::install(core, slug, None, false).await
        };
    }

    let res = match client.purchase(slug, crypto).await {
        Ok(r) => r,
        Err(ApiError::Unauthorized(_)) => bail!("not signed in — run `claudeskillspro login`"),
        Err(ApiError::Forbidden(msg)) => bail!("{msg}"),
        // The server answers 409 when the workspace already owns the skill,
        // rather than opening a second checkout for it. That is good news, not
        // a failure: go straight to installing.
        Err(ApiError::Conflict(_)) => {
            println!("This workspace already owns `{slug}`.");
            return if no_install {
                Ok(0)
            } else {
                install::install(core, slug, None, false).await
            };
        }
        Err(e) => return Err(e.into()),
    };

    // The checkout URL is nested under `checkout`; reading only top-level keys
    // printed nothing at all, so `buy` finished silently with no way to pay.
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
    // 402 and tell the buyer to `buy` again -- a loop that ends in a second
    // purchase. Say what is actually happening instead.
    if res["status"].as_str() == Some("pending") {
        if let Some(id) = res["purchase_id"].as_str() {
            println!("Purchase {id} is pending.");
        }
        println!(
            "`{slug}` unlocks when the payment settles. Then:\n\n    claudeskillspro install {slug}"
        );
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
    install::install(core, slug, None, false).await
}

/// Check a skill directory looks publishable.
///
/// Local, structural checks only. `pruf` is the real linter — "does this skill
/// actually fire?" — and this deliberately does not pretend to replace it; it
/// catches the things that would make a publish fail outright.
///
/// Returns whether the skill passed.
pub fn verify(path: &Path, json: bool) -> Result<bool> {
    let problems = problems(path)?;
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

/// The structural problems with a skill, without printing anything.
///
/// Separate from [`verify`] because `test` needs the answer while producing its
/// own output — calling the printing version to get a boolean made it emit a
/// stray JSON blob in the middle of a human-readable report.
pub fn problems(path: &Path) -> Result<Vec<String>> {
    let mut problems: Vec<String> = Vec::new();

    let skill_md = path.join("SKILL.md");
    if !skill_md.is_file() {
        problems.push(format!("no SKILL.md in {}", path.display()));
    } else {
        let body = std::fs::read_to_string(&skill_md)
            .with_context(|| format!("read {}", skill_md.display()))?;
        let fm = frontmatter(&body);
        match fm {
            None => problems
                .push("SKILL.md has no YAML frontmatter — it must start with a `---` block".into()),
            Some(fm) => {
                // These two are what Claude Code matches on to decide whether a
                // skill applies. A skill missing either will never fire, which is
                // the single most common reason a published skill does nothing.
                for key in ["name", "description"] {
                    if !fm
                        .lines()
                        .any(|l| l.trim_start().starts_with(&format!("{key}:")))
                    {
                        problems.push(format!("frontmatter is missing `{key}:`"));
                    }
                }
                if fm
                    .lines()
                    .any(|l| l.trim_start().starts_with("description:"))
                {
                    let text = block_value(&fm, "description").unwrap_or_default();
                    if text.len() < 20 {
                        problems.push(
                            "`description:` is very short. It is what the model matches on to \
                             decide whether the skill applies, so vague descriptions do not fire."
                                .into(),
                        );
                    }
                }
            }
        }
    }

    Ok(problems)
}

/// Publish a skill to the marketplace.
pub async fn publish(
    core: Option<&str>,
    path: &Path,
    price_cents: i64,
    private: bool,
) -> Result<()> {
    let mut client = Client::resolve(core)?;
    client.require(Capability::Publish).await?;
    if !client.is_authenticated() {
        bail!("publishing needs an account — run `claudeskillspro login` first");
    }

    // Verify before uploading. Publishing something that cannot fire wastes the
    // publisher's time and pollutes the catalogue.
    if !verify(path, false)? {
        bail!("refusing to publish: fix the problems above first");
    }

    // Scan before the listing exists, not just before the bundle is accepted.
    // The server scans too and is the authority, but it does so at bundle-confirm
    // — by which point the listing row has been created, so a refusal there
    // leaves a marketplace entry whose install can never work. Catching it here
    // means the common case never gets that far.
    let report = crate::scan::scan_skill(path)?;
    if report.overall_status == crate::scan::SecurityStatus::Critical {
        crate::scan::print_scan_result(&report, false);
        bail!(
            "refusing to publish: the security scan found critical issues.\n\n    \
             The server rejects these too, so fix them rather than retrying."
        );
    }

    let body = std::fs::read_to_string(path.join("SKILL.md"))?;
    let fm = frontmatter(&body).unwrap_or_default();

    // `new` scaffolds a placeholder description on purpose -- it is the one
    // line that decides whether the skill fires, so it has to be written by a
    // person. `verify` lets the scaffold through so the first commands people
    // run are not failures; publishing it is another matter.
    if block_value(&fm, "description")
        .unwrap_or_default()
        .starts_with(PLACEHOLDER)
    {
        bail!(
            "refusing to publish: `description:` is still the scaffold's placeholder.\n\n    \
             Replace it with a sentence or two saying when the skill applies."
        );
    }
    // block_value, NOT a plain read of the text after the colon. A scaffolded
    // skill writes `description: >-` with the sentences indented underneath, so
    // the naive reader published the literal string ">-" as the marketplace
    // description — on exactly the skills that came from `claudeskillspro new`.
    let name = block_value(&fm, "name").unwrap_or_else(|| "untitled".into());
    let description = block_value(&fm, "description").unwrap_or_default();
    let slug = slugify(&name);
    // `version:` at the top level (what `new` scaffolds) or under `metadata:`
    // (the Agent Skills spec's place for it, and the only one kungfu reads).
    // It was never sent, so every listing was published as 1.0.0 whatever the
    // SKILL.md said -- and `upgrade` compares exactly this field.
    let version = skill_version(&fm);

    if client.core_kind() == crate::core::Kind::Kungfu {
        return publish_to_kungfu(&client, path, &slug, &description, &body).await;
    }

    let mut listing = serde_json::json!({
        "slug": slug,
        "name": name,
        "description": description,
        "price_cents": price_cents,
        "private": private,
    });
    if let Some(v) = &version {
        listing["version"] = serde_json::Value::String(v.clone());
    }

    let res = match client.publish(listing).await {
        Ok(r) => r,
        // 402 on publish does NOT mean "buy this skill" — it means the workspace
        // has no connected publisher account to be paid through. The generic
        // PaymentRequired text renders the operation name as a slug and tells the
        // publisher to purchase something called `publish`.
        Err(ApiError::PaymentRequired(_)) => bail!(
            "this workspace has no connected publisher account yet, so there is \
             nowhere to pay out to.\n\n    Connect one at https://console.claudeskillspro.com/publisher"
        ),
        Err(ApiError::Forbidden(_)) if private => bail!(
            "private listings need the Enterprise plan; this workspace can publish \
             publicly. See https://console.claudeskillspro.com/billing"
        ),
        Err(ApiError::Forbidden(msg)) => bail!("{msg}"),
        // Said in terms of the slug. The generic Conflict text renders the
        // operation name, which told publishers that "`publish` is already taken".
        Err(ApiError::Conflict(_)) => bail!(
            "the slug `{slug}` is already listed on this server.\n\n    \
             The slug comes from the `name:` in SKILL.md — change it there and \
             publish again."
        ),
        Err(e) => return Err(e.into()),
    };

    println!(
        "Published `{slug}`{}.",
        version
            .as_deref()
            .map(|v| format!(" {v}"))
            .unwrap_or_default()
    );
    if let Some(id) = res["listing_id"].as_str() {
        println!("listing: {id}");
    }

    // A listing with no bundle is a marketplace row whose install command always
    // fails, so publishing is not finished until the bytes are up and the server
    // has hashed them.
    upload_bundle(&client, &slug, path).await?;
    Ok(())
}

/// What `new` writes into `description:`; see [`publish`].
const PLACEHOLDER: &str = "REPLACE ME.";

/// Publish to a kungfu server, through its `POST /v1/skills`.
///
/// kungfu advertises `publish`, but the CLI only knew the marketplace's
/// listing endpoint, so publishing to an on-prem core 404'd and reported "no
/// skill called `publish`". kungfu's create API takes the instructions and the
/// files as text and writes its own SKILL.md, so -- like installing from it --
/// the round trip keeps `name` and `description` but not other frontmatter.
async fn publish_to_kungfu(
    client: &Client,
    path: &Path,
    slug: &str,
    description: &str,
    skill_md: &str,
) -> Result<()> {
    let (_, instructions) = crate::local::split_skill(skill_md);

    let mut files = Vec::new();
    let mut binary = Vec::new();
    collect_files(path, path, &mut files, &mut binary)?;
    if !binary.is_empty() {
        bail!(
            "kungfu's publish API takes text files only, and this skill has binary ones: {}.\n\n    \
             Copy the skill into the server's skills directory instead.",
            binary.join(", ")
        );
    }

    let res = client
        .kungfu_create(serde_json::json!({
            "name": slug,
            "description": description,
            "instructions": instructions,
            "files": files
                .iter()
                .map(|(p, c)| serde_json::json!({ "path": p, "content": c }))
                .collect::<Vec<_>>(),
        }))
        .await;
    match res {
        Ok(_) => {}
        Err(ApiError::Conflict(_)) => bail!(
            "a skill called `{slug}` already exists on `{}`.",
            client.core_name()
        ),
        Err(ApiError::Other(e)) if e.to_string().contains("422") => bail!(
            "`{}` refused the skill on its security scan.\n\n    \
             Run `claudeskillspro scan {}` to see what was flagged.",
            client.core_name(),
            path.display()
        ),
        Err(e) => return Err(e.into()),
    }

    println!("Published `{slug}` to `{}`.", client.core_name());
    println!(
        "note: kungfu rebuilds SKILL.md from the name, description and instructions; \
         other frontmatter keys (version, license, ...) are not kept."
    );
    Ok(())
}

/// Every file under `root` except SKILL.md, hidden files and build output, as
/// (relative path, text). Non-UTF-8 files are reported in `binary`.
fn collect_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, String)>,
    binary: &mut Vec<String>,
) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .collect::<std::result::Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            collect_files(root, &p, out, binary)?;
            continue;
        }
        let rel = p
            .strip_prefix(root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "SKILL.md" {
            continue;
        }
        match std::fs::read(&p) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => out.push((rel, text)),
                Err(_) => binary.push(rel),
            },
            Err(e) => return Err(e).with_context(|| format!("read {}", p.display())),
        }
    }
    Ok(())
}

/// Package the skill, upload it, and have the server verify what landed.
///
/// The digest recorded is the one the SERVER computes from the object in the
/// bucket, not one we claim here — that is what every future `install` checks
/// against, so it has to describe the bytes rather than the uploader.
async fn upload_bundle(client: &Client, slug: &str, path: &Path) -> Result<()> {
    let bundle = crate::local::build_bundle(path)?;
    println!("Uploading the bundle ({} bytes)…", bundle.len());

    let target = match client.bundle_upload_url(slug).await {
        Ok(t) => t,
        Err(ApiError::NotImplemented(msg)) => {
            // No object storage configured. The listing exists and is otherwise
            // fine; say what is missing rather than reporting a clean publish.
            eprintln!("warning: the server cannot accept bundles yet ({msg}).");
            eprintln!("         `{slug}` is listed but not installable.");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    let url = target["upload_url"]
        .as_str()
        .context("the server did not return an upload URL")?;

    client.put_bundle(url, bundle).await?;

    let confirmed = client.confirm_bundle(slug).await.map_err(|e| match e {
        // The scanner rejected it. This is the one refusal an author can fix by
        // editing the skill, so it must not read like a server fault.
        ApiError::Other(inner) if inner.to_string().contains("422") => anyhow::anyhow!(
            "the bundle was refused by the security scan.\n\n    \
             Run `claudeskillspro scan {path}` to see what was flagged.",
            path = path.display()
        ),
        other => other.into(),
    })?;

    if let Some(sha) = confirmed["sha256"].as_str() {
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

/// The YAML frontmatter block, if there is one.
fn frontmatter(body: &str) -> Option<String> {
    let rest = body.strip_prefix("---")?;
    let end = rest.find("\n---")?;
    Some(rest[..end].to_string())
}

/// A frontmatter value, including YAML block scalars.
///
/// `description:` is routinely written as a folded block —
///
/// ```yaml
/// description: >-
///   Flags risky clauses and missing terms, citing clause numbers.
/// ```
///
/// — because a good description is a sentence or two, and nobody writes that on
/// one line. Reading only the text after the colon sees an empty string there,
/// which made `verify` report "description is very short" for exactly the skills
/// that had taken the trouble to write a proper one.
pub(crate) fn block_value(fm: &str, key: &str) -> Option<String> {
    let mut lines = fm.lines();
    let head = lines.find(|l| l.trim_start().starts_with(&format!("{key}:")))?;
    let inline = head.split_once(':').map(|x| x.1.trim()).unwrap_or("");

    // A plain `key: value`.
    if !inline.starts_with('>') && !inline.starts_with('|') {
        return Some(inline.trim_matches('"').trim_matches('\'').to_string());
    }

    // A block scalar: take the indented continuation lines that follow.
    let indent = head.len() - head.trim_start().len();
    let mut out = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let this_indent = line.len() - line.trim_start().len();
        if this_indent <= indent {
            break; // back to sibling keys
        }
        out.push(line.trim());
    }
    Some(out.join(" "))
}

/// The skill's version: a top-level `version:`, else `version:` directly under
/// `metadata:`. Deliberately not [`block_value`], which matches an indented key
/// anywhere -- including a dependency's `version: "^1.0"` constraint.
pub(crate) fn skill_version(fm: &str) -> Option<String> {
    let clean = |v: &str| {
        let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
        (!v.is_empty()).then_some(v)
    };
    let mut in_metadata = false;
    let mut from_metadata = None;
    for line in fm.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            if let Some(v) = line.strip_prefix("version:") {
                return clean(v);
            }
            in_metadata = line.trim_end() == "metadata:";
            continue;
        }
        if in_metadata && from_metadata.is_none() {
            if let Some(v) = line.trim_start().strip_prefix("version:") {
                from_metadata = clean(v);
            }
        }
    }
    from_metadata
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true; // leading dashes are never wanted
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_is_extracted_or_absent() {
        assert_eq!(
            frontmatter("---\nname: X\n---\nbody").as_deref(),
            Some("\nname: X")
        );
        assert!(frontmatter("no frontmatter here").is_none());
        // An unterminated block is not frontmatter, and must not be treated as
        // if the whole file were metadata.
        assert!(frontmatter("---\nname: X\nbody with no close").is_none());
    }

    #[test]
    fn a_folded_description_is_read_not_treated_as_empty() {
        // The shape every well-written skill uses. Reading only the text after
        // the colon saw "" here and reported "description is very short" for
        // exactly the skills that had written a proper one.
        let fm = "name: X\ndescription: >-\n  Flags risky clauses and missing terms in\n  commercial contracts, citing clause numbers.\nversion: 1.0.0";
        let d = block_value(fm, "description").unwrap();
        assert!(d.starts_with("Flags risky clauses"), "got: {d}");
        assert!(
            d.contains("citing clause numbers"),
            "continuation lines must join: {d}"
        );
        assert!(!d.contains("version"), "must stop at the next key: {d}");

        // A literal block works the same way.
        let fm2 = "description: |\n  line one\n  line two\nname: X";
        assert_eq!(
            block_value(fm2, "description").unwrap(),
            "line one line two"
        );

        // And a plain inline value still works.
        assert_eq!(
            block_value("description: short and inline", "description").unwrap(),
            "short and inline"
        );
    }

    #[test]
    fn fields_are_read_and_unquoted() {
        let fm = "name: \"Contract Review\"\ndescription: 'Flags risk'";
        assert_eq!(block_value(fm, "name").as_deref(), Some("Contract Review"));
        assert_eq!(
            block_value(fm, "description").as_deref(),
            Some("Flags risk")
        );
        assert_eq!(block_value(fm, "missing"), None);
    }

    #[test]
    fn the_version_is_read_from_the_top_level_or_metadata_only() {
        assert_eq!(
            skill_version("\nname: x\nversion: 1.2.3\n").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            skill_version("name: x\nmetadata:\n  author: me\n  version: \"2.0.0\"\n").as_deref(),
            Some("2.0.0")
        );
        // A dependency's constraint is not the skill's version.
        assert_eq!(
            skill_version("name: x\ndependencies:\n  - name: y\n    version: \"^1.0\"\n"),
            None
        );
        assert_eq!(skill_version("name: x"), None);
    }

    #[test]
    fn slugs_are_url_safe_and_have_no_stray_dashes() {
        assert_eq!(slugify("Contract Review"), "contract-review");
        assert_eq!(slugify("  UK Mortgage  Adviser! "), "uk-mortgage-adviser");
        assert_eq!(slugify("SOAP (clinical) note"), "soap-clinical-note");
    }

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

    /// The exact shape `claudeskillspro new` scaffolds. Publishing it used to put
    /// the literal string ">-" into the marketplace as the description — so the
    /// skills most likely to be a first publish were the ones that broke.
    #[test]
    fn a_scaffolded_folded_description_publishes_as_prose() {
        let fm = "\nname: my-test-skill\ndescription: >-\n  REPLACE ME. Describe exactly when this skill applies, in one or two\n  sentences, using the words someone would actually use.\nversion: 0.1.0";
        let d = block_value(fm, "description").unwrap();
        assert!(
            !d.starts_with('>'),
            "the block marker leaked into the value: {d:?}"
        );
        assert!(d.starts_with("REPLACE ME."), "{d:?}");
        assert!(d.ends_with("would actually use."), "{d:?}");
        assert_eq!(block_value(fm, "name").as_deref(), Some("my-test-skill"));
    }
}
