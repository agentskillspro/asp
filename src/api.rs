//! The client for a core: the AgentSkillsPro API or a kungfu server.
//!
//! One place that knows how to talk to a core, so the command modules deal in
//! values rather than URLs and status codes. Transport rules (https, no
//! redirects on authenticated calls, URL-free storage errors) live in
//! [`crate::transport`]; this module only uses them.
//!
//! Two response shapes get named types rather than `serde_json::Value`, because
//! they are the ones users see: a skill, and a download.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::config;
use crate::core::{self, Capability, Core, Kind};
use crate::paths::RelPath;
use crate::signing::{KeyDocument, PublishedKey};
use crate::slug::SkillSlug;
use crate::transport;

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
    /// Quality score out of 100, or `None` when the skill has not been scored
    /// yet. The API stores 0 for a newly published skill and kungfu has no
    /// score at all; both mean "not scored", never "scored zero".
    #[serde(default, deserialize_with = "quality_or_unscored")]
    pub quality: Option<u32>,
}

fn quality_or_unscored<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    let raw: Option<f64> = Option::deserialize(d)?;
    Ok(raw
        .filter(|q| *q > 0.0)
        .map(|q| q.round().clamp(0.0, 100.0) as u32))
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

/// Where to fetch a skill's bundle from, and what it must turn out to be.
#[derive(Debug, Deserialize)]
pub struct Download {
    #[serde(default)]
    pub slug: Option<String>,
    pub bundle_url: String,
    #[serde(default)]
    pub version: Option<String>,
    /// Lowercase hex SHA-256 of the bundle. A cloud core must supply it.
    #[serde(default)]
    pub sha256: Option<String>,
    /// Standard-base64 Ed25519 signature; see [`crate::signing`].
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub key_id: Option<String>,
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
    /// The name is already taken, or (publishing) the version is. Carries the
    /// server's own explanation when it gave one, since a 409 has more than one
    /// cause and the caller may need to tell them apart.
    #[error("{0}")]
    Conflict(String),
    /// The server refused the request as malformed (400), in its own words.
    #[error("{0}")]
    BadRequest(String),
    /// Signed in, but not allowed to do this. The message is specific to the
    /// kind of core: a plan limit on the marketplace, a key's permissions on
    /// kungfu.
    #[error("{0}")]
    Forbidden(String),
    /// No such thing.
    #[error("{0}")]
    NotFound(String),
    /// The feature is not configured on the server.
    #[error("{0}")]
    NotImplemented(String),
    /// The server refused what was sent (422).
    #[error("{0}")]
    Unprocessable(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// What a request was for, so errors can say so.
#[derive(Clone, Copy)]
struct Op<'a> {
    /// "download", "search", "publish" — used in sentences like "not allowed to …".
    action: &'a str,
    /// The skill it concerned, if any.
    skill: Option<&'a str>,
}

fn op<'a>(action: &'a str, skill: Option<&'a str>) -> Op<'a> {
    Op { action, skill }
}

/// Timeout for calls to a core.
const API_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for whole bundle transfers.
const STORAGE_TIMEOUT: Duration = Duration::from_secs(300);

pub struct Client {
    http: reqwest::Client,
    /// Which backend this client talks to. Every request goes through
    /// `core.authorize`, so a credential only ever reaches the origin that
    /// issued it.
    core: Core,
    /// Profile name, for error messages that need to name it.
    name: String,
}

impl Client {
    /// A client against an explicit core. Refuses a URL the transport policy
    /// does not allow before anything is sent.
    pub fn for_core(name: &str, core: Core) -> Result<Self> {
        transport::check_url(&core.url, &format!("URL of core `{name}`"))?;
        if core.has_stale_credential() {
            eprintln!(
                "warning: core `{name}` now points at {}, not where its stored credential \
                 was issued; the credential will not be sent. Sign in again for this URL.",
                core.url
            );
        }
        Ok(Self {
            http: transport::api_client(API_TIMEOUT)?,
            core,
            name: name.to_string(),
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

    /// The core's normalised origin, the identity receipts record.
    pub fn core_origin(&self) -> String {
        self.core.origin().unwrap_or_else(|| self.core.url.clone())
    }

    /// Contact the core and record what it can do. With `force`, always goes
    /// to the network — `doctor`'s health check must not be answered from a
    /// cache.
    pub async fn probe(&mut self, force: bool) -> Result<()> {
        self.core = core::probe(&self.http, self.core.clone(), force).await?;
        self.persist();
        Ok(())
    }

    /// Capability names for display.
    pub fn capability_names(&self) -> Vec<String> {
        self.core
            .capabilities
            .iter()
            .map(|c| c.name().to_string())
            .collect()
    }

    /// Refuse a command this core cannot serve, probing first if what we know is
    /// missing or older than the cache TTL.
    ///
    /// Asking beats inferring from a 404, which is indistinguishable from a
    /// typo, an outage, or a proxy in the way.
    pub async fn require(&mut self, cap: Capability) -> Result<()> {
        if !self.core.probe_is_fresh() {
            self.probe(true).await?;
        }
        self.core.require(cap)
    }

    /// Save what was learned about this core (capabilities, kind, signing
    /// keys) so the next command does not pay the round trip. Only for a stored
    /// profile that still has the same URL; best effort.
    fn persist(&self) {
        let Ok(mut cfg) = config::load() else {
            return;
        };
        if let Some(stored) = cfg.cores.profiles.get_mut(&self.name) {
            if stored.url != self.core.url {
                return;
            }
            stored.kind = self.core.kind;
            stored.capabilities.clone_from(&self.core.capabilities);
            stored.probed_at = self.core.probed_at;
            stored.signing_keys.clone_from(&self.core.signing_keys);
            stored.keys_fetched_at = self.core.keys_fetched_at;
            let _ = config::save(&cfg);
        }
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

    async fn send(&self, rb: reqwest::RequestBuilder) -> Result<reqwest::Response, ApiError> {
        rb.send()
            .await
            .map_err(|e| ApiError::Other(anyhow!("cannot reach `{}`: {e}", self.name)))
    }

    /// Map a response to the errors callers actually branch on.
    async fn decode<T: for<'de> Deserialize<'de>>(
        &self,
        res: reqwest::Response,
        op: Op<'_>,
    ) -> Result<T, ApiError> {
        let status = res.status();
        if status.is_success() {
            return res.json::<T>().await.map_err(|e| {
                ApiError::Other(anyhow!("unexpected response to {}: {e}", op.action))
            });
        }
        let subject = op.skill.unwrap_or(op.action);
        if status.is_redirection() {
            return Err(ApiError::Other(anyhow!(
                "`{}` answered {status} with a redirect. asp does not follow redirects on \
                 calls that can carry credentials; check the core's URL (`asp core list`) \
                 — it may need to be the https:// address it redirects to",
                self.name
            )));
        }
        let body = res.text().await.unwrap_or_default();
        // The API explains a refusal as `{"error": "..."}`; anything else is
        // passed on as it came.
        let said = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| body.trim().to_string());
        Err(match status.as_u16() {
            401 => ApiError::Unauthorized(self.core.kind),
            403 => ApiError::Forbidden(match self.core.kind {
                Kind::AgentSkillsPro => format!(
                    "this workspace is not allowed to {}. The credential is valid — the \
                     plan does not include it. See https://console.agentskillspro.com/billing",
                    op.action
                ),
                Kind::Kungfu => format!(
                    "the kungfu server `{}` refused to {} (403 Forbidden): the API key is \
                     valid but not permitted to do this. Ask the server's administrator.",
                    self.name, op.action
                ),
            }),
            402 => ApiError::PaymentRequired(subject.to_string()),
            409 if !said.is_empty() => ApiError::Conflict(said),
            409 => ApiError::Conflict(format!("`{subject}` is already taken on this server")),
            400 => {
                ApiError::BadRequest(format!("`{}` refused to {}: {said}", self.name, op.action))
            }
            404 => ApiError::NotFound(match op.skill {
                Some(s) => format!("no skill called `{s}` on `{}`", self.name),
                None => format!(
                    "`{}` has nothing at that address ({})",
                    self.name, op.action
                ),
            }),
            422 => ApiError::Unprocessable(format!("`{}` refused it: {}", self.name, body.trim())),
            501 => ApiError::NotImplemented(format!(
                "the server has not enabled this yet ({})",
                op.action
            )),
            _ => ApiError::Other(anyhow!("{status} from `{}`: {}", self.name, body.trim())),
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
        // on-prem catalogue is an org's own skills, hundreds at most.
        if self.core.kind == Kind::Kungfu {
            // It has no verified seals and no verticals either, so those
            // filters cannot be applied. Ignoring them would return unverified
            // skills to someone who asked for verified ones.
            let mut unsupported = Vec::new();
            if verified {
                unsupported.push("--verified (kungfu has no verification seals)");
            }
            if vertical.is_some() {
                unsupported.push("--vertical (kungfu has no verticals)");
            }
            if !unsupported.is_empty() {
                return Err(ApiError::Other(anyhow!(
                    "`{}` is a kungfu server, which cannot filter by {}",
                    self.name,
                    unsupported.join(" or ")
                )));
            }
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
        let res = self.send(r).await?;
        self.decode(res, op("search", None)).await
    }

    /// Every skill a kungfu server knows about, mapped onto [`Skill`].
    ///
    /// kungfu has no price, vertical or quality score -- those are marketplace
    /// concepts. They come back empty rather than being faked.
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
            .send(self.req(reqwest::Method::GET, "/v1/skills"))
            .await?;
        let raw: Vec<KungfuSkill> = self.decode(res, op("list skills", None)).await?;
        Ok(raw
            .into_iter()
            .map(|k| Skill {
                slug: k.name.clone(),
                name: k.name,
                description: k.description,
                vertical: String::new(),
                category: String::new(),
                price_cents: 0,
                // A skill without a declared version is "unknown" everywhere
                // (listing, receipt, upgrade), so it compares equal to itself.
                version: if k.version.is_empty() {
                    "unknown".to_string()
                } else {
                    k.version
                },
                verified: false,
                quality: None,
            })
            .collect())
    }

    pub async fn skill(&self, slug: &SkillSlug) -> Result<Skill, ApiError> {
        if self.core.kind == Kind::Kungfu {
            return self
                .kungfu_list()
                .await?
                .into_iter()
                .find(|s| s.slug == slug.as_str())
                .ok_or_else(|| {
                    ApiError::NotFound(format!("no skill called `{slug}` on `{}`", self.name))
                });
        }
        let res = self
            .send(self.req(reqwest::Method::GET, &format!("/v1/skills/{slug}")))
            .await?;
        self.decode(res, op("look up the skill", Some(slug.as_str())))
            .await
    }

    /// Where to fetch `slug` from: its current release, or with `version`, that
    /// earlier one (served with the digest and signature it was published with).
    pub async fn download(
        &self,
        slug: &SkillSlug,
        version: Option<&str>,
    ) -> Result<Download, ApiError> {
        let mut rb = self.req(reqwest::Method::GET, &format!("/v1/skills/{slug}/download"));
        if let Some(v) = version {
            rb = rb.query(&[("version", v)]);
        }
        let res = self.send(rb).await?;
        self.decode(res, op("download it", Some(slug.as_str())))
            .await
    }

    /// The core's bundle-signing keys, from cache when fresh unless `force`.
    ///
    /// A 404 means the server predates signing: the same as publishing none.
    /// Anything else that is not a key document is an error — an outage must
    /// not be mistaken for "this core does not sign".
    pub async fn signing_keys(&mut self, force: bool) -> Result<Vec<PublishedKey>> {
        if !force && self.core.keys_are_fresh() {
            return Ok(self.core.signing_keys.clone().unwrap_or_default());
        }
        let res = self
            .http
            .get(format!("{}/.well-known/asp-pubkey.json", self.core.url))
            .send()
            .await
            .map_err(|e| anyhow!("cannot fetch `{}`'s signing keys: {e}", self.name))?;
        let keys = match res.status().as_u16() {
            200 => {
                res.json::<KeyDocument>()
                    .await
                    .with_context(|| {
                        format!("`{}` published a malformed signing-key document", self.name)
                    })?
                    .keys
            }
            404 => Vec::new(),
            s => bail!(
                "cannot fetch `{}`'s signing keys: the server answered {s}",
                self.name
            ),
        };
        self.core.signing_keys = Some(keys.clone());
        self.core.keys_fetched_at = Some(core::now_secs());
        self.persist();
        Ok(keys)
    }

    pub async fn entitlements(&self) -> Result<serde_json::Value, ApiError> {
        let res = self
            .send(self.req(reqwest::Method::GET, "/v1/entitlements"))
            .await?;
        self.decode(res, op("list purchases", None)).await
    }

    pub async fn purchase(
        &self,
        slug: &SkillSlug,
        crypto: bool,
    ) -> Result<serde_json::Value, ApiError> {
        let method = if crypto { "crypto" } else { "card" };
        let res = self
            .send(
                self.req(
                    reqwest::Method::POST,
                    &format!("/v1/marketplace/{slug}/purchase"),
                )
                .query(&[("method", method)]),
            )
            .await?;
        self.decode(res, op("buy it", Some(slug.as_str()))).await
    }

    pub async fn session(&self) -> Result<serde_json::Value, ApiError> {
        let res = self
            .send(self.req(reqwest::Method::GET, "/v1/auth/session"))
            .await?;
        self.decode(res, op("read the session", None)).await
    }

    pub async fn publish(&self, body: serde_json::Value) -> Result<serde_json::Value, ApiError> {
        let res = self
            .send(
                self.req(reqwest::Method::POST, "/v1/marketplace/listings")
                    .json(&body),
            )
            .await?;
        self.decode(res, op("publish", None)).await
    }

    /// Create a skill on a kungfu server (`POST /v1/skills`).
    pub async fn kungfu_create(
        &self,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        let res = self
            .send(self.req(reqwest::Method::POST, "/v1/skills").json(&body))
            .await?;
        self.decode(res, op("publish", None)).await
    }

    /// Ask where to upload the bundle of `version` of a listing the caller
    /// owns.
    ///
    /// The version is always named. Without one the server falls back to the
    /// listing's current version and will replace an already published
    /// release's bytes; with one, a published version is immutable and an older
    /// one is refused (409), which is the only behaviour asp wants.
    pub async fn bundle_upload_url(
        &self,
        slug: &SkillSlug,
        version: &str,
    ) -> Result<serde_json::Value, ApiError> {
        let res = self
            .send(
                self.req(
                    reqwest::Method::POST,
                    &format!("/v1/marketplace/listings/{slug}/bundle"),
                )
                .json(&serde_json::json!({ "version": version })),
            )
            .await?;
        self.decode(res, op("upload a bundle for it", Some(slug.as_str())))
            .await
    }

    /// PUT the bundle straight at object storage.
    ///
    /// Deliberately not through the API: the presigned URL is the grant. No
    /// credential of ours is sent, the URL must pass the transport policy, and
    /// no error repeats the URL (its query string is the grant).
    pub async fn put_bundle(&self, url: &str, bytes: Vec<u8>) -> Result<()> {
        transport::check_url(url, "bundle upload URL")?;
        let res = transport::storage_client(STORAGE_TIMEOUT)?
            .put(url)
            .body(bytes)
            .send()
            .await
            .map_err(|e| transport::storage_error("could not reach the bundle store", e))?;
        if !res.status().is_success() {
            bail!("the bundle store refused the upload: {}", res.status());
        }
        Ok(())
    }

    /// Have the server fetch back what was uploaded for `version`, scan it,
    /// record its hash and make it the listing's current version. Confirming a
    /// published version again with the same bytes is a no-op, so a retry is
    /// safe.
    pub async fn confirm_bundle(
        &self,
        slug: &SkillSlug,
        version: &str,
    ) -> Result<serde_json::Value, ApiError> {
        let res = self
            .send(
                self.req(
                    reqwest::Method::POST,
                    &format!("/v1/marketplace/listings/{slug}/bundle/confirm"),
                )
                .json(&serde_json::json!({ "version": version })),
            )
            .await?;
        self.decode(res, op("confirm the bundle", Some(slug.as_str())))
            .await
    }

    /// Run a skill on a kungfu server.
    ///
    /// Only ever reached after `require(Capability::Execute)`, so a core that
    /// cannot do this has already been turned away with an explanation.
    pub async fn execute(
        &self,
        skill: &SkillSlug,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        let res =
            self.send(self.req(reqwest::Method::POST, "/v1/skills/execute").json(
                &serde_json::json!({
                    "skill_name": skill.as_str(),
                    "arguments": arguments,
                }),
            ))
            .await?;
        self.decode(res, op("run it", Some(skill.as_str()))).await
    }

    /// Every file of a skill, fetched from a kungfu server.
    ///
    /// On-prem there is no packaged bundle — the server holds the skill as
    /// files, so the CLI reassembles it. Every path the server names is checked
    /// against [`RelPath`] before it is used, and **every listed file must
    /// arrive**: a file the server lists but will not serve fails the install
    /// rather than producing a skill silently missing a script. (kungfu's
    /// content endpoint serves text, so a skill shipping a binary such as a
    /// `.wasm` module cannot be installed through it — that is reported as
    /// such.)
    ///
    /// # SKILL.md is rebuilt, and the rebuild is lossy
    ///
    /// The server parses frontmatter away and serves the instructions
    /// separately. So the frontmatter is reconstructed — properly serialised —
    /// from the metadata it does expose: `name`, `description` and `version`.
    /// Any other key the author wrote (`dependencies`, `license`, …) is not in
    /// the response and cannot be recovered. The name and description are what
    /// Claude Code matches on, so the installed skill fires correctly; it is
    /// just not byte-identical to the author's original.
    pub async fn kungfu_fetch(
        &self,
        slug: &SkillSlug,
        version: &str,
        limits: &crate::bundle::Limits,
    ) -> Result<Vec<(RelPath, Vec<u8>)>, ApiError> {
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
            .send(self.req(reqwest::Method::GET, &format!("/v1/skills/{slug}")))
            .await?;
        let details: Details = self
            .decode(res, op("fetch the skill", Some(slug.as_str())))
            .await?;

        let version = if details.version.is_empty() {
            version
        } else {
            details.version.as_str()
        };
        let skill_md = crate::frontmatter::render(
            &details.name,
            Some(&details.description),
            Some(version).filter(|v| *v != "unknown"),
            &details.instructions,
        );
        let mut out = vec![(
            RelPath::parse("SKILL.md").expect("SKILL.md is a valid path"),
            skill_md.into_bytes(),
        )];

        if details.files.len() > limits.entries {
            return Err(ApiError::Other(anyhow!(
                "`{slug}` lists more than {} files",
                limits.entries
            )));
        }
        let mut total = 0u64;
        for f in details.files {
            let rel = RelPath::parse(&f.path)
                .map_err(|e| ApiError::Other(anyhow!("the server listed an {e}")))?;
            if rel.as_str() == "SKILL.md" {
                continue; // rebuilt above
            }
            if rel
                .components()
                .any(|c| c.eq_ignore_ascii_case(crate::skills_dir::RECEIPT))
            {
                return Err(ApiError::Other(anyhow!(
                    "the server listed {}, a name reserved for asp's install receipt",
                    crate::skills_dir::RECEIPT
                )));
            }
            let res = self
                .send(
                    self.req(reqwest::Method::GET, "/v1/skills/content")
                        .query(&[("skill", slug.as_str()), ("path", rel.as_str())]),
                )
                .await?;
            let status = res.status();
            if !status.is_success() {
                return Err(ApiError::Other(anyhow!(
                    "`{}` would not serve `{rel}` from `{slug}` ({status}). kungfu serves skill \
                     files as text, so a skill with a binary file cannot be installed through \
                     it; nothing was installed.",
                    self.name
                )));
            }
            let body = read_capped(res, limits.entry, "file")
                .await
                .map_err(|e| ApiError::Other(e.context(format!("reading `{rel}`"))))?;
            total += body.len() as u64;
            if total > limits.expanded {
                return Err(ApiError::Other(anyhow!(
                    "`{slug}` is larger than {} MiB",
                    limits.expanded / 1024 / 1024
                )));
            }
            out.push((rel, body));
        }
        Ok(out)
    }

    /// Fetch a bundle from a (presigned) URL, at most `cap` bytes.
    ///
    /// Deliberately does **not** attach a credential: the URL carries its own
    /// grant, and sending ours to whatever host the API named would leak it if
    /// that host were ever wrong. Reports status codes, never the URL.
    pub async fn fetch_bundle(&self, url: &str, cap: u64) -> Result<Vec<u8>> {
        transport::check_url(url, "bundle URL")?;
        let res = transport::storage_client(STORAGE_TIMEOUT)?
            .get(url)
            .send()
            .await
            .map_err(|e| transport::storage_error("could not reach the bundle store", e))?;
        let status = res.status();
        if !status.is_success() {
            let hint = if status.as_u16() == 404 {
                " — this skill has no packaged bundle yet"
            } else {
                ""
            };
            bail!("the bundle store returned {status}{hint}");
        }
        read_capped(res, cap, "bundle").await
    }

    // -- device login ----------------------------------------------------

    pub async fn device_start(&self) -> Result<DeviceStart> {
        let res = self
            .http
            .post(format!("{}/v1/auth/device/start", self.core.url))
            .send()
            .await
            .context("start device login")?;
        if !res.status().is_success() {
            bail!("the server refused to start a login ({})", res.status());
        }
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
            410 => Err(anyhow!("that sign-in expired — run `asp login` again")),
            s => Err(anyhow!("unexpected {s} while waiting for approval")),
        }
    }
}

/// Read a response body, failing as soon as it exceeds `cap` bytes. Errors
/// never include the URL.
async fn read_capped(mut res: reqwest::Response, cap: u64, what: &str) -> Result<Vec<u8>> {
    let too_big = || {
        anyhow!(
            "the {what} is larger than {} MiB; refusing it",
            cap / 1024 / 1024
        )
    };
    if res.content_length().is_some_and(|n| n > cap) {
        return Err(too_big());
    }
    let mut out = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|e| transport::storage_error(&format!("reading the {what} failed"), e))?
    {
        if out.len() as u64 + chunk.len() as u64 > cap {
            return Err(too_big());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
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

    fn skill(json: &str) -> Skill {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn free_skills_say_free_rather_than_zero_dollars() {
        let mut s = skill(r#"{"slug":"x","name":"X","price_cents":0}"#);
        assert_eq!(s.price(), "free");
        s.price_cents = 9900;
        assert_eq!(s.price(), "$99.00");
        s.price_cents = 1499;
        assert_eq!(s.price(), "$14.99");
    }

    #[test]
    fn a_zero_quality_score_means_not_scored_yet() {
        assert_eq!(
            skill(r#"{"slug":"x","name":"x","quality":0}"#).quality,
            None
        );
        assert_eq!(skill(r#"{"slug":"x","name":"x"}"#).quality, None);
        assert_eq!(
            skill(r#"{"slug":"x","name":"x","quality":null}"#).quality,
            None
        );
        assert_eq!(
            skill(r#"{"slug":"x","name":"x","quality":87}"#).quality,
            Some(87)
        );
        let out = serde_json::to_value(skill(r#"{"slug":"x","name":"x","quality":0}"#)).unwrap();
        assert!(out["quality"].is_null());
    }
}
