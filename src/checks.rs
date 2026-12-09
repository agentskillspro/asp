//! The structural rules a skill directory must meet to be publishable.
//!
//! Shared by `verify` (which prints them), `test` (which reports them) and
//! `publish` (which refuses on them). Local and structural only: `pruf` is the
//! real linter — "does this skill actually fire?" — and this deliberately does
//! not pretend to replace it.

use std::path::Path;

use crate::frontmatter::{self, SkillDoc};
use crate::manifest;

/// What `new` writes into `description:`. Publishing it is refused.
pub const PLACEHOLDER: &str = "REPLACE ME.";

/// Shortest description that has a chance of matching anything.
const MIN_DESCRIPTION: usize = 20;

/// A skill directory, checked.
pub struct Checked {
    /// The parsed SKILL.md, when it could be parsed.
    pub doc: Option<SkillDoc>,
    pub problems: Vec<String>,
}

pub fn check(path: &Path) -> Checked {
    let mut problems = Vec::new();
    let skill_md = path.join("SKILL.md");
    let is_file = std::fs::symlink_metadata(&skill_md).is_ok_and(|m| m.file_type().is_file());
    if !is_file {
        problems.push(format!("no SKILL.md in {}", path.display()));
        return Checked {
            doc: None,
            problems,
        };
    }

    let doc = match std::fs::read_to_string(&skill_md) {
        Err(e) => {
            problems.push(format!("cannot read SKILL.md: {e}"));
            None
        }
        Ok(text) => match frontmatter::parse(&text) {
            Err(p) => {
                problems.push(p);
                None
            }
            Ok(doc) => Some(doc),
        },
    };

    if let Some(doc) = &doc {
        // These two are what Claude Code matches on to decide whether a skill
        // applies. A skill missing either will never fire.
        match doc.name.as_deref().map(str::trim) {
            None | Some("") => problems.push("frontmatter is missing `name:`".into()),
            Some(n) if crate::slug::slugify(n).is_empty() => problems.push(format!(
                "`name: {n}` has no letters or digits to make a slug from"
            )),
            Some(_) => {}
        }
        match doc.description.as_deref().map(str::trim) {
            None | Some("") => problems.push("frontmatter is missing `description:`".into()),
            Some(d) if d.chars().count() < MIN_DESCRIPTION => problems.push(
                "`description:` is very short. It is what the model matches on to decide \
                 whether the skill applies, so vague descriptions do not fire."
                    .into(),
            ),
            Some(_) => {}
        }
        if let Some(v) = &doc.version {
            if v.is_empty()
                || v.len() > 64
                || v.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                problems.push(format!(
                    "`version: {v:?}` must be a short version string with no spaces, e.g. 1.2.0"
                ));
            }
        }
    }

    // Anything packaging would refuse (a symlink, too many files) is a problem
    // now rather than at publish time.
    if let Err(e) = manifest::collect(path) {
        problems.push(format!("{e:#}"));
    }

    Checked { doc, problems }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(text: &str) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("SKILL.md"), text).unwrap();
        tmp
    }

    #[test]
    fn a_directory_with_no_skill_md_is_a_problem() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!check(tmp.path()).problems.is_empty());
    }

    #[test]
    fn missing_or_empty_fields_are_problems() {
        assert!(!check(write("---\nname: X\n---\nbody").path())
            .problems
            .is_empty());
        // An empty `name:` used to pass, because only the key was looked for.
        let p = check(
            write("---\nname:\ndescription: Flags risky clauses and missing terms\n---\n").path(),
        )
        .problems;
        assert!(p.iter().any(|p| p.contains("name")), "{p:?}");
        // A key indented under something else is not the top-level key.
        let p = check(
            write("---\nmetadata:\n  name: X\ndescription: Flags risky clauses and missing terms\n---\n")
                .path(),
        )
        .problems;
        assert!(p.iter().any(|p| p.contains("name")), "{p:?}");
    }

    #[test]
    fn a_well_formed_skill_has_no_problems() {
        let tmp = write(
            "---\nname: Contract Review\ndescription: Flags risky clauses and missing terms in contracts\nversion: 1.0.0\n---\nbody",
        );
        let c = check(tmp.path());
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert_eq!(c.doc.unwrap().name.as_deref(), Some("Contract Review"));
    }

    #[test]
    fn a_bad_version_is_a_problem() {
        let tmp = write(
            "---\nname: x\ndescription: Flags risky clauses and missing terms\nversion: \"1 0\"\n---\n",
        );
        assert!(check(tmp.path())
            .problems
            .iter()
            .any(|p| p.contains("version")));
    }
}
