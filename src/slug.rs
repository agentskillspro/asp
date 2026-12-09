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
