//! The ClaudeSkillPro API client.
//!
//! One place that knows how to talk to `api.claudeskillspro.com`, so the command
//! modules deal in values rather than URLs and status codes.
//!
//! Two response shapes get named types rather than `serde_json::Value`, because
//! they are the ones users see: a skill, and a purchase. Everything else is
//! passed through as JSON.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

use crate::config;

/// A marketplace listing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub vertical: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub price_cents: i64,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub quality: i64,
}

impl Skill {
    /// Price as a human sees it.
    pub fn price(&self) -> String {
        if self.price_cents == 0 {
            "free".to_string()
        } else {
            format!("${:.2}", self.price_cents as f64 / 100.0)
        }
    }
}

/// Where to fetch a skill's bundle from.
#[derive(Debug, Deserialize)]
pub struct Download {
    pub bundle_url: String,
    #[serde(default)]
    pub version: Option<String>,
    /// `None` until the packaging pipeline records one. A missing digest means
    /// *unverified*, never *valid*.
    #[serde(default)]
    pub sha256: Option<String>,
}

/// Errors a command needs to distinguish, rather than just print.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// The caller must buy this skill first. A first-class outcome, not a
    /// failure: `install` turns it into a purchase suggestion.
    #[error("`{0}` has not been purchased on this workspace")]
    PaymentRequired(String),
    /// No credential, or a rejected one.
    #[error("not signed in — run `claudeskillspro login`")]
    Unauthorized,
    /// No such skill.
    #[error("no skill called `{0}`")]
    NotFound(String),
    /// The feature is not configured on the server.
    #[error("{0}")]
    NotImplemented(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub struct Client {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
}

impl Client {
    pub fn new(token: Option<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("claudeskillspro/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .context("build HTTP client")?;
        Ok(Self {
            http,
            base: config::api_url(),
            token,
        })
    }

    /// A client carrying whatever credential is stored, if any.
    pub fn from_config() -> Result<Self> {
        Self::new(config::load()?.token)
    }

    pub fn is_authenticated(&self) -> bool {
        self.token.is_some()
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let r = self.http.request(method, format!("{}{}", self.base, path));
        match &self.token {
            Some(t) => r.bearer_auth(t),
            None => r,
        }
    }

    /// Map a response to the errors callers actually branch on.
    async fn decode<T: for<'de> Deserialize<'de>>(
        res: reqwest::Response,
        what: &str,
    ) -> Result<T, ApiError> {
        let status = res.status();
        if status.is_success() {
            return res
                .json::<T>()
                .await
                .map_err(|e| ApiError::Other(anyhow!("unexpected response for {what}: {e}")));
        }
        let body = res.text().await.unwrap_or_default();
        Err(match status.as_u16() {
            401 | 403 => ApiError::Unauthorized,
            402 => ApiError::PaymentRequired(what.to_string()),
            404 => ApiError::NotFound(what.to_string()),
            501 => {
                ApiError::NotImplemented(format!("the server has not enabled this yet ({what})"))
            }
            _ => ApiError::Other(anyhow!("{status} from the API: {}", body.trim())),
        })
    }

    pub async fn search(
        &self,
        q: &str,
        vertical: Option<&str>,
        verified: bool,
        limit: usize,
    ) -> Result<Vec<Skill>, ApiError> {
        let mut r = self
            .req(reqwest::Method::GET, "/v1/marketplace/search")
            .query(&[("q", q), ("limit", &limit.to_string())]);
        if let Some(v) = vertical {
            r = r.query(&[("vertical", v)]);
        }
        if verified {
            r = r.query(&[("verified", "true")]);
        }
        let res = r.send().await.map_err(|e| ApiError::Other(e.into()))?;
        Self::decode(res, "search").await
    }

    pub async fn skill(&self, slug: &str) -> Result<Skill, ApiError> {
        let res = self
            .req(reqwest::Method::GET, &format!("/v1/skills/{slug}"))
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        Self::decode(res, slug).await
    }

    pub async fn download(&self, slug: &str) -> Result<Download, ApiError> {
        let res = self
            .req(reqwest::Method::GET, &format!("/v1/skills/{slug}/download"))
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        Self::decode(res, slug).await
    }

    pub async fn entitlements(&self) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(reqwest::Method::GET, "/v1/entitlements")
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        Self::decode(res, "entitlements").await
    }

    pub async fn purchase(&self, slug: &str, crypto: bool) -> Result<serde_json::Value, ApiError> {
        let method = if crypto { "crypto" } else { "card" };
        let res = self
            .req(
                reqwest::Method::POST,
                &format!("/v1/marketplace/{slug}/purchase"),
            )
            .query(&[("method", method)])
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        Self::decode(res, slug).await
    }

    pub async fn session(&self) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(reqwest::Method::GET, "/v1/auth/session")
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        Self::decode(res, "session").await
    }

    pub async fn publish(&self, body: serde_json::Value) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(reqwest::Method::POST, "/v1/marketplace/listings")
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        Self::decode(res, "publish").await
    }

    /// Fetch bytes from an arbitrary (presigned) URL.
    ///
    /// Deliberately does **not** attach the bearer token: the URL already
    /// carries its own signature, and sending our credential to whatever host
    /// the API named would leak it if that host were ever wrong.
    pub async fn fetch_bundle(&self, url: &str) -> Result<Vec<u8>> {
        let res = self
            .http
            .get(url)
            .send()
            .await
            .context("could not reach the bundle store")?;

        // Report the status, never the URL. A presigned URL carries its own
        // credential in the query string, so echoing it into an error message
        // puts a working download link into scrollback, CI logs and bug reports.
        let status = res.status();
        if !status.is_success() {
            let hint = if status.as_u16() == 404 {
                " — this skill has no packaged bundle yet"
            } else {
                ""
            };
            anyhow::bail!("the bundle store returned {status}{hint}");
        }
        Ok(res.bytes().await.context("read bundle body")?.to_vec())
    }

    // -- device login ----------------------------------------------------

    pub async fn device_start(&self) -> Result<DeviceStart> {
        let res = self
            .http
            .post(format!("{}/v1/auth/device/start", self.base))
            .send()
            .await
            .context("start device login")?
            .error_for_status()
            .context("the server refused to start a login")?;
        res.json().await.context("decode device start")
    }

    /// One poll. `Ok(None)` means "keep waiting".
    pub async fn device_poll(&self, device_code: &str) -> Result<Option<DeviceGrant>> {
        let res = self
            .http
            .post(format!("{}/v1/auth/device/poll", self.base))
            .json(&serde_json::json!({ "device_code": device_code }))
            .send()
            .await
            .context("poll device login")?;

        match res.status().as_u16() {
            200 => Ok(Some(res.json().await.context("decode device grant")?)),
            // 428 pending, 429 slow down — both mean keep waiting.
            428 | 429 => Ok(None),
            403 => Err(anyhow!("sign-in was rejected in the browser")),
            410 => Err(anyhow!(
                "that sign-in expired — run `claudeskillspro login` again"
            )),
            s => Err(anyhow!("unexpected {s} while waiting for approval")),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct DeviceStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

#[derive(Debug, Deserialize)]
pub struct DeviceGrant {
    pub token: String,
    pub workspace_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_skills_say_free_rather_than_zero_dollars() {
        let mut s = Skill {
            slug: "x".into(),
            name: "X".into(),
            description: String::new(),
            vertical: String::new(),
            category: String::new(),
            price_cents: 0,
            version: "1.0.0".into(),
            verified: true,
            quality: 90,
        };
        assert_eq!(s.price(), "free");
        s.price_cents = 9900;
        assert_eq!(s.price(), "$99.00");
        s.price_cents = 1499;
        assert_eq!(s.price(), "$14.99");
    }
}
