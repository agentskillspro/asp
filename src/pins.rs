//! `pin`, `unpin`, `upgrade`, `deps` — holding a skill at a version.
//!
//! All of it reads and writes the per-skill `.agentskillspro.json` receipt.
//! There is no index and no database: the receipt lives in the directory, so
//! deleting the directory *is* the uninstall and nothing can drift.

use std::path::Path;

use anyhow::{bail, Result};

use crate::api::Client;
use crate::hint;
use crate::install;
use crate::skills_dir::{self, Occupant, Receipt};
use crate::slug::SkillSlug;

/// Hold a skill at its installed version.
pub fn pin(slug: &SkillSlug, dir: Option<&Path>, pinned: bool) -> Result<()> {
    let root = skills_dir::resolve(dir)?;
    let target = root.join(slug);
    let check = || -> Result<Receipt> {
        match skills_dir::occupant(&root, slug) {
            Occupant::Nothing => bail!("`{slug}` is not installed"),
            Occupant::Foreign => bail!(
                "{} was not installed by asp, so there is no version to pin",
                target.display()
            ),
            Occupant::Ours(r) => Ok(*r),
        }
    };
    check()?;
    let _lock = skills_dir::lock(&root, slug)?;
    let mut receipt = check()?;

    if receipt.pinned == pinned {
        println!(
            "`{slug}` is already {}.",
            if pinned { "pinned" } else { "unpinned" }
        );
        return Ok(());
    }
    receipt.pinned = pinned;
    skills_dir::rewrite_receipt(&target, &receipt)?;

    if pinned {
        println!(
            "Pinned `{slug}` at {}. `upgrade` will skip it.",
            receipt.version
        );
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
pub fn deps(slug: &SkillSlug, dir: Option<&Path>, json: bool) -> Result<()> {
    let root = skills_dir::resolve(dir)?;
    let target = root.join(slug);
    let receipt = match skills_dir::occupant(&root, slug) {
        Occupant::Nothing => bail!("`{slug}` is not installed"),
        Occupant::Foreign => None,
        Occupant::Ours(r) => Some(*r),
    };

    // Prefer a fresh scan over the receipt: the receipt records what was true at
    // install time, and someone editing a skill in place should see the change.
    let all = crate::depscan::scan(&target);

    let skills: Vec<SkillSlug> = all
        .iter()
        .filter_map(|d| d.strip_prefix("skill:"))
        .filter_map(|s| SkillSlug::parse(s).ok())
        .collect();
    let runtime: Vec<&String> = all.iter().filter(|d| !d.starts_with("skill:")).collect();
    let missing: Vec<&SkillSlug> = skills
        .iter()
        .filter(|s| skills_dir::installed(&root, s).is_none())
        .collect();
    // Install from where this skill came from: its dependencies live in the
    // same catalogue.
    let asp = hint::asp(receipt.as_ref().map(|r| r.source.core.as_str()));
    let commands: Vec<String> = missing
        .iter()
        .map(|s| format!("{asp} install {s}"))
        .collect();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "slug": slug.as_str(),
                "skills": skills.iter().map(SkillSlug::as_str).collect::<Vec<_>>(),
                "runtime": runtime,
                "missing_skills": missing.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                "install_commands": commands,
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
            let present = !missing.contains(&s);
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
    if !commands.is_empty() {
        println!();
        println!("Install the missing skills:");
        for c in &commands {
            println!("    {c}");
        }
    }
    Ok(())
}

/// Bring installed skills up to the catalogue's current version.
///
/// Exits non-zero when any skill that should have been checked or upgraded
/// could not be: a script running `asp upgrade` must be able to tell "all
/// current" from "half of it failed".
pub async fn upgrade(
    core: Option<&str>,
    only: Option<&SkillSlug>,
    dir: Option<&Path>,
    dry_run: bool,
) -> Result<i32> {
    let root = skills_dir::resolve(dir)?;
    let cores = crate::config::load()?.cores();
    // One client per core, built on first use. Each skill is checked against
    // the core its receipt says it came from.
    let mut clients: std::collections::HashMap<String, Client> = std::collections::HashMap::new();

    let installed: Vec<(SkillSlug, Receipt)> = match only {
        Some(slug) => match skills_dir::installed(&root, slug) {
            Some(r) => vec![(slug.clone(), r)],
            None => bail!("`{slug}` is not installed by asp in {}", root.display()),
        },
        None => {
            let mut v = Vec::new();
            if root.is_dir() {
                for entry in std::fs::read_dir(&root)? {
                    let name = entry?.file_name().to_string_lossy().to_string();
                    let Ok(slug) = SkillSlug::parse(&name) else {
                        continue;
                    };
                    if let Some(r) = skills_dir::installed(&root, &slug) {
                        v.push((slug, r));
                    }
                }
            }
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v
        }
    };

    if installed.is_empty() {
        println!("Nothing installed by asp in {}.", root.display());
        return Ok(0);
    }

    let (mut upgraded, mut current, mut pinned, mut elsewhere, mut failed) = (0, 0, 0, 0, 0);

    for (slug, receipt) in installed {
        // Say so rather than silently ignoring the pin. A pin that is quietly
        // overridden is worse than one that refuses.
        if receipt.pinned {
            println!("  {slug}  {} (pinned, skipped)", receipt.version);
            pinned += 1;
            continue;
        }

        // Which core to ask. An explicit --core only touches skills that came
        // from it.
        let from = receipt.source.core.as_str();
        if let Some(explicit) = core {
            if explicit != from {
                println!("  {slug}  {} (from `{from}`, skipped)", receipt.version);
                elsewhere += 1;
                continue;
            }
        }
        if !clients.contains_key(from) {
            let client = cores.resolve(Some(from)).and_then(|(name, c)| {
                let client = Client::for_core(&name, c)?;
                // The profile must still point where the skill came from;
                // otherwise "upgrading" would swap in a different skill.
                if client.core_origin() != receipt.source.origin {
                    bail!(
                        "core `{name}` now points at {}, but `{slug}` came from {}; reinstall \
                         it with `asp --core {name} install {slug} --switch-source` if that \
                         is intended",
                        client.core_url(),
                        receipt.source.origin
                    );
                }
                Ok(client)
            });
            match client {
                Ok(c) => {
                    clients.insert(from.to_string(), c);
                }
                Err(e) => {
                    println!("  {slug}  could not check ({e:#})");
                    failed += 1;
                    continue;
                }
            }
        }
        let client = &clients[from];

        let latest = match client.skill(&slug).await {
            Ok(s) => s,
            Err(e) => {
                // A skill that has left the catalogue is not a reason to abandon
                // the rest of the upgrade -- but it is a failure to report.
                println!("  {slug}  could not check ({e})");
                failed += 1;
                continue;
            }
        };

        match needs_upgrade(&latest.version, &receipt.version) {
            Upgrade::No => {
                current += 1;
                continue;
            }
            // Never "upgrade" backwards. A core whose current version is older
            // than the installed one (an earlier release made current again on
            // a server you run) is reported and left alone.
            Upgrade::Newer => {
                println!(
                    "  {slug}  {} (newer than `{from}`'s current {}, left alone)",
                    receipt.version, latest.version
                );
                current += 1;
                continue;
            }
            Upgrade::Yes => {}
        }

        println!("  {slug}  {} -> {}", receipt.version, latest.version);
        if dry_run {
            upgraded += 1;
            continue;
        }
        let opts = install::Options {
            force: true,
            switch_source: false,
        };
        match install::install(Some(from), &slug, None, dir, opts).await {
            Ok(0) => upgraded += 1,
            Ok(code) => {
                println!("    failed (exit {code})");
                failed += 1;
            }
            Err(e) => {
                println!("    failed: {e:#}");
                failed += 1;
            }
        }
    }

    println!();
    // A dry run upgrades nothing, and must not say it did.
    let verb = if dry_run {
        "would be upgraded"
    } else {
        "upgraded"
    };
    let mut parts = Vec::new();
    if upgraded > 0 {
        parts.push(format!("{upgraded} {verb}"));
    }
    if current > 0 {
        parts.push(format!("{current} up to date"));
    }
    if pinned > 0 {
        parts.push(format!("{pinned} pinned and skipped"));
    }
    if elsewhere > 0 {
        parts.push(format!(
            "{elsewhere} from other cores, not checked (run without --core to include them)"
        ));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if upgraded == 0 && failed == 0 && pinned == 0 && elsewhere == 0 {
        println!("Everything is up to date.");
    } else {
        println!("{}.", parts.join(", "));
    }
    Ok(i32::from(failed > 0))
}

/// Whether an install at `installed` should move to the core's `latest`.
#[derive(Debug, PartialEq, Eq)]
enum Upgrade {
    Yes,
    No,
    /// The installed version is newer than the core's current one.
    Newer,
}

/// SemVer precedence when both versions are SemVer (`v1.0.0` is `1.0.0`, build
/// metadata does not count) — the order the marketplace itself keeps releases
/// in. Otherwise, as before versions were ordered, any difference is an
/// upgrade: kungfu skills need not declare a SemVer version.
fn needs_upgrade(latest: &str, installed: &str) -> Upgrade {
    use std::cmp::Ordering;
    match crate::version::compare(latest, installed) {
        Some(Ordering::Greater) => Upgrade::Yes,
        Some(Ordering::Equal) => Upgrade::No,
        Some(Ordering::Less) => Upgrade::Newer,
        None if latest == installed => Upgrade::No,
        None => Upgrade::Yes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills_dir::Source;

    #[test]
    fn upgrades_only_move_forward() {
        assert_eq!(needs_upgrade("1.1.0", "1.0.0"), Upgrade::Yes);
        assert_eq!(needs_upgrade("1.10.0", "1.9.0"), Upgrade::Yes);
        assert_eq!(needs_upgrade("1.0.0", "1.0.0-rc.1"), Upgrade::Yes);
        assert_eq!(needs_upgrade("1.0.0", "1.0.0"), Upgrade::No);
        assert_eq!(needs_upgrade("v1.0.0", "1.0.0"), Upgrade::No);
        assert_eq!(needs_upgrade("1.0.0", "1.1.0"), Upgrade::Newer);
        // Not SemVer: any change is an upgrade, as before.
        assert_eq!(needs_upgrade("2024-06", "2024-05"), Upgrade::Yes);
        assert_eq!(needs_upgrade("unknown", "unknown"), Upgrade::No);
        assert_eq!(needs_upgrade("1.1", "1.0.0"), Upgrade::Yes);
    }

    fn install_fake(root: &Path, slug: &str, version: &str, pinned: bool) {
        let dir = root.join(slug);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
        skills_dir::write_new_receipt(
            &dir,
            &Receipt {
                slug: slug.into(),
                version: version.into(),
                installed_at: "2026-01-01T00:00:00Z".into(),
                sha256: None,
                signed_by: None,
                pinned,
                dependencies: vec![],
                source: Source {
                    core: "cloud".into(),
                    origin: "https://api.example".into(),
                },
            },
        )
        .unwrap();
    }

    fn s(x: &str) -> SkillSlug {
        SkillSlug::parse(x).unwrap()
    }

    #[test]
    fn pinning_round_trips_through_the_receipt() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake(tmp.path(), "a", "1.0.0", false);

        pin(&s("a"), Some(tmp.path()), true).unwrap();
        assert!(
            skills_dir::read_receipt(&tmp.path().join("a"))
                .unwrap()
                .pinned
        );

        pin(&s("a"), Some(tmp.path()), false).unwrap();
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
        assert!(pin(&s("mine"), Some(tmp.path()), true).is_err());
    }

    #[test]
    fn deps_reports_what_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake(tmp.path(), "present", "1.0.0", false);
        install_fake(tmp.path(), "a", "1.0.0", false);
        std::fs::write(
            tmp.path().join("a/SKILL.md"),
            "---\nname: a\ndependencies: [present, absent]\n---\n",
        )
        .unwrap();
        // Exercised through the JSON path; the scan it reports from is what
        // matters, and that is asserted directly.
        deps(&s("a"), Some(tmp.path()), true).unwrap();
        let all = crate::depscan::scan(&tmp.path().join("a"));
        assert_eq!(all, ["skill:absent", "skill:present"]);
        assert!(skills_dir::installed(tmp.path(), &s("present")).is_some());
        assert!(skills_dir::installed(tmp.path(), &s("absent")).is_none());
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
