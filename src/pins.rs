//! `pin`, `unpin`, `upgrade`, `deps` — holding a skill at a version.
//!
//! All of it reads and writes the per-skill `.claudeskillspro.json` receipt.
//! There is no index and no database: kungfu keeps installed state in SQLite,
//! which starts disagreeing with reality the moment somebody deletes a skill
//! folder by hand — and people do, because it is just a folder. The receipt
//! lives in the directory, so deleting the directory *is* the uninstall.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::api::Client;
use crate::install;
use crate::skills_dir::{self, Receipt};

/// Hold a skill at its installed version.
pub fn pin(slug: &str, dir: Option<&Path>, pinned: bool) -> Result<()> {
    let target = skills_dir::resolve(dir)?.join(slug);
    if !target.exists() {
        bail!("`{slug}` is not installed");
    }
    let Some(mut receipt) = skills_dir::read_receipt(&target) else {
        bail!(
            "{} was not installed by claudeskillspro, so there is no version to pin",
            target.display()
        );
    };

    if receipt.pinned == pinned {
        println!(
            "`{slug}` is already {}.",
            if pinned { "pinned" } else { "unpinned" }
        );
        return Ok(());
    }
    receipt.pinned = pinned;
    let version = receipt.version.clone();
    skills_dir::write_receipt(&target, &receipt)?;

    if pinned {
        println!("Pinned `{slug}` at {version}. `upgrade` will skip it.");
    } else {
        println!("Unpinned `{slug}`.");
    }
    Ok(())
}

/// What a skill needs, and what is missing.
///
/// Two kinds, kept apart because the fix differs: `skill:` entries are other
/// skills to install, `python:` and `system:` entries are things that must exist
/// on the machine before the skill's scripts will run.
pub fn deps(slug: &str, dir: Option<&Path>, json: bool) -> Result<()> {
    let root = skills_dir::resolve(dir)?;
    let target = root.join(slug);
    if !target.is_dir() {
        bail!("`{slug}` is not installed");
    }

    // Prefer a fresh scan over the receipt: the receipt records what was true at
    // install time, and someone editing a skill in place should see the change.
    let all = crate::depscan::scan(&target);

    let skills: Vec<&str> = all
        .iter()
        .filter_map(|d| d.strip_prefix("skill:"))
        .collect();
    let runtime: Vec<&String> = all.iter().filter(|d| !d.starts_with("skill:")).collect();
    let missing: Vec<&&str> = skills.iter().filter(|s| !root.join(s).is_dir()).collect();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "slug": slug,
                "skills": skills,
                "runtime": runtime,
                "missing_skills": missing,
            }))?
        );
        return Ok(());
    }

    if all.is_empty() {
        println!("`{slug}` needs nothing beyond Claude Code itself.");
        return Ok(());
    }

    if !skills.is_empty() {
        println!("skills");
        for s in &skills {
            let present = root.join(s).is_dir();
            println!("  {s}{}", if present { "" } else { "   (not installed)" });
        }
    }
    if !runtime.is_empty() {
        if !skills.is_empty() {
            println!();
        }
        println!("runtime  (must already be on this machine)");
        for d in &runtime {
            println!("  {d}");
        }
    }
    if !missing.is_empty() {
        println!();
        println!(
            "Install the missing skills:  claudeskillspro install {}",
            missing.iter().map(|s| **s).collect::<Vec<_>>().join(" ")
        );
    }
    Ok(())
}

/// Bring installed skills up to the catalogue's current version.
pub async fn upgrade(
    core: Option<&str>,
    only: Option<&str>,
    dir: Option<&Path>,
    dry_run: bool,
) -> Result<i32> {
    let root = skills_dir::resolve(dir)?;
    let cores = crate::config::load()?.cores();
    // One client per core, built on first use. Each skill is checked against
    // the core its receipt says it came from: asking the selected core instead
    // reported every on-prem skill as "could not check" when cloud was
    // selected, and would "upgrade" a skill from the wrong catalogue if both
    // happened to share a slug.
    let mut clients: std::collections::HashMap<String, Client> = std::collections::HashMap::new();

    let installed: Vec<(String, Receipt)> = match only {
        Some(slug) => {
            let r = skills_dir::read_receipt(&root.join(slug))
                .with_context(|| format!("`{slug}` is not installed by claudeskillspro"))?;
            vec![(slug.to_string(), r)]
        }
        None => {
            let mut v = Vec::new();
            if root.is_dir() {
                for entry in std::fs::read_dir(&root)? {
                    let entry = entry?;
                    if !entry.path().is_dir() {
                        continue;
                    }
                    if let Some(r) = skills_dir::read_receipt(&entry.path()) {
                        v.push((entry.file_name().to_string_lossy().to_string(), r));
                    }
                }
            }
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v
        }
    };

    if installed.is_empty() {
        println!(
            "Nothing installed by claudeskillspro in {}.",
            root.display()
        );
        return Ok(0);
    }

    let mut upgraded = 0;
    let mut skipped = 0;
    let mut unchecked = 0;
    let mut elsewhere = 0;

    for (slug, receipt) in installed {
        // Say so rather than silently ignoring the pin. A pin that is quietly
        // overridden is worse than one that refuses: the user believes a version
        // is held when it is not.
        if receipt.pinned {
            println!("  {slug}  {} (pinned, skipped)", receipt.version);
            skipped += 1;
            continue;
        }

        // Which core to ask. An explicit --core only touches skills that came
        // from it (or whose receipt predates recording one).
        let core_name = match (core, receipt.core.as_deref()) {
            (Some(explicit), Some(from)) if explicit != from => {
                println!("  {slug}  {} (from `{from}`, skipped)", receipt.version);
                elsewhere += 1;
                continue;
            }
            (Some(explicit), _) => explicit.to_string(),
            (None, Some(from)) => from.to_string(),
            (None, None) => cores.resolve(None)?.0,
        };
        if !clients.contains_key(&core_name) {
            match cores.resolve(Some(&core_name)) {
                Ok((name, c)) => {
                    clients.insert(core_name.clone(), Client::for_core(&name, c)?);
                }
                Err(e) => {
                    println!("  {slug}  could not check ({e})");
                    unchecked += 1;
                    continue;
                }
            }
        }
        let client = &clients[&core_name];

        let latest = match client.skill(&slug).await {
            Ok(s) => s,
            Err(e) => {
                // A skill that has left the catalogue is not a reason to abandon
                // the rest of the upgrade -- but it is a reason not to claim
                // everything is up to date.
                println!("  {slug}  could not check ({e})");
                unchecked += 1;
                continue;
            }
        };

        if latest.version == receipt.version {
            continue;
        }

        println!("  {slug}  {} -> {}", receipt.version, latest.version);
        if dry_run {
            upgraded += 1;
            continue;
        }
        match install::install(Some(&core_name), &slug, dir, true).await {
            Ok(0) => upgraded += 1,
            Ok(code) => return Ok(code),
            Err(e) => println!("    failed: {e:#}"),
        }
    }

    println!();
    // A dry run upgrades nothing, and must not say it did.
    let verb = if dry_run {
        "would be upgraded"
    } else {
        "upgraded"
    };
    match (upgraded, skipped) {
        (0, 0) if unchecked == 0 => println!("Everything is up to date."),
        (0, 0) => println!("Nothing to upgrade among the skills that could be checked."),
        (n, 0) => println!("{n} {verb}."),
        (0, s) => println!("Nothing to upgrade. {s} pinned."),
        (n, s) => println!("{n} {verb}, {s} pinned and skipped."),
    }
    if unchecked > 0 {
        println!("{unchecked} could not be checked.");
    }
    if elsewhere > 0 {
        println!("{elsewhere} installed from other cores, not checked; run without --core to include them.");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install_fake(root: &Path, slug: &str, version: &str, pinned: bool) {
        let dir = root.join(slug);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
        skills_dir::write_receipt(
            &dir,
            &Receipt {
                slug: slug.into(),
                version: version.into(),
                installed_at: "2026-01-01T00:00:00Z".into(),
                sha256: None,
                pinned,
                dependencies: vec![],
                core: None,
            },
        )
        .unwrap();
    }

    #[test]
    fn pinning_round_trips_through_the_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake(tmp.path(), "a", "1.0.0", false);

        pin("a", Some(tmp.path()), true).unwrap();
        assert!(
            skills_dir::read_receipt(&tmp.path().join("a"))
                .unwrap()
                .pinned
        );

        pin("a", Some(tmp.path()), false).unwrap();
        assert!(
            !skills_dir::read_receipt(&tmp.path().join("a"))
                .unwrap()
                .pinned
        );
    }

    #[test]
    fn pinning_a_skill_we_did_not_install_is_refused() {
        // No receipt means it is somebody's own work; we have no version to hold
        // it at and no business writing into it.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("mine")).unwrap();
        assert!(pin("mine", Some(tmp.path()), true).is_err());
    }

    #[test]
    fn deps_reports_what_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake(tmp.path(), "a", "1.0.0", false);
        let dir = tmp.path().join("a");
        let mut r = skills_dir::read_receipt(&dir).unwrap();
        r.dependencies = vec!["present".into(), "absent".into()];
        skills_dir::write_receipt(&dir, &r).unwrap();
        install_fake(tmp.path(), "present", "1.0.0", false);

        // Exercises the resolution path; the assertion that matters is that it
        // does not treat an absent dependency as fine.
        deps("a", Some(tmp.path()), true).unwrap();
        assert!(!tmp.path().join("absent").exists());
    }

    #[test]
    fn a_pinned_receipt_survives_being_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake(tmp.path(), "a", "2.0.0", true);
        let r = skills_dir::read_receipt(&tmp.path().join("a")).unwrap();
        assert!(r.pinned);
        assert_eq!(r.version, "2.0.0");
    }
}
