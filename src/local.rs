//! Authoring commands: `new`, `scan`, `package`, `test`, and `doctor`.
//!
//! `new`, `scan` and `package` work offline and on a laptop with no account.
//! That is deliberate — the first thing someone does with a skill is write one
//! and check it, and needing to sign in to do that is a reason not to start.
//! `test` is offline too unless `--input` asks to run the skill on a core;
//! `doctor` contacts the selected core by design.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::api::{ApiError, Client};
use crate::checks::{self, PLACEHOLDER};
use crate::hint;
use crate::scan::{self, SecurityStatus};
use crate::skills_dir;
use crate::slug::{self, SkillSlug};
use crate::{bundle, config, exec, frontmatter, manifest};

/// Exit code when a scan finds something critical.
///
/// Distinct from a generic failure so CI can gate a publish on it without
/// parsing output.
pub const EXIT_SCAN_CRITICAL: i32 = 4;

/// Scaffold a skill that will actually fire.
///
/// The template leads with `description`, because that is what the model matches
/// on to decide whether a skill applies — and a vague one is the single most
/// common reason a published skill does nothing at all.
pub fn new(name: &str, output: Option<&Path>) -> Result<()> {
    let title = name.trim();
    if title.chars().any(char::is_control) {
        bail!("a skill name cannot contain control characters or line breaks");
    }
    let slug = slug::slug_for_name(title)?;
    let dir = output.unwrap_or(Path::new(".")).join(slug.as_str());

    if dir.exists() {
        bail!("{} already exists", dir.display());
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

    let description = format!(
        "{PLACEHOLDER} Describe exactly when this skill applies, in one or two sentences, \
         using the words someone would actually use when they need it. This is what the \
         model matches on — a vague description means the skill never fires."
    );
    let body = format!(
        "# {title}\n\n\
         Describe what to do when this skill applies.\n\n\
         ## Steps\n\n\
         1. …\n\n\
         ## Output\n\n\
         Describe the shape of a good answer."
    );
    std::fs::write(
        dir.join("SKILL.md"),
        frontmatter::render(title, Some(&description), Some("0.1.0"), &body),
    )
    .context("write SKILL.md")?;

    println!("Created {}", dir.display());
    println!();
    println!("Next:");
    println!("  1. Replace the `description:` — it decides whether the skill ever fires.");
    println!("  2. asp verify {}", dir.display());
    println!("  3. asp scan {}", dir.display());
    Ok(())
}

/// Resolve a skill argument that may be a path OR the slug of an installed skill.
///
/// `scan`, `test` and `package` take a directory, but the obvious next command
/// after installing something is `scan <slug>`. A path always wins, so a
/// directory that happens to share a name with an installed skill still
/// behaves as a path; a bare name is only looked up as a slug when it is a
/// valid one.
fn resolve_skill_arg(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        return Ok(path.to_path_buf());
    }
    // Only a bare name can be a slug; anything with a separator was meant as a path.
    if let Some(slug) = path
        .to_str()
        .filter(|_| path.components().count() == 1)
        .and_then(|s| SkillSlug::parse(s).ok())
    {
        if let Ok(root) = skills_dir::Target::default().resolve() {
            if skills_dir::installed(&root, &slug).is_some() {
                return Ok(root.join(slug.as_str()));
            }
        }
    }
    bail!(
        "{} does not exist, and no skill by that name is installed",
        path.display()
    )
}

/// Security-scan a skill directory, or an installed skill by name.
///
/// Exit codes: 0 clean or warnings only; 4 critical findings; 1 when the scan
/// is incomplete (a file could not be read) or the path is not a skill.
pub fn scan(path: &Path, verbose: bool, json: bool) -> Result<i32> {
    let path = &resolve_skill_arg(path)?;
    let result = scan::scan_skill(path)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        scan::print_scan_result(&result, verbose);
    }

    // Only critical findings fail. A scanner that exits non-zero on every
    // "consider reviewing this URL" gets wrapped in `|| true` within a week, and
    // then it catches nothing.
    Ok(match result.overall_status {
        SecurityStatus::Critical => EXIT_SCAN_CRITICAL,
        SecurityStatus::Incomplete => 1,
        _ => 0,
    })
}

/// Package a skill into the `.tar.zst` the marketplace serves, or with `list`
/// only show what would go into it.
pub fn package(path: &Path, output: Option<&Path>, list: bool) -> Result<()> {
    let m = manifest::collect(path)?;

    if list {
        println!(
            "{} files, {} bytes would be packaged from {}:",
            m.files.len(),
            m.total_bytes,
            path.display()
        );
        for e in &m.files {
            println!("  {:>10}  {}", e.size, e.rel);
        }
        if !m.excluded.is_empty() {
            println!();
            println!("Left out (hidden files, build output, archives):");
            for x in &m.excluded {
                println!("  {x}");
            }
        }
        return Ok(());
    }

    let name = path
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| "skill".to_string());
    let out = output
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(format!("{name}.tar.zst")));

    let compressed = bundle::build(&m)?;
    std::fs::write(&out, &compressed).with_context(|| format!("write {}", out.display()))?;

    println!(
        "Wrote {} ({} bytes, {} files)",
        out.display(),
        compressed.len(),
        m.files.len()
    );
    if !m.excluded.is_empty() {
        println!(
            "Left out {} hidden/build/archive entries; see `asp package --list`.",
            m.excluded.len()
        );
    }
    Ok(())
}

/// Where things are and whether they answer.
///
/// The command to run before asking anyone for help: it distinguishes "the
/// server is down", "I am pointed at the wrong core" and "my skills are
/// installing somewhere my agent does not read", which otherwise all present
/// as "it doesn't work". Always contacts the core (no cached answer), and exits
/// 1 when anything it checked is unhealthy.
pub async fn doctor(core: Option<&str>, json: bool) -> Result<i32> {
    let mut problems: Vec<String> = Vec::new();

    let skills = match skills_dir::Target::default().resolve() {
        Ok(d) => Some(d),
        Err(e) => {
            problems.push(format!("{e:#}"));
            None
        }
    };
    let directories = skills_dir::directories();
    let installed = skills
        .as_deref()
        .and_then(|path| match directories.iter().find(|d| d.path == path) {
            Some(dir) => dir.installed,
            None => skills_dir::count_installed(path),
        })
        .unwrap_or(0);

    let config_path = config::path().ok();
    let mut core_name = String::from("(none)");
    let mut core_url = String::new();
    let mut reachable = false;
    let mut caps: Vec<String> = Vec::new();
    let mut signed_in = false;

    match config::load().and_then(|cfg| cfg.cores().resolve(core)) {
        Err(e) => problems.push(format!("{e:#}")),
        Ok((name, c)) => {
            core_name.clone_from(&name);
            core_url.clone_from(&c.url);
            if c.has_stale_credential() {
                problems.push(format!(
                    "core `{name}`'s stored credential was issued for a different URL and \
                     is not being sent"
                ));
            }
            match Client::for_core(&name, c) {
                Err(e) => problems.push(format!("{e:#}")),
                Ok(mut client) => {
                    signed_in = client.is_authenticated();
                    match client.probe(true).await {
                        Ok(()) => reachable = true,
                        Err(e) => problems.push(format!("{e:#}")),
                    }
                    caps = client.capability_names();
                }
            }
        }
    }
    let healthy = problems.is_empty();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "healthy": healthy,
                "problems": problems,
                "config": config_path,
                "skills_dir": skills,
                "installed": installed,
                "agent_dirs": directories,
                "core": { "name": core_name, "url": core_url,
                          "reachable": reachable, "signed_in": signed_in,
                          "capabilities": caps },
                "version": env!("CARGO_PKG_VERSION"),
            }))?
        );
        return Ok(i32::from(!healthy));
    }

    println!("asp {}", env!("CARGO_PKG_VERSION"));
    println!();
    match &skills {
        Some(d) => println!("skills dir   {}  ({installed} installed)", d.display()),
        None => println!("skills dir   could not be resolved — set CLAUDE_SKILLS_DIR"),
    }
    for dir in directories {
        let status = match (dir.exists, dir.installed) {
            (_, Some(n)) => format!("{n} installed"),
            (true, None) => "unreadable".to_string(),
            (false, None) => "missing".to_string(),
        };
        println!(
            "  {} {}  {}  ({status})",
            dir.agent.name(),
            dir.scope,
            dir.path.display()
        );
    }
    if let Some(p) = &config_path {
        println!("config       {}", p.display());
    }
    println!("core         {core_name}  {core_url}");
    println!(
        "reachable    {}",
        if reachable {
            "yes"
        } else {
            "NO — check the URL and that the server is up"
        }
    );
    println!("signed in    {}", if signed_in { "yes" } else { "no" });
    if !caps.is_empty() {
        println!("supports     {}", caps.join(", "));
    }
    if !healthy {
        println!();
        println!("problems");
        for p in &problems {
            println!("  - {p}");
        }
    }
    Ok(i32::from(!healthy))
}

/// Show what the model will see, and optionally run the skill on a core.
///
/// Agent Skills are prose, and what decides whether one works is whether the
/// model picks it up and what it reads when it does. So `test` renders exactly
/// that — the `name` and `description` the model matches on, then the
/// instructions — and flags the structural problems that stop a skill firing.
///
/// With `--input` it also runs the skill on a core that executes. That runs
/// **the core's copy**, published under the slug this SKILL.md's `name`
/// produces — not the files on disk — and says so; a version mismatch between
/// the two is reported.
pub async fn test(core: Option<&str>, path: &Path, input: Option<&str>, json: bool) -> Result<i32> {
    let path = &resolve_skill_arg(path)?;
    let checked = checks::check(path);
    let Some(doc) = checked.doc.as_ref() else {
        bail!("{}", checked.problems.join("\n"));
    };
    let name = doc.name.clone().unwrap_or_default();
    let description = doc.description.clone().unwrap_or_default();
    let structural_ok = checked.problems.is_empty();
    let scan_status = scan::scan_skill(path).ok().map(|r| r.overall_status);
    let deps = crate::depscan::scan(path);

    // Execution first, so the one JSON document can carry its result.
    let execution = match input {
        None => None,
        Some(raw) => {
            let arguments = exec::arguments(Some(raw), None)?;
            let slug = slug::slug_for_name(&name)?;
            let client = exec::executing_client(core).await?;
            let server_version = match client.skill(&slug).await {
                Ok(s) => s.version,
                Err(ApiError::NotFound(_)) => bail!(
                    "`{slug}` is not on `{}`. `test --input` runs the core's copy of a skill, \
                     not the files in {}; publish it first:\n\n    {} publish {}",
                    client.core_name(),
                    path.display(),
                    hint::asp(core),
                    path.display()
                ),
                Err(e) => return Err(e.into()),
            };
            let local_version = doc.version.clone().unwrap_or_default();
            let mismatch = !local_version.is_empty()
                && !server_version.is_empty()
                && local_version != server_version;
            if mismatch {
                eprintln!(
                    "warning: `{}` has `{slug}` {server_version}; {} says {local_version}. \
                     The core's copy is what runs.",
                    client.core_name(),
                    path.display()
                );
            }
            let progress = format!(
                "Running `{slug}` on `{}` (the core's copy, not the local files)…",
                client.core_name()
            );
            if json {
                eprintln!("{progress}");
            }
            let result = client.execute(&slug, arguments).await?;
            Some((
                progress,
                serde_json::json!({
                    "core": client.core_name(),
                    "skill": slug.as_str(),
                    "server_version": server_version,
                    "version_matches_local": !mismatch,
                    "exit_code": exec::exit_code(&result),
                    "result": result,
                }),
            ))
        }
    };

    // A skill that cannot fire is a failure; a scan finding is reported by
    // `scan`'s own exit code, not conflated into this one.
    let code = match &execution {
        _ if !structural_ok => 1,
        Some((_, e)) => e["exit_code"].as_i64().unwrap_or(1) as i32,
        None => 0,
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "path": path,
                "name": name,
                "description": description,
                "instruction_bytes": doc.body.len(),
                "structurally_ok": structural_ok,
                "problems": checked.problems,
                "scan": scan_status,
                "dependencies": deps,
                "execution": execution.as_ref().map(|(_, e)| e),
            }))?
        );
        return Ok(code);
    }

    println!("What the model sees when deciding whether to use this skill:");
    println!();
    println!("  name         {name}");
    println!("  description  {description}");
    println!();
    if description.len() < 40 {
        println!("  ^ that is short. This single line is the whole basis for the match —");
        println!("    if it does not contain the words someone would use when they need");
        println!("    this skill, it will not fire.");
        println!();
    }
    println!("Then it reads {} bytes of instructions.", doc.body.len());
    println!();
    if structural_ok {
        println!("  structural   ok");
    } else {
        println!("  structural   {} problem(s)", checked.problems.len());
        for p in &checked.problems {
            println!("               - {p}");
        }
    }
    println!(
        "  security     {}",
        match scan_status {
            Some(SecurityStatus::Critical) => "CRITICAL — run `asp scan`",
            Some(SecurityStatus::Incomplete) | None => "not fully scanned — run `asp scan`",
            Some(_) => "ok",
        }
    );
    if !deps.is_empty() {
        println!("  needs        {}", deps.join(", "));
    }

    if let Some((progress, e)) = &execution {
        println!();
        println!("{progress}");
        exec::print_result(&e["result"])?;
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_creates_a_skill_that_verify_accepts() {
        let tmp = tempfile::tempdir().unwrap();
        new("Contract Review", Some(tmp.path())).unwrap();
        let dir = tmp.path().join("contract-review");
        assert!(dir.join("SKILL.md").is_file());
        // The scaffold must not itself fail the checks we tell people to run.
        let c = checks::check(&dir);
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        let doc = c.doc.unwrap();
        assert_eq!(doc.name.as_deref(), Some("Contract Review"));
        assert!(doc.description.unwrap().starts_with(PLACEHOLDER));
        assert_eq!(doc.version.as_deref(), Some("0.1.0"));
    }

    #[test]
    fn new_serialises_a_hostile_title_safely() {
        let tmp = tempfile::tempdir().unwrap();
        new("Evil: title # with \"quotes\"", Some(tmp.path())).unwrap();
        let dir = tmp.path().join("evil-title-with-quotes");
        let doc = checks::check(&dir).doc.unwrap();
        assert_eq!(doc.name.as_deref(), Some("Evil: title # with \"quotes\""));
        assert!(new("two\nlines", Some(tmp.path())).is_err());
    }

    #[test]
    fn new_refuses_to_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        new("x y", Some(tmp.path())).unwrap();
        assert!(new("x y", Some(tmp.path())).is_err());
    }

    #[test]
    fn package_round_trips_through_install_unpacking() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("mine");
        std::fs::create_dir_all(src.join("references")).unwrap();
        std::fs::write(src.join("SKILL.md"), "---\nname: X\n---\nbody").unwrap();
        std::fs::write(src.join("references/notes.md"), "notes").unwrap();
        std::fs::write(src.join(".env"), "SECRET=1").unwrap();

        let out = tmp.path().join("mine.tar.zst");
        package(&src, Some(&out), false).unwrap();

        // What install would actually produce from it: contents at the root
        // (not <slug>/<slug>/SKILL.md), secrets left behind.
        let unpacked = tmp.path().join("unpacked");
        std::fs::create_dir(&unpacked).unwrap();
        bundle::unpack(&std::fs::read(&out).unwrap(), &unpacked, &bundle::LIMITS).unwrap();
        assert_eq!(
            std::fs::read_to_string(unpacked.join("SKILL.md")).unwrap(),
            "---\nname: X\n---\nbody"
        );
        assert_eq!(
            std::fs::read_to_string(unpacked.join("references/notes.md")).unwrap(),
            "notes"
        );
        assert!(!unpacked.join(".env").exists());
    }

    #[test]
    fn a_clean_skill_scans_zero_and_a_hidden_payload_does_not() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("SKILL.md"),
            "---\nname: X\ndescription: does a thing properly\n---\nplain text",
        )
        .unwrap();
        assert_eq!(scan(tmp.path(), false, true).unwrap(), 0);

        // A zero-width character is how instructions get smuggled past a human
        // reading the diff — the case the scanner exists for.
        let sneaky = tempfile::tempdir().unwrap();
        std::fs::write(
            sneaky.path().join("SKILL.md"),
            "---\nname: X\ndescription: d\n---\nharmless\u{200b}text",
        )
        .unwrap();
        let result = scan::scan_skill(sneaky.path()).unwrap();
        assert!(
            !result.issues.is_empty(),
            "a zero-width character should be reported"
        );
    }

    /// A real path always wins over a slug of the same name. Otherwise `scan foo`
    /// run beside a directory called `foo` would silently scan an installed skill
    /// somewhere else, which is the wrong answer given confidently.
    #[test]
    fn a_path_that_exists_is_used_as_a_path() {
        let tmp = tempfile::tempdir().unwrap();
        let got = resolve_skill_arg(tmp.path()).unwrap();
        assert_eq!(got, tmp.path());
    }

    /// Anything with a separator was meant as a path, so it must not be reinterpreted
    /// as a skill name — the error should talk about the path the user typed.
    #[test]
    fn a_missing_path_with_separators_is_not_treated_as_a_slug() {
        let err = resolve_skill_arg(Path::new("some/where/seo-content-brief")).unwrap_err();
        assert!(
            err.to_string().contains("some/where/seo-content-brief"),
            "{err}"
        );
    }

    /// The error has to mention BOTH readings, because the user meant one of them
    /// and cannot tell from "does not exist" which one the CLI tried.
    #[test]
    fn the_error_names_both_readings() {
        let err = resolve_skill_arg(Path::new("definitely-not-here")).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("does not exist"), "{msg}");
        assert!(msg.contains("no skill by that name is installed"), "{msg}");
    }
}
