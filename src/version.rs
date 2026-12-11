//! Release numbers.
//!
//! The marketplace keeps every published version of a listing, and refuses a
//! version that is already published or older than the current one. That only
//! works if both sides agree on what a version is, so `asp` checks locally what
//! the server would: SemVer (`MAJOR.MINOR.PATCH`, with optional pre-release and
//! build parts). A leading `v` is accepted and dropped, as the server does, so
//! `v1.2.0` and `1.2.0` are one release.

use std::cmp::Ordering;

/// A version as asp sends it: SemVer, without a leading `v`.
pub fn parse(raw: &str) -> Result<semver::Version, String> {
    let bare = bare(raw);
    semver::Version::parse(bare).map_err(|_| {
        format!("`{raw}` is not a SemVer version (MAJOR.MINOR.PATCH, for example 1.2.0)")
    })
}

/// `raw` without surrounding whitespace or a leading `v`.
pub fn bare(raw: &str) -> &str {
    let t = raw.trim();
    t.strip_prefix('v').unwrap_or(t)
}

/// Whether two version strings name the same release (`v1.0.0` == `1.0.0`).
pub fn same(a: &str, b: &str) -> bool {
    bare(a) == bare(b)
}

/// How `latest` compares to `installed` by SemVer precedence (build metadata
/// does not count), or `None` when either is not SemVer.
pub fn compare(latest: &str, installed: &str) -> Option<Ordering> {
    let l = semver::Version::parse(bare(latest)).ok()?;
    let i = semver::Version::parse(bare(installed)).ok()?;
    Some(l.cmp_precedence(&i))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_is_required_and_a_leading_v_is_dropped() {
        assert_eq!(parse("1.2.3").unwrap().to_string(), "1.2.3");
        assert_eq!(parse("v1.2.3").unwrap().to_string(), "1.2.3");
        assert_eq!(parse("1.0.0-rc.1").unwrap().to_string(), "1.0.0-rc.1");
        for bad in [
            "", "1", "1.2", "1.2.x", "latest", "../1.0.0", "1.0.0/x", "1 .0.0",
        ] {
            let err = parse(bad).unwrap_err();
            assert!(err.contains("not a SemVer version"), "{bad}: {err}");
        }
    }

    #[test]
    fn versions_compare_by_precedence() {
        assert_eq!(compare("1.1.0", "1.0.0"), Some(Ordering::Greater));
        assert_eq!(compare("1.0.0", "v1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare("1.0.0", "1.0.0+build.7"), Some(Ordering::Equal));
        assert_eq!(compare("1.0.0", "1.0.0-rc.1"), Some(Ordering::Greater));
        assert_eq!(compare("1.0.5", "1.1.0"), Some(Ordering::Less));
        assert_eq!(compare("1.10.0", "1.9.0"), Some(Ordering::Greater));
        assert_eq!(compare("unknown", "1.0.0"), None);
        assert!(same("v2.0.0", "2.0.0"));
        assert!(!same("2.0.0", "2.0.1"));
    }
}
