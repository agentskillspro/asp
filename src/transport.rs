//! How `asp` is allowed to talk to the network.
//!
//! Two clients, with deliberately different rules:
//!
//! - **API client** — every call to a core, which is every call that can carry a
//!   credential (`Authorization: Bearer aspk_…` or kungfu's `X-API-Key`).
//!   Redirects are **never** followed: reqwest strips `Authorization` on a
//!   cross-host redirect but not custom headers such as `X-API-Key`, so following
//!   one could hand a kungfu key to whatever host the `Location` names. A 3xx is
//!   reported instead, with the likely fix.
//! - **Storage client** — presigned bundle URLs. These carry their own grant in
//!   the query string and are sent no credential of ours, so following a
//!   redirect cannot leak one; each hop must still satisfy [`check_url`].
//!
//! Both require `https://`, except to a loopback host (`localhost`,
//! `127.0.0.0/8`, `::1`), which is how a local API, kungfu server or MinIO is
//! developed against. There is no other plaintext escape hatch: a bearer
//! credential or an unsigned bundle crossing a network in the clear is exactly
//! what TLS is there to stop.
//!
//! Errors from storage calls go through [`storage_error`], which drops the URL:
//! reqwest puts it in every error's `Display`, and a presigned URL's query
//! string is a working credential.

use std::net::IpAddr;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use reqwest::Url;

const USER_AGENT: &str = concat!("asp/", env!("CARGO_PKG_VERSION"));

/// Whether a URL's host is this machine.
pub fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    }
}

/// Parse a URL `asp` is about to send something to, enforcing the transport
/// policy above. `what` names it in the error ("core URL", "bundle URL").
///
/// The error never contains the URL itself: for a presigned URL that would be
/// the credential.
pub fn check_url(raw: &str, what: &str) -> Result<Url> {
    let url =
        Url::parse(raw).map_err(|e| anyhow::anyhow!("the {what} is not a valid URL ({e})"))?;
    if url.host().is_none() {
        bail!("the {what} has no host");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("the {what} has credentials embedded in it; pass them with --token or --api-key");
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_loopback(&url) => Ok(url),
        "http" => bail!(
            "the {what} uses plain http:// to a host that is not this machine. asp only \
             talks https:// (http:// is allowed for localhost / 127.0.0.1 / ::1 only)"
        ),
        other => bail!("the {what} uses `{other}://`; asp only talks https://"),
    }
}

/// `scheme://host[:port]`, the identity a credential is bound to.
pub fn origin(url: &str) -> Option<String> {
    Url::parse(url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
}

/// The client for calls to a core. Never follows redirects.
pub fn api_client(timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("build HTTP client")
}

/// The client for presigned object-storage URLs. Follows a few redirects, each
/// held to [`check_url`]; never given a credential.
pub fn storage_client(timeout: Duration) -> Result<reqwest::Client> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error(PolicyError("too many redirects"));
        }
        match check_url(attempt.url().as_str(), "redirect target") {
            Ok(_) => attempt.follow(),
            Err(_) => attempt.error(PolicyError(
                "the bundle store redirected to a non-https URL",
            )),
        }
    });
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(timeout)
        .redirect(policy)
        .build()
        .context("build HTTP client")
}

/// A redirect refusal. Its message names no URL.
#[derive(Debug)]
struct PolicyError(&'static str);

impl std::fmt::Display for PolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for PolicyError {}

/// A storage-call failure with every trace of the URL removed.
///
/// `without_url()` strips it from the reqwest error itself; the error's source
/// chain (hyper, io, [`PolicyError`]) never carries one. Flattened into a
/// string here so nothing downstream can ask the original for it again.
pub fn storage_error(what: &str, e: reqwest::Error) -> anyhow::Error {
    let e = e.without_url();
    let mut msg = format!("{what}: {e}");
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        src = s.source();
    }
    anyhow::anyhow!(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_is_required_except_on_loopback() {
        assert!(check_url("https://api.agentskillspro.com", "core URL").is_ok());
        for ok in [
            "http://localhost:8080",
            "http://127.0.0.1:9000/x",
            "http://127.9.9.9",
            "http://[::1]:3000",
        ] {
            assert!(check_url(ok, "core URL").is_ok(), "{ok}");
        }
        for bad in [
            "http://example.com",
            "http://10.0.0.1",
            "http://localhost.evil.example",
            "http://127.0.0.1.nip.io",
            "ftp://x",
            "file:///etc/passwd",
            "https://user:pw@example.com",
            "not a url",
        ] {
            assert!(check_url(bad, "core URL").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_policy_error_never_names_the_url() {
        let err = check_url(
            "http://bucket.example/x?X-Amz-Signature=SENTINEL",
            "bundle URL",
        )
        .unwrap_err();
        assert!(!format!("{err:#}").contains("SENTINEL"));
    }

    #[tokio::test]
    async fn a_failed_storage_call_never_renders_its_query_string() {
        // Port 1 on loopback refuses the connection, which is the error path
        // that used to print the full presigned URL.
        let client = storage_client(Duration::from_secs(5)).unwrap();
        let e = client
            .get("http://127.0.0.1:1/bundle.tar.zst?X-Amz-Signature=SENTINEL_SECRET")
            .send()
            .await
            .unwrap_err();
        assert!(
            e.to_string().contains("SENTINEL_SECRET"),
            "precondition: reqwest shows URLs"
        );
        let rendered = format!("{:#}", storage_error("could not reach the bundle store", e));
        assert!(!rendered.contains("SENTINEL_SECRET"), "{rendered}");
    }

    #[test]
    fn origins_normalise() {
        assert_eq!(
            origin("https://API.example.com:443/v1/").as_deref(),
            Some("https://api.example.com")
        );
        assert_eq!(
            origin("http://127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080")
        );
    }
}
