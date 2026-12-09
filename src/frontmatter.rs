//! SKILL.md frontmatter: the one model of it every command shares.
//!
//! A SKILL.md is a YAML mapping between two `---` lines, then markdown. The
//! frontmatter is parsed with a real YAML parser into this model — `verify`,
//! `publish`, `test`, `new`, dependency detection and the kungfu install path
//! all read it from here — so block scalars, quoting, escapes and comments mean
//! what YAML says they mean, and only *top-level* keys count.
//!
//! Fields read:
//!
//! - `name` and `description` — what Claude Code matches on;
//! - `version` — top-level, else `metadata.version` (the Agent Skills spec's
//!   place for it, and the only one kungfu reads);
//! - `dependencies` — other skills, as a list of slugs or `{name: …}` mappings.
//!
//! Every other key is kept untouched in the raw mapping.

use serde_norway::{Mapping, Value};

use crate::slug::SkillSlug;

/// A parsed SKILL.md.
#[derive(Debug, Clone)]
pub struct SkillDoc {
    pub name: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    /// Declared skill dependencies, by slug.
    pub dependencies: Vec<SkillSlug>,
    /// The markdown after the frontmatter.
    pub body: String,
}

/// Split a SKILL.md into its frontmatter text and body. `None` when the file
/// does not start with a `---` line closed by another `---` (or `...`) line.
pub fn split(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\r', '\n']);
        if bare == "---" || bare == "..." {
            let yaml = &rest[..offset];
            let body = &rest[offset + line.len()..];
            return Some((yaml, body));
        }
        offset += line.len();
    }
    None
}

/// Parse a SKILL.md. The error is one sentence fit to show as a `verify`
/// problem.
pub fn parse(text: &str) -> Result<SkillDoc, String> {
    let (yaml, body) = split(text).ok_or_else(|| {
        "SKILL.md has no YAML frontmatter — it must start with a `---` line and the \
         metadata must end with another `---` line"
            .to_string()
    })?;
    let value: Value = if yaml.trim().is_empty() {
        Value::Mapping(Mapping::new())
    } else {
        serde_norway::from_str(yaml)
            .map_err(|e| format!("the frontmatter is not valid YAML: {e}"))?
    };
    let map = match value {
        Value::Mapping(m) => m,
        Value::Null => Mapping::new(),
        _ => return Err("the frontmatter must be a YAML mapping of `key: value` lines".into()),
    };

    let name = string_field(&map, "name")?;
    let description = string_field(&map, "description")?;
    let version = match string_field(&map, "version")? {
        Some(v) => Some(v),
        None => match map.get("metadata") {
            Some(Value::Mapping(meta)) => string_field(meta, "version")
                .map_err(|_| "`metadata.version:` must be a string — quote it".to_string())?,
            _ => None,
        },
    };
    let dependencies = dependencies(&map)?;

    Ok(SkillDoc {
        name,
        description,
        version,
        dependencies,
        body: body.trim_start_matches(['\r', '\n']).to_string(),
    })
}

/// A top-level string value. Absent or `null` is `None`; any other non-string
/// (a number, a list) is an error rather than a silently stringified value —
/// `version: 1.10` is the float 1.1 to YAML.
fn string_field(map: &Mapping, key: &str) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!(
            "`{key}:` must be a string — quote it, e.g. {key}: \"…\""
        )),
    }
}

fn dependencies(map: &Mapping) -> Result<Vec<SkillSlug>, String> {
    let shape = || {
        "`dependencies:` must be a list of skill slugs, or of `- name: <slug>` entries".to_string()
    };
    let items = match map.get("dependencies") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Sequence(items)) => items,
        Some(_) => return Err(shape()),
    };
    let mut out = Vec::new();
    for item in items {
        let name = match item {
            Value::String(s) => s.as_str(),
            Value::Mapping(m) => match m.get("name") {
                Some(Value::String(s)) => s.as_str(),
                _ => return Err(shape()),
            },
            _ => return Err(shape()),
        };
        let slug = SkillSlug::parse(name)
            .map_err(|e| format!("`dependencies:` entry is not a skill slug: {e}"))?;
        out.push(slug);
    }
    Ok(out)
}

/// Write a SKILL.md from its parts, serialising the frontmatter properly so a
/// title or description containing `:`, `#`, quotes or newlines stays exactly
/// that value.
pub fn render(name: &str, description: Option<&str>, version: Option<&str>, body: &str) -> String {
    let mut map = Mapping::new();
    map.insert("name".into(), name.into());
    if let Some(d) = description.filter(|d| !d.is_empty()) {
        map.insert("description".into(), d.into());
    }
    if let Some(v) = version.filter(|v| !v.is_empty()) {
        map.insert("version".into(), v.into());
    }
    let yaml = serde_norway::to_string(&map).expect("a string mapping always serialises");
    format!("---\n{yaml}---\n\n{}\n", body.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_is_extracted_or_absent() {
        let (fm, body) = split("---\nname: X\n---\nbody").unwrap();
        assert_eq!(fm, "name: X\n");
        assert_eq!(body, "body");
        assert!(split("no frontmatter here").is_none());
        // An unterminated block is not frontmatter, and must not be treated as
        // if the whole file were metadata.
        assert!(split("---\nname: X\nbody with no close").is_none());
        // `---` inside a value is not the end.
        let doc = parse("---\nname: X\ndescription: a --- b\n---\nbody").unwrap();
        assert_eq!(doc.description.as_deref(), Some("a --- b"));
        assert!(split("---\r\nname: X\r\n---\r\nbody").is_some());
    }

    #[test]
    fn block_scalars_mean_what_yaml_says() {
        let doc = parse(
            "---\nname: X\ndescription: >-\n  Flags risky clauses and missing terms in\n  commercial contracts.\nversion: 1.0.0\n---\n",
        )
        .unwrap();
        assert_eq!(
            doc.description.as_deref(),
            Some("Flags risky clauses and missing terms in commercial contracts.")
        );
        let doc = parse("---\nname: X\ndescription: |\n  line one\n  line two\n---\n").unwrap();
        assert_eq!(doc.description.as_deref(), Some("line one\nline two\n"));
    }

    #[test]
    fn quoting_comments_and_escapes_are_parsed() {
        let doc =
            parse("---\nname: \"Contract: Review\" # the title\ndescription: 'It''s fine'\n---\n")
                .unwrap();
        assert_eq!(doc.name.as_deref(), Some("Contract: Review"));
        assert_eq!(doc.description.as_deref(), Some("It's fine"));
    }

    #[test]
    fn only_top_level_keys_count() {
        // `name:` indented under another key is not the skill's name.
        let doc = parse("---\nmetadata:\n  name: inner\n---\n").unwrap();
        assert_eq!(doc.name, None);
    }

    #[test]
    fn the_version_is_read_from_the_top_level_or_metadata_only() {
        assert_eq!(
            parse("---\nname: x\nversion: 1.2.3\n---\n")
                .unwrap()
                .version
                .as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            parse("---\nname: x\nmetadata:\n  author: me\n  version: \"2.0.0\"\n---\n")
                .unwrap()
                .version
                .as_deref(),
            Some("2.0.0")
        );
        // A dependency's constraint is not the skill's version.
        assert_eq!(
            parse("---\nname: x\ndependencies:\n  - name: y\n    version: \"^1.0\"\n---\n")
                .unwrap()
                .version,
            None
        );
        // An unquoted float is refused rather than read as "1.1".
        assert!(parse("---\nname: x\nversion: 1.10\n---\n").is_err());
    }

    #[test]
    fn invalid_yaml_and_wrong_shapes_are_errors() {
        assert!(parse("---\nname: [unclosed\n---\n").is_err());
        assert!(parse("---\n- a list\n---\n").is_err());
        assert!(parse("---\nname:\n  nested: map\n---\n").is_err());
        assert!(parse("---\nname: x\ndependencies: redline\n---\n").is_err());
        assert!(parse("---\nname: x\ndependencies: [../../etc]\n---\n").is_err());
    }

    #[test]
    fn declared_skill_dependencies_are_read_in_every_shape() {
        let slugs = |t: &str| -> Vec<String> {
            parse(t)
                .unwrap()
                .dependencies
                .into_iter()
                .map(|s| s.to_string())
                .collect()
        };
        assert_eq!(
            slugs("---\nname: x\ndependencies: [contract-review, redline]\n---\n"),
            ["contract-review", "redline"]
        );
        assert_eq!(
            slugs("---\nname: x\ndependencies:\n  - contract-review\n  - redline\nversion: \"1\"\n---\n"),
            ["contract-review", "redline"]
        );
        assert_eq!(
            slugs("---\nname: x\ndependencies:\n  - name: contract-review\n    version: \"^1.0\"\n  - name: redline\n    optional: true\n---\n"),
            ["contract-review", "redline"]
        );
        assert!(slugs("---\nname: x\n---\n").is_empty());
    }

    #[test]
    fn render_round_trips_hostile_values() {
        let title = "Evil: \"quoted\" # not a comment\nversion: 9.9.9";
        let text = render(title, Some("d: e"), Some("1.0.0"), "body");
        let doc = parse(&text).unwrap();
        assert_eq!(doc.name.as_deref(), Some(title));
        assert_eq!(doc.description.as_deref(), Some("d: e"));
        assert_eq!(doc.version.as_deref(), Some("1.0.0"));
        assert_eq!(doc.body.trim(), "body");
    }
}
