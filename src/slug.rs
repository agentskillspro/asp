//! Skill slugs: the one name a skill has on disk, in URLs and in receipts.
//!
//! A slug is joined onto the skills directory and interpolated into API paths,
//! so an unchecked one is a path: `../../.ssh` would install, pin or delete
//! somewhere that is not a skill at all. Every command that takes a slug parses
//! it into a [`SkillSlug`] before touching the filesystem or the network, and
//! every slug a server hands back is parsed the same way before it is used.
//!
//! The grammar is deliberately narrow — `[a-z0-9][a-z0-9._-]{0,127}`, never
//! containing `..` — so a valid slug is always exactly one safe filename
//! component on every platform.

use std::fmt;
use std::str::FromStr;

/// Longest slug accepted.
pub const MAX_LEN: usize = 128;

/// A validated skill slug. See the module docs for the grammar.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SkillSlug(String);

/// Why a string is not a slug.
#[derive(Debug, Clone, thiserror::Error)]
#[error(
    "{0:?} is not a valid skill slug: use 1-128 lowercase letters, digits, `.`, `_` \
     or `-`, starting with a letter or digit (and no `..`)"
)]
pub struct SlugError(String);

impl SkillSlug {
    pub fn parse(raw: &str) -> Result<Self, SlugError> {
        let err = || SlugError(raw.to_string());
        let mut chars = raw.chars();
        let first = chars.next().ok_or_else(err)?;
        if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
            return Err(err());
        }
        if raw.len() > MAX_LEN
            || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
            || raw.contains("..")
        {
            return Err(err());
        }
        Ok(Self(raw.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for SkillSlug {
    type Err = SlugError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for SkillSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for SkillSlug {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<std::path::Path> for SkillSlug {
    fn as_ref(&self) -> &std::path::Path {
        std::path::Path::new(&self.0)
    }
}

/// What `install` takes: a slug, optionally pinned to a release with
/// `<slug>@<version>`.
///
/// The spec is split at the `@` *before* the slug is parsed, so the slug
/// grammar stays exactly as strict as everywhere else (`@` is never part of a
/// slug), and the version must be SemVer (see [`crate::version`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSpec {
    pub slug: SkillSlug,
    /// The release asked for, without a leading `v`; `None` means current.
    pub version: Option<String>,
}

/// Why a string is not a `<slug>[@<version>]`.
#[derive(Debug, Clone, thiserror::Error)]
pub enum SpecError {
    #[error(transparent)]
    Slug(#[from] SlugError),
    #[error("{0}")]
    Version(String),
}

impl SkillSpec {
    pub fn parse(raw: &str) -> Result<Self, SpecError> {
        let Some((slug, version)) = raw.split_once('@') else {
            return Ok(Self {
                slug: SkillSlug::parse(raw)?,
                version: None,
            });
        };
        let slug = SkillSlug::parse(slug)?;
        if version.is_empty() {
            return Err(SpecError::Version(format!(
                "`{raw}` names no version after the `@`; use `{slug}@1.2.0`, or just `{slug}` \
                 for the current one"
            )));
        }
        let v = crate::version::parse(version).map_err(SpecError::Version)?;
        Ok(Self {
            slug,
            version: Some(v.to_string()),
        })
    }
}

impl FromStr for SkillSpec {
    type Err = SpecError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for SkillSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.version {
            Some(v) => write!(f, "{}@{v}", self.slug),
            None => write!(f, "{}", self.slug),
        }
    }
}

/// Turn a human name (`Contract Review`) into the slug it publishes as
/// (`contract-review`).
///
/// The one implementation: `new` names the directory with it and `publish`
/// names the listing with it, and the two must agree.
pub fn slugify(name: &str) -> String {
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
    out.truncate(MAX_LEN);
    out.trim_matches('-').to_string()
}

/// [`slugify`], then validated. Fails only when the name has no usable
/// characters at all.
pub fn slug_for_name(name: &str) -> anyhow::Result<SkillSlug> {
    let s = slugify(name);
    if s.is_empty() {
        anyhow::bail!("`{name}` has no characters usable in a skill slug (a-z, 0-9)");
    }
    Ok(SkillSlug::parse(&s)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_slugs_parse() {
        for ok in ["a", "contract-review", "v1.2_x", "0day", "a.b-c_d"] {
            assert!(SkillSlug::parse(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn anything_that_could_be_a_path_is_refused() {
        for bad in [
            "", ".", "..", "../x", "a/../b", "a/b", "/etc", "a\\b", "C:x", ".hidden", "-dash",
            "_under", "Upper", "a..b", "a b", "a\0b", "é",
        ] {
            assert!(SkillSlug::parse(bad).is_err(), "{bad:?} must be refused");
        }
        assert!(SkillSlug::parse(&"a".repeat(MAX_LEN)).is_ok());
        assert!(SkillSlug::parse(&"a".repeat(MAX_LEN + 1)).is_err());
    }

    #[test]
    fn a_spec_is_a_slug_with_an_optional_semver_version() {
        let s = SkillSpec::parse("contract-review").unwrap();
        assert_eq!((s.slug.as_str(), s.version), ("contract-review", None));
        let s = SkillSpec::parse("contract-review@1.0.0").unwrap();
        assert_eq!(s.slug.as_str(), "contract-review");
        assert_eq!(s.version.as_deref(), Some("1.0.0"));
        assert_eq!(s.to_string(), "contract-review@1.0.0");
        // A leading `v` names the same release, and is dropped.
        let s = SkillSpec::parse("x@v2.1.0-rc.1").unwrap();
        assert_eq!(s.version.as_deref(), Some("2.1.0-rc.1"));
        // Dotted slugs keep working: the split is at `@`, not `.`.
        let s = SkillSpec::parse("v1.2_x@1.2.3").unwrap();
        assert_eq!(s.slug.as_str(), "v1.2_x");
    }

    #[test]
    fn a_bad_spec_is_refused_and_says_which_half_is_wrong() {
        for (bad, says) in [
            ("x@", "names no version"),
            ("x@1.2", "not a SemVer version"),
            ("x@latest", "not a SemVer version"),
            ("x@1.0.0@2.0.0", "not a SemVer version"),
            ("x@../../1.0.0", "not a SemVer version"),
            ("@1.0.0", "not a valid skill slug"),
            ("../x@1.0.0", "not a valid skill slug"),
            ("Upper@1.0.0", "not a valid skill slug"),
            ("", "not a valid skill slug"),
        ] {
            let err = SkillSpec::parse(bad).unwrap_err().to_string();
            assert!(err.contains(says), "{bad:?}: {err}");
        }
    }

    #[test]
    fn slugs_are_url_safe_and_have_no_stray_dashes() {
        assert_eq!(slugify("Contract Review"), "contract-review");
        assert_eq!(slugify("  UK Mortgage  Adviser! "), "uk-mortgage-adviser");
        assert_eq!(slugify("SOAP (clinical) note"), "soap-clinical-note");
        assert_eq!(slugify("../../etc/passwd"), "etc-passwd");
        assert!(slug_for_name("!!!").is_err());
        assert_eq!(
            slug_for_name(&"x ".repeat(200)).unwrap().as_str().len(),
            127
        );
    }
}
