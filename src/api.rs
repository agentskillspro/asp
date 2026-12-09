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
use crate::core::{self, Capability, Core, Kind};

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
    /// No credential, or a rejected one. Carries the core's kind because the
    /// fix differs: `login` only ever signs in to the marketplace, so telling
    /// someone with a wrong kungfu API key to run it sends them nowhere.
    #[error("{}", .0.unauthorized_hint())]
    Unauthorized(Kind),
    /// The name is already taken.
    ///
    /// Its own variant because the fix is "pick another name", which no other
    /// error here suggests. It arrived as a 402 until the server learned to tell
    /// a name collision from a missing payout account.
    #[error("{0}")]
    Conflict(String),
    /// Signed in, but this workspace is not allowed to do it.
    ///
    /// Distinct from [`ApiError::Unauthorized`] because the remedies have nothing
    /// in common. Telling someone to sign in when they already are sends them
    /// round a loop that cannot end: the credential is fine, the plan is not.
    #[error("{0}")]
    Forbidden(String),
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
    /// Which backend this client talks to. Every request goes through
    /// `core.authorize`, so a cloud token can never reach an on-prem host.
    core: Core,
    /// Profile name, for error messages that need to name it.
    name: String,
}

impl Client {
    fn http() -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .user_agent(concat!("claudeskillspro/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .context("build HTTP client")
    }

    /// A client against an explicit core.
    pub fn for_core(name: &str, core: Core) -> Result<Self> {
        Ok(Self {
            http: Self::http()?,
            core,
            name: name.to_string(),
        })
    }

    /// A bare client for one URL, used by `login` before any core exists.
    pub fn new(token: Option<String>) -> Result<Self> {
        Ok(Self {
            http: Self::http()?,
            core: Core {
                url: config::api_url(),
                token,
                ..Core::cloud()
            },
            name: core::CLOUD.to_string(),
        })
    }

    /// Resolve the core to use: `--core`, else the selected one, else cloud.
    pub fn resolve(explicit: Option<&str>) -> Result<Self> {
        let cfg = config::load()?;
        let (name, core) = cfg.cores().resolve(explicit)?;
        Self::for_core(&name, core)
    }

    pub fn core_name(&self) -> &str {
        &self.name
    }

    /// What kind of server this core is. Callers branch on it where the two
    /// backends genuinely differ, such as fetching a skill's files.
    pub fn core_kind(&self) -> Kind {
        self.core.kind
    }

    pub fn core_url(&self) -> &str {
        &self.core.url
    }

    /// Contact the core and record what it can do. Doubles as a reachability
    /// check for `doctor`.
    pub async fn probe(&mut self) -> Result<()> {
        self.core = core::probe(&self.http, self.core.clone()).await?;
        Ok(())
    }

    /// Capability names for display.
    pub fn capability_names(&self) -> Vec<String> {
        self.core
            .capabilities
            .iter()
            .map(|c| format!("{c:?}").to_lowercase())
            .collect()
    }

    /// Refuse a command this core cannot serve, probing first if what we know is
    /// stale.
    ///
    /// Asking beats inferring from a 404, which is indistinguishable from a
    /// typo, an outage, or a proxy in the way.
    pub async fn require(&mut self, cap: Capability) -> Result<()> {
        if self.core.capabilities.is_empty() {
            self.core = core::probe(&self.http, self.core.clone()).await?;
            // Persist so the next command does not pay the round trip.
            let mut cfg = config::load()?;
            if let Some(stored) = cfg.cores.profiles.get_mut(&self.name) {
                stored.capabilities.clone_from(&self.core.capabilities);
                stored.probed_at = self.core.probed_at;
                stored.kind = self.core.kind;
                let _ = config::save(&cfg);
            }
        }
        self.core.require(cap)
    }

    pub fn is_authenticated(&self) -> bool {
        self.core.is_authenticated()
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.core.authorize(
            self.http
                .request(method, format!("{}{}", self.core.url, path)),
        )
    }

    /// Map a response to the errors callers actually branch on.
    async fn decode<T: for<'de> Deserialize<'de>>(
        &self,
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
            401 => ApiError::Unauthorized(self.core.kind),
            403 => ApiError::Forbidden(format!(
                "this workspace is not allowed to {what}. \
                 The credential is valid — the plan does not include it. \
                 See https://console.claudeskillspro.com/billing"
            )),
            402 => ApiError::PaymentRequired(what.to_string()),
            409 => ApiError::Conflict(format!("`{what}` is already taken on this server")),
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
        // A kungfu server has no search endpoint -- it serves the whole
        // registry and expects the client to narrow it. That is fine: an
        // on-prem catalogue is an org's own skills, hundreds at most, where the
        // marketplace is tens of thousands and needs a real index.
        if self.core.kind == Kind::Kungfu {
            let all = self.kungfu_list().await?;
            let needle = q.to_lowercase();
            return Ok(all
                .into_iter()
                .filter(|s| {
                    needle.is_empty()
                        || s.name.to_lowercase().contains(&needle)
                        || s.slug.to_lowercase().contains(&needle)
                        || s.description.to_lowercase().contains(&needle)
                })
                .take(limit)
                .collect());
        }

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
        self.decode(res, "search").await
    }

    /// Every skill a kungfu server knows about, mapped onto [`Skill`].
    ///
    /// kungfu's `SkillMetadata` has no price, vertical or quality score -- those
    /// are marketplace concepts. They come back as defaults rather than being
    /// faked, so `search` output against an on-prem core is honestly sparse
    /// rather than plausibly wrong.
    async fn kungfu_list(&self) -> Result<Vec<Skill>, ApiError> {
        #[derive(Deserialize)]
        struct KungfuSkill {
            name: String,
            #[serde(default)]
            description: String,
            #[serde(default)]
            version: String,
        }

        let res = self
            .req(reqwest::Method::GET, "/v1/skills")
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        let raw: Vec<KungfuSkill> = self.decode(res, "skills").await?;
        Ok(raw
            .into_iter()
            .map(|k| Skill {
                slug: k.name.clone(),
                name: k.name,
                description: k.description,
                vertical: String::new(),
                category: String::new(),
                price_cents: 0,
                version: k.version,
                verified: false,
                quality: 0,
            })
            .collect())
    }

    pub async fn skill(&self, slug: &str) -> Result<Skill, ApiError> {
        if self.core.kind == Kind::Kungfu {
            return self
                .kungfu_list()
                .await?
                .into_iter()
                .find(|s| s.slug == slug)
                .ok_or_else(|| ApiError::NotFound(slug.to_string()));
        }
        let res = self
            .req(reqwest::Method::GET, &format!("/v1/skills/{slug}"))
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, slug).await
    }

    pub async fn download(&self, slug: &str) -> Result<Download, ApiError> {
        let res = self
            .req(reqwest::Method::GET, &format!("/v1/skills/{slug}/download"))
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, slug).await
    }

    pub async fn entitlements(&self) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(reqwest::Method::GET, "/v1/entitlements")
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, "entitlements").await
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
        self.decode(res, slug).await
    }

    pub async fn session(&self) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(reqwest::Method::GET, "/v1/auth/session")
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, "session").await
    }

    pub async fn publish(&self, body: serde_json::Value) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(reqwest::Method::POST, "/v1/marketplace/listings")
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, "publish").await
    }

    /// Create a skill on a kungfu server (`POST /v1/skills`).
    pub async fn kungfu_create(
        &self,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(reqwest::Method::POST, "/v1/skills")
            .json(&body)
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, "publish").await
    }

    /// Ask where to upload a listing's bundle.
    pub async fn bundle_upload_url(&self, slug: &str) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(
                reqwest::Method::POST,
                &format!("/v1/marketplace/listings/{slug}/bundle"),
            )
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, "request a bundle upload URL").await
    }

    /// PUT the bundle straight at object storage.
    ///
    /// Deliberately not through the API: the presigned URL is the grant, and
    /// streaming megabytes through a scale-to-zero pod to reach the same bucket
    /// would hold it open for the whole upload. No bearer token is sent — the
    /// signature IS the authorisation, and forwarding ours to a third-party host
    /// would leak it.
    pub async fn put_bundle(&self, url: &str, bytes: Vec<u8>) -> Result<()> {
        let res = reqwest::Client::new()
            .put(url)
            .body(bytes)
            .send()
            .await
            .context("could not reach the bundle store")?;
        if !res.status().is_success() {
            let status = res.status();
            anyhow::bail!("the bundle store refused the upload: {status}");
        }
        Ok(())
    }

    /// Have the server fetch back what was uploaded, scan it and record its hash.
    pub async fn confirm_bundle(&self, slug: &str) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(
                reqwest::Method::POST,
                &format!("/v1/marketplace/listings/{slug}/bundle/confirm"),
            )
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, "confirm the bundle").await
    }

    /// Run a skill on a kungfu server.
    ///
    /// Only ever reached after `require(Capability::Execute)`, so a core that
    /// cannot do this has already been turned away with an explanation.
    pub async fn execute(
        &self,
        skill: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        let res = self
            .req(reqwest::Method::POST, "/v1/skills/execute")
            .json(&serde_json::json!({
                "skill_name": skill,
                "arguments": arguments,
            }))
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        self.decode(res, skill).await
    }

    /// Every file of a skill, fetched from a kungfu server.
    ///
    /// On-prem there is no packaged bundle to presign — the server holds the
    /// skill as files, so the CLI reassembles it. One call to
    /// `/v1/skills/:name` carries the metadata, the instructions and the file
    /// list together.
    ///
    /// # SKILL.md is rebuilt, and the rebuild is lossy
    ///
    /// The server parses frontmatter away and serves the instructions separately
    /// — that is what it wants to hand a model. So the frontmatter is
    /// reconstructed from the metadata it does expose: `name`, `description` and
    /// `version`. Any other key the author wrote — `dependencies`, `license`,
    /// `allowed-tools` — is not in the response and cannot be recovered.
    ///
    /// That is a real limitation, not an oversight: the name and description are
    /// what Claude Code matches on, so the installed skill fires correctly, but a
    /// round trip through an on-prem core is not byte-identical to the author's
    /// original. Publishing through the marketplace, which stores the packaged
    /// bundle verbatim, is.
    ///
    /// `version` is what the listing reported. kungfu's details response does
    /// not carry one, so without it the rebuilt SKILL.md silently lost its
    /// version even though the receipt recorded it.
    pub async fn kungfu_fetch(
        &self,
        slug: &str,
        version: &str,
    ) -> Result<Vec<(String, String)>, ApiError> {
        #[derive(Deserialize)]
        struct FileInfo {
            path: String,
        }
        #[derive(Deserialize)]
        struct Details {
            name: String,
            #[serde(default)]
            description: String,
            #[serde(default)]
            version: String,
            #[serde(default)]
            instructions: String,
            #[serde(default)]
            files: Vec<FileInfo>,
        }

        let res = self
            .req(reqwest::Method::GET, &format!("/v1/skills/{slug}"))
            .send()
            .await
            .map_err(|e| ApiError::Other(e.into()))?;
        let details: Details = self.decode(res, slug).await?;

        let mut out = Vec::new();

        let mut fm = String::from("---\n");
        fm.push_str(&format!("name: {}\n", details.name));
        if !details.description.is_empty() {
            fm.push_str(&format!("description: {}\n", details.description));
        }
        let version = if details.version.is_empty() {
            version
        } else {
            details.version.as_str()
        };
        if !version.is_empty() && version != "unknown" {
            fm.push_str(&format!("version: {version}\n"));
        }
        fm.push_str("---\n\n");
        fm.push_str(&details.instructions);
        fm.push('\n');
        out.push(("SKILL.md".to_string(), fm));

        for f in details.files {
            if f.path == "SKILL.md" {
                continue; // rebuilt above
            }
            let res = self
                .req(reqwest::Method::GET, "/v1/skills/content")
                .query(&[("skill", slug), ("path", f.path.as_str())])
                .send()
                .await
                .map_err(|e| ApiError::Other(e.into()))?;
            if !res.status().is_success() {
                // One unreadable auxiliary file should not sink the install.
                continue;
            }
            let body = res
                .text()
                .await
                .map_err(|e| ApiError::Other(anyhow!("reading {}: {e}", f.path)))?;
            out.push((f.path, body));
        }
        Ok(out)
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
            .post(format!("{}/v1/auth/device/start", self.core.url))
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
            .post(format!("{}/v1/auth/device/poll", self.core.url))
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
