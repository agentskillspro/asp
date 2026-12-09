//! Commands that need no backend at all: `new`, `scan`, `package`, `doctor`.
//!
//! These work offline and on a laptop with no account. That is deliberate — the
//! first thing someone does with a skill is write one and check it, and needing
//! to sign in to do that is a reason not to start.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::api::Client;
use crate::scan::{self, SecurityStatus};
use crate::skills_dir;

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
    let slug = slugify(name);
    if slug.is_empty() {
        bail!("`{name}` has no characters usable in a skill name");
    }
    let dir = output.unwrap_or(Path::new(".")).join(&slug);

    if dir.exists() {
        bail!("{} already exists", dir.display());
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

    let title = name.trim();
    std::fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\n\
             name: {title}\n\
             description: >-\n  \
             REPLACE ME. Describe exactly when this skill applies, in one or two\n  \
             sentences, using the words someone would actually use when they need\n  \
             it. This is what the model matches on — a vague description means the\n  \
             skill never fires.\n\
             version: 0.1.0\n\
             ---\n\
             \n\
             # {title}\n\
             \n\
             Describe what to do when this skill applies.\n\
             \n\
             ## Steps\n\
             \n\
             1. …\n\
             \n\
             ## Output\n\
             \n\
             Describe the shape of a good answer.\n"
        ),
    )
    .context("write SKILL.md")?;

    println!("Created {}", dir.display());
    println!();
    println!("Next:");
    println!("  1. Replace the `description:` — it decides whether the skill ever fires.");
    println!("  2. claudeskillspro verify {}", dir.display());
    println!("  3. claudeskillspro scan {}", dir.display());
    Ok(())
}

/// Resolve a skill argument that may be a path OR the slug of an installed skill.
///
/// `install`, `show`, `deps`, `pin` and `uninstall` all take a slug, while `scan`,
/// `test` and `package` take a directory — so the obvious next command after
/// installing something, `scan <slug>`, failed with "does not exist" and no hint
/// that the skill was sitting in ~/.claude/skills all along. A path always wins,
/// so a directory that happens to share a name with an installed skill still
/// behaves as a path.
fn resolve_skill_arg(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        return Ok(path.to_path_buf());
    }
    // Only a bare name can be a slug; anything with a separator was meant as a path.
    let bare = path.components().count() == 1;
    if bare {
        if let Ok(root) = skills_dir::resolve(None) {
            let installed = root.join(path);
            if installed.join("SKILL.md").is_file() {
                return Ok(installed);
            }
        }
    }
    bail!(
        "{} does not exist, and no skill by that name is installed",
        path.display()
    )
}

/// Security-scan a skill directory, or an installed skill by name.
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
        _ => 0,
    })
}

/// Build the `.tar.zst` a skill is distributed as.
///
/// Shared by `package` (writes it to disk) and `publish` (uploads it), so what
/// an author inspects locally is byte-for-byte what the marketplace serves.
///
/// Contents sit at the archive root, not under a directory named after the
/// skill: `install` unpacks into a directory it has already chosen, and a nested
/// one would give `~/.claude/skills/<slug>/<slug>/SKILL.md`, which Claude Code
/// would not load.
pub fn build_bundle(path: &Path) -> Result<Vec<u8>> {
    let mut tar = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar);
        builder
            .append_dir_all(".", path)
            .context("add skill files to the archive")?;
        builder.finish().context("finish the archive")?;
    }
    zstd::stream::encode_all(&tar[..], 19).context("compress")
}

/// Package a skill into the `.tar.zst` the marketplace serves.
pub fn package(path: &Path, output: Option<&Path>) -> Result<()> {
    let skill_md = path.join("SKILL.md");
    if !skill_md.is_file() {
        bail!(
            "no SKILL.md in {} — is that a skill directory?",
            path.display()
        );
    }

    let name = path
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| "skill".to_string());
    let out = output
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(format!("{name}.tar.zst")));

    let compressed = build_bundle(path)?;
    std::fs::write(&out, &compressed).with_context(|| format!("write {}", out.display()))?;

    println!("Wrote {} ({} bytes)", out.display(), compressed.len());
    Ok(())
}

/// Where things are and whether they answer.
///
/// The command to run before asking anyone for help: it distinguishes "the
/// server is down", "I am pointed at the wrong core" and "my skills are
/// installing somewhere Claude Code does not read", which otherwise all present
/// as "it doesn't work".
pub async fn doctor(core: Option<&str>, json: bool) -> Result<()> {
    let skills = skills_dir::resolve(None).ok();
    let installed = skills
        .as_ref()
        .filter(|d| d.is_dir())
        .map(|d| {
            std::fs::read_dir(d)
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .filter(|e| e.path().is_dir())
                        .count()
                })
                .unwrap_or(0)
        })
        .unwrap_or(0);

    let mut core_name = String::from("(none)");
    let mut core_url = String::new();
    let mut reachable = false;
    let mut caps: Vec<String> = Vec::new();
    let mut signed_in = false;

    if let Ok(mut client) = Client::resolve(core) {
        core_name = client.core_name().to_string();
        core_url = client.core_url().to_string();
        signed_in = client.is_authenticated();
        // Probing doubles as the reachability check.
        reachable = client.probe().await.is_ok();
        caps = client.capability_names();
    }

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "skills_dir": skills,
                "installed": installed,
                "core": { "name": core_name, "url": core_url,
                          "reachable": reachable, "signed_in": signed_in,
                          "capabilities": caps },
                "version": env!("CARGO_PKG_VERSION"),
            }))?
        );
        return Ok(());
    }

    println!("claudeskillspro {}", env!("CARGO_PKG_VERSION"));
    println!();
    match &skills {
        Some(d) => println!("skills dir   {}  ({installed} installed)", d.display()),
        None => println!("skills dir   could not be resolved — set CLAUDE_SKILLS_DIR"),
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
    Ok(())
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = true;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Show what the model will see, and optionally run the skill.
///
/// kungfu's `test` runs WASM snapshot fixtures. This is not that, and does not
/// pretend to be: Agent Skills are prose, and what decides whether one works is
/// whether the model picks it up and what it reads when it does. So `test`
/// renders exactly that — the `name` and `description` the model matches on,
/// then the instructions — and flags the structural problems that stop a skill
/// firing at all.
///
/// With `--input` and a core that executes, it also runs the thing.
pub async fn test(core: Option<&str>, path: &Path, input: Option<&str>, json: bool) -> Result<i32> {
    let path = &resolve_skill_arg(path)?;
    let skill_md = path.join("SKILL.md");
    if !skill_md.is_file() {
        bail!(
            "no SKILL.md in {} — is that a skill directory?",
            path.display()
        );
    }
    let body = std::fs::read_to_string(&skill_md)
        .with_context(|| format!("read {}", skill_md.display()))?;

    let (frontmatter, instructions) = split_skill(&body);
    let name = fm_field(&frontmatter, "name").unwrap_or_default();
    let description = fm_field(&frontmatter, "description").unwrap_or_default();

    let structural = crate::publish::problems(path).unwrap_or_default();
    let structural_ok = structural.is_empty();
    let scan_result = crate::scan::scan_skill(path)?;
    let critical = matches!(scan_result.overall_status, SecurityStatus::Critical);
    let deps = crate::depscan::scan(path);

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "path": path,
                "name": name,
                "description": description,
                "instruction_bytes": instructions.len(),
                "structurally_ok": structural_ok,
                "problems": structural,
                "scan": scan_result.overall_status,
                "dependencies": deps,
            }))?
        );
    } else {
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
        println!(
            "Then it reads {} bytes of instructions.",
            instructions.len()
        );
        println!();
        if structural_ok {
            println!("  structural   ok");
        } else {
            println!("  structural   {} problem(s)", structural.len());
            for p in &structural {
                println!("               - {p}");
            }
        }
        println!(
            "  security     {}",
            if critical {
                "CRITICAL — run `scan`"
            } else {
                "ok"
            }
        );
        if !deps.is_empty() {
            println!("  needs        {}", deps.join(", "));
        }
    }

    if let Some(raw) = input {
        println!();
        println!("Running it…");
        return crate::exec::run(core, &name, Some(raw), None, json).await;
    }

    // A skill that cannot fire is a failure; a scan finding is reported by
    // `scan`'s own exit code, not conflated into this one.
    Ok(i32::from(!structural_ok))
}

/// Split a SKILL.md into its frontmatter and the instructions beneath.
pub(crate) fn split_skill(body: &str) -> (String, String) {
    match body.strip_prefix("---").and_then(|rest| {
        rest.find("\n---").map(|end| {
            (
                rest[..end].to_string(),
                rest[end + 4..].trim_start().to_string(),
            )
        })
    }) {
        Some(pair) => pair,
        None => (String::new(), body.to_string()),
    }
}

/// Read a frontmatter value, folded block scalars included.
///
/// One implementation, in `publish`. There were three copies of this parser, and
/// the differences between them were not deliberate: two handled `description: >-`
/// and the third did not, which is how the literal string ">-" reached the
/// marketplace as a skill's description.
fn fm_field(fm: &str, key: &str) -> Option<String> {
    crate::publish::block_value(fm, key)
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
        assert!(crate::publish::verify(&dir, true).unwrap());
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

        let out = tmp.path().join("mine.tar.zst");
        package(&src, Some(&out)).unwrap();

        // Contents must sit at the archive root, or install would produce
        // <slug>/<slug>/SKILL.md and Claude Code would not load it.
        let bytes = std::fs::read(&out).unwrap();
        let tar = zstd::stream::decode_all(&bytes[..]).unwrap();
        let mut archive = tar::Archive::new(std::io::Cursor::new(tar));
        let names: Vec<String> = archive
            .entries()
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(
            names.iter().any(|n| n == "./SKILL.md" || n == "SKILL.md"),
            "SKILL.md should be at the archive root, got: {names:?}"
        );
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
        let dir = std::env::temp_dir().join(format!("csp-arg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let got = resolve_skill_arg(&dir).unwrap();
        assert_eq!(got, dir);
        std::fs::remove_dir_all(&dir).ok();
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
