//! Bundle signatures.
//!
//! The AgentSkillsPro API signs what it serves: for each download it returns an
//! Ed25519 signature over
//!
//! ```text
//! asp-bundle-v1\n{slug}\n{version}\n{sha256, lowercase hex}
//! ```
//!
//! (UTF-8), with the `key_id` that made it. Public keys are published at
//! `GET {core}/.well-known/asp-pubkey.json` as
//! `{"keys":[{"key_id","alg":"ed25519","public_key":"<base64>","status":"current"|"previous"}]}`
//! — `{"keys":[]}` when the core does not sign. Keys and signatures are standard
//! base64 (32 and 64 bytes).
//!
//! # Policy
//!
//! - A core that publishes at least one key must sign every bundle: a missing,
//!   malformed or non-verifying signature, or one from a key it does not
//!   publish, refuses the install. There is no override — an override would be
//!   the first thing an attacker asks a victim to pass.
//! - A core that publishes no keys installs with a clear "unsigned" warning:
//!   the bundle is still checked against the sha256 the core returned.
//!
//! The trust anchor is the core's own key document, fetched over the same
//! authenticated-transport rules as every API call (https, no redirects) and
//! cached per core for as long as its capabilities are. What the signature adds
//! over the sha256 alone is that the *object store* cannot substitute bytes, and
//! that the digest/slug/version triple cannot be swapped between skills.

use anyhow::{anyhow, bail, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

/// Domain tag on every signed bundle record.
pub const BUNDLE_DOMAIN: &str = "asp-bundle-v1";

/// One entry of `/.well-known/asp-pubkey.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedKey {
    pub key_id: String,
    pub alg: String,
    pub public_key: String,
    #[serde(default)]
    pub status: String,
}

/// The whole key document.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct KeyDocument {
    pub keys: Vec<PublishedKey>,
}

/// What a bundle's signature established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Verified with this published key.
    Signed { key_id: String },
    /// The core publishes no keys, so there was nothing to verify against.
    Unsigned,
}

/// The exact bytes the API signs.
pub fn bundle_message(slug: &str, version: &str, sha256: &str) -> Vec<u8> {
    format!(
        "{BUNDLE_DOMAIN}\n{slug}\n{version}\n{}",
        sha256.to_ascii_lowercase()
    )
    .into_bytes()
}

/// Whether `s` is a 64-character hex SHA-256.
pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Apply the policy in the module docs to one download.
pub fn check(
    keys: &[PublishedKey],
    slug: &str,
    version: &str,
    sha256: &str,
    signature: Option<&str>,
    key_id: Option<&str>,
) -> Result<Verdict> {
    if keys.is_empty() {
        return Ok(Verdict::Unsigned);
    }
    let (Some(signature), Some(key_id)) = (signature, key_id) else {
        bail!(
            "the core signs its bundles, but this download carries no signature — \
             refusing to install it"
        );
    };
    let key = keys.iter().find(|k| k.key_id == key_id).ok_or_else(|| {
        anyhow!("the bundle is signed by key `{key_id}`, which the core does not publish")
    })?;
    if key.alg != "ed25519" {
        bail!("key `{key_id}` uses unsupported algorithm `{}`", key.alg);
    }
    if !matches!(key.status.as_str(), "current" | "previous") {
        bail!(
            "key `{key_id}` is `{}`, not a key bundles may be signed with",
            key.status
        );
    }
    let public: [u8; 32] = B64
        .decode(&key.public_key)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| anyhow!("published key `{key_id}` is not a 32-byte base64 Ed25519 key"))?;
    let public = VerifyingKey::from_bytes(&public)
        .map_err(|_| anyhow!("published key `{key_id}` is not a valid Ed25519 key"))?;
    let sig: [u8; 64] = B64
        .decode(signature)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| anyhow!("the bundle signature is not 64 bytes of base64"))?;
    public
        .verify_strict(
            &bundle_message(slug, version, sha256),
            &Signature::from_bytes(&sig),
        )
        .map_err(|_| {
            anyhow!(
                "the bundle signature does not verify for `{slug}` {version} with key \
                 `{key_id}` — refusing to install it"
            )
        })?;
    Ok(Verdict::Signed {
        key_id: key_id.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn published(id: &str, k: &SigningKey) -> PublishedKey {
        PublishedKey {
            key_id: id.into(),
            alg: "ed25519".into(),
            public_key: B64.encode(k.verifying_key().as_bytes()),
            status: "current".into(),
        }
    }

    fn sign(k: &SigningKey, slug: &str, version: &str, sha: &str) -> String {
        B64.encode(k.sign(&bundle_message(slug, version, sha)).to_bytes())
    }

    #[test]
    fn the_message_matches_the_api_exactly() {
        assert_eq!(
            bundle_message("contract-review", "1.4.0", &"AB".repeat(32)),
            format!("asp-bundle-v1\ncontract-review\n1.4.0\n{}", "ab".repeat(32)).into_bytes()
        );
    }

    #[test]
    fn a_valid_signature_verifies() {
        let sha = "ab".repeat(32);
        let k = key(1);
        let keys = [published("k1", &k)];
        let sig = sign(&k, "x", "1.0.0", &sha);
        assert_eq!(
            check(&keys, "x", "1.0.0", &sha, Some(&sig), Some("k1")).unwrap(),
            Verdict::Signed {
                key_id: "k1".into()
            }
        );
    }

    /// A signature made by ed25519-dalek 2.2 (what the API's `asp-sign` signs
    /// with) from the seed `[42; 32]`. Bundles signed before a dependency bump
    /// must keep verifying, and Ed25519 is deterministic, so signing the same
    /// record today must give the same bytes.
    #[test]
    fn a_signature_from_the_published_signer_still_verifies() {
        const PUBLIC: &str = "GX9rI+FshTLGq8g4+s1ep4m+DHaykgM0A5v6iz02jWE=";
        const SIG: &str = "4iYhNX8aGIib7qmcjtt+/lF7RuuvJFtZ9aNg9WFzoVOLK+Qui44ek6aBlqPXY/Wtq508vpOMbDmdenBBAQoRAg==";
        let sha = "ab".repeat(32);
        let k = key(42);
        assert_eq!(B64.encode(k.verifying_key().as_bytes()), PUBLIC);
        assert_eq!(sign(&k, "contract-review", "1.4.0", &sha), SIG);
        let keys = [PublishedKey {
            key_id: "k42".into(),
            alg: "ed25519".into(),
            public_key: PUBLIC.into(),
            status: "previous".into(),
        }];
        assert_eq!(
            check(
                &keys,
                "contract-review",
                "1.4.0",
                &sha,
                Some(SIG),
                Some("k42")
            )
            .unwrap(),
            Verdict::Signed {
                key_id: "k42".into()
            }
        );
    }

    #[test]
    fn signatures_are_bound_to_slug_version_and_digest() {
        let sha = "ab".repeat(32);
        let k = key(1);
        let keys = [published("k1", &k)];
        let sig = sign(&k, "x", "1.0.0", &sha);
        assert!(check(&keys, "y", "1.0.0", &sha, Some(&sig), Some("k1")).is_err());
        assert!(check(&keys, "x", "1.0.1", &sha, Some(&sig), Some("k1")).is_err());
        assert!(check(
            &keys,
            "x",
            "1.0.0",
            &"cd".repeat(32),
            Some(&sig),
            Some("k1")
        )
        .is_err());
    }

    #[test]
    fn a_signing_core_must_sign() {
        let sha = "ab".repeat(32);
        let k = key(1);
        let keys = [published("k1", &k)];
        assert!(check(&keys, "x", "1", &sha, None, None).is_err());
        // Signed by a key the core does not publish.
        let other = sign(&key(2), "x", "1", &sha);
        assert!(check(&keys, "x", "1", &sha, Some(&other), Some("k2")).is_err());
        // Right key id, wrong key.
        assert!(check(&keys, "x", "1", &sha, Some(&other), Some("k1")).is_err());
        assert!(check(&keys, "x", "1", &sha, Some("not base64!"), Some("k1")).is_err());
    }

    #[test]
    fn a_core_without_keys_is_unsigned() {
        assert_eq!(
            check(&[], "x", "1", &"ab".repeat(32), None, None).unwrap(),
            Verdict::Unsigned
        );
    }

    #[test]
    fn sha_shape() {
        assert!(is_sha256_hex(&"aB".repeat(32)));
        assert!(!is_sha256_hex("abc"));
        assert!(!is_sha256_hex(&"zz".repeat(32)));
    }
}
