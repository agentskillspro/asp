//! Cores — the thing the CLI talks to.
//!
//! One client, two backends:
//!
//! - **cloud** — `api.agentskillspro.com`, the public marketplace.
//! - **on-prem** — a self-hosted kungfu server, for orgs whose skills never
//!   leave their network.
//!
//! Same commands, same output. An enterprise can evaluate on the public
//! marketplace and move to on-prem without relearning anything or rewriting a
//! script, which is the whole reason this abstraction exists rather than two
//! separate tools.
//!
//! ## Why named profiles
//!
//! Anyone running on-prem almost certainly also has a cloud account. A single
//! `--core <url>` would mean retyping a hostname on every command, and the first
//! time somebody gets it wrong they publish an internal skill to the public
//! marketplace. Naming them makes the choice explicit and hard to fumble.
//!
//! ## Why credentials are per-core, and bound to an origin
//!
//! The two backends authenticate differently — ASP takes
//! `Authorization: Bearer aspk_…`, a kungfu server takes `X-API-Key`. A
//! credential is stored on the profile it was issued for, together with the
//! origin (`scheme://host:port`) it was issued by, and is only ever attached to
//! a request when the profile's URL still has that origin. Re-adding a profile
//! replaces its credential; a hand-edited URL simply stops it being sent. A
//! marketplace token therefore cannot reach an internal host, and a stored
//! production token cannot follow a profile that was re-pointed elsewhere.

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::signing::PublishedKey;
use crate::transport;

/// The built-in cloud profile name.
pub const CLOUD: &str = "cloud";

/// How long a probe (capabilities) or a fetched signing-key set is believed.
///
/// An hour: long enough that a session of commands pays one round trip, short
/// enough that upgrading a server or rotating a key is noticed without anyone
/// having to know a cache exists.
pub const CACHE_TTL_SECS: u64 = 3600;

/// What kind of server a core is, which decides how to authenticate and which
/// paths to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// `api.agentskillspro.com` — the marketplace.
    ///
    /// Stored as `agentskillspro`.
    #[default]
    #[serde(rename = "agentskillspro")]
    AgentSkillsPro,
    /// A self-hosted kungfu server.
    Kungfu,
}

impl Kind {
    /// What to tell someone whose credential this kind of core refused.
    pub fn unauthorized_hint(self) -> &'static str {
        match self {
            Kind::AgentSkillsPro => "not signed in — run `asp login`",
            Kind::Kungfu => {
                "the kungfu server refused the API key — re-add the core with the right one: \
                 `asp core add <name> <url> --api-key ...`"
            }
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::AgentSkillsPro => "agentskillspro",
            Kind::Kungfu => "kungfu",
        }
    }

    /// The capabilities a core of this kind has when it is too old to answer
    /// `/v1/capabilities`.
    ///
    /// A CLI that only worked against servers upgraded in lockstep with it would
    /// be useless the day it shipped, so an unknown-but-identifiable server gets
    /// the capability set its kind is known to have.
    fn assumed(self) -> Vec<Capability> {
        use Capability::*;
        match self {
            Kind::AgentSkillsPro => vec![Search, Install, Publish, Purchase, Rate],
            Kind::Kungfu => vec![Search, Install, Publish, Execute],
        }
    }
}

/// Something a core can do. Unknown strings from a newer server are ignored
/// rather than rejected — forwards compatibility costs nothing here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Capability {
    Search,
    Install,
    Publish,
    /// Buying. Cloud only — there is nothing to purchase on a server you own.
    Purchase,
    Rate,
    /// Running a skill in a sandbox. On-prem only; the ASP API deliberately has
    /// no execute endpoint.
    Execute,
}

impl Capability {
    pub fn name(self) -> &'static str {
        match self {
            Capability::Search => "search",
            Capability::Install => "install",
            Capability::Publish => "publish",
            Capability::Purchase => "purchase",
            Capability::Rate => "rate",
            Capability::Execute => "execute",
        }
    }

    /// What to tell someone whose core cannot do this.
    ///
    /// Naming the fix matters more than naming the failure: "unsupported" leaves
    /// the user guessing whether they typed something wrong.
    pub fn unsupported_hint(self) -> &'static str {
        match self {
            Capability::Execute => {
                "this core does not execute skills — point --core at a kungfu server"
            }
            Capability::Purchase => "this core has no marketplace to buy from — use --core cloud",
            _ => "this core does not support that command",
        }
    }
}

/// One configured backend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Core {
    /// Base URL, no trailing slash.
    pub url: String,
    /// What kind of server it is.
    #[serde(default)]
    pub kind: Kind,
    /// `aspk_` machine key, for an AgentSkillsPro core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// `X-API-Key` value, for a kungfu core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// The origin the credential above was issued by. It is sent only while
    /// `url` has this origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_origin: Option<String>,
    /// Workspace this core's credential acts in. Cached for offline `whoami`;
    /// the server is always the authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Capabilities as last probed, and when. Cached so every command does not
    /// pay a round trip before doing its actual work.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<Capability>,
    /// Unix seconds of the last successful probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probed_at: Option<u64>,
    /// Bundle-signing keys the core published, as last fetched. `Some(vec![])`
    /// means "this core does not sign".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_keys: Option<Vec<PublishedKey>>,
    /// Unix seconds of the last key fetch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys_fetched_at: Option<u64>,
}

impl Core {
    /// The default cloud core, used when nothing has been configured.
    pub fn cloud() -> Self {
        Self::at(crate::config::api_url(), Kind::AgentSkillsPro)
    }

    /// A core at `url` with no credential and nothing cached.
    pub fn at(url: String, kind: Kind) -> Self {
        Self {
            url,
            kind,
            token: None,
            api_key: None,
            credential_origin: None,
            workspace_id: None,
            capabilities: Vec::new(),
            probed_at: None,
            signing_keys: None,
            keys_fetched_at: None,
        }
    }

    pub fn origin(&self) -> Option<String> {
        transport::origin(&self.url)
    }

    /// Store an `aspk_` token, bound to this core's current origin.
    pub fn set_token(&mut self, token: String, workspace_id: Option<String>) {
        self.token = Some(token);
        self.api_key = None;
        self.workspace_id = workspace_id;
        self.credential_origin = self.origin();
    }

    /// Store a kungfu API key, bound to this core's current origin.
    pub fn set_api_key(&mut self, key: String) {
        self.api_key = Some(key);
        self.token = None;
        self.credential_origin = self.origin();
    }

    pub fn clear_credentials(&mut self) {
        self.token = None;
        self.api_key = None;
        self.workspace_id = None;
        self.credential_origin = None;
    }

    /// Whether the stored credential was issued by the origin `url` names now.
    fn credential_bound_here(&self) -> bool {
        self.credential_origin.is_some() && self.credential_origin == self.origin()
    }

    /// The credential stored but not sent because the URL moved, if any.
    pub fn has_stale_credential(&self) -> bool {
        (self.token.is_some() || self.api_key.is_some()) && !self.credential_bound_here()
    }

    /// Whether the cached probe is still worth believing.
    pub fn probe_is_fresh(&self) -> bool {
        !self.capabilities.is_empty() && fresh(self.probed_at)
    }

    /// Whether the cached signing keys are still worth believing.
    pub fn keys_are_fresh(&self) -> bool {
        self.signing_keys.is_some() && fresh(self.keys_fetched_at)
    }

    /// Apply this core's credential to a request.
    ///
    /// The single place a credential meets a request, so "a cloud token can
    /// never go to an on-prem host" and "a token only goes to the origin that
    /// issued it" are enforced by construction rather than by remembering.
    pub fn authorize(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if !self.credential_bound_here() {
            return req;
        }
        match self.kind {
            Kind::AgentSkillsPro => match &self.token {
                Some(t) => req.bearer_auth(t),
                None => req,
            },
            Kind::Kungfu => match &self.api_key {
                Some(k) => req.header("X-API-Key", k),
                None => req,
            },
        }
    }

    pub fn is_authenticated(&self) -> bool {
        self.credential_bound_here()
            && match self.kind {
                Kind::AgentSkillsPro => self.token.is_some(),
                Kind::Kungfu => self.api_key.is_some(),
            }
    }

    pub fn supports(&self, cap: Capability) -> bool {
        self.capabilities.contains(&cap)
    }

    /// Fail with an explanation if this core cannot do `cap`.
    pub fn require(&self, cap: Capability) -> Result<()> {
        if self.supports(cap) {
            return Ok(());
        }
        bail!("{}", cap.unsupported_hint())
    }
}

fn fresh(at: Option<u64>) -> bool {
    match at {
        Some(t) => now_secs().saturating_sub(t) < CACHE_TTL_SECS,
        None => false,
    }
}

/// All configured cores, plus which one is selected.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Cores {
    /// Profile name currently in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, Core>,
}

impl Cores {
    /// Resolve the core to use: an explicit `--core`, else the selected one,
    /// else cloud.
    pub fn resolve(&self, explicit: Option<&str>) -> Result<(String, Core)> {
        if let Some(name) = explicit {
            let core = self
                .profiles
                .get(name)
                .cloned()
                .or_else(|| (name == CLOUD).then(Core::cloud))
                .with_context(|| format!("no core called `{name}` — see `asp core list`"))?;
            return Ok((name.to_string(), core));
        }
        if let Some(name) = &self.current {
            if let Some(core) = self.profiles.get(name) {
                return Ok((name.clone(), core.clone()));
            }
            // The selected profile was removed. Say so rather than silently
            // falling back to cloud, which could publish somewhere unintended.
            bail!("the selected core `{name}` no longer exists — run `asp core use <name>`");
        }
        Ok((
            CLOUD.to_string(),
            self.profiles
                .get(CLOUD)
                .cloned()
                .unwrap_or_else(Core::cloud),
        ))
    }
}

/// What `GET /v1/capabilities` returns.
#[derive(Debug, Deserialize)]
struct CapabilitiesResponse {
    #[serde(default)]
    core: Option<String>,
    /// Unknown values are skipped rather than failing the whole probe, so a
    /// newer server does not break an older CLI.
    #[serde(default, deserialize_with = "lenient_capabilities")]
    capabilities: Vec<Capability>,
}

fn lenient_capabilities<'de, D>(d: D) -> Result<Vec<Capability>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Vec<serde_json::Value> = Vec::deserialize(d)?;
    Ok(raw
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

/// The shape kungfu's older `/health` returns. ASP's returns an empty 200, so
/// the presence of these fields identifies the server.
#[derive(Debug, Deserialize)]
struct KungfuHealth {
    #[allow(dead_code)]
    status: String,
    #[allow(dead_code)]
    version: String,
}

/// Ask a core what it can do. With `force`, always contacts it (`doctor`'s
/// health check); otherwise a fresh cache is returned as is.
///
/// `http` must be the no-redirect API client: a probe is a request to a core.
/// Returns the core with `capabilities` and `probed_at` filled in. Callers
/// persist it if they want the cache to survive.
pub async fn probe(http: &reqwest::Client, mut core: Core, force: bool) -> Result<Core> {
    if !force && core.probe_is_fresh() {
        return Ok(core);
    }
    transport::check_url(&core.url, "core URL")?;

    let res = http
        .get(format!("{}/v1/capabilities", core.url))
        .send()
        .await;

    if let Ok(res) = res {
        if res.status().is_success() {
            if let Ok(body) = res.json::<CapabilitiesResponse>().await {
                if let Some(name) = body.core.as_deref() {
                    core.kind = match name {
                        "kungfu" => Kind::Kungfu,
                        _ => Kind::AgentSkillsPro,
                    };
                }
                if !body.capabilities.is_empty() {
                    core.capabilities = body.capabilities;
                    core.probed_at = Some(now_secs());
                    return Ok(core);
                }
            }
        }
    }

    // Older server. Identify it by the shape of /health -- kungfu answers
    // {status, version}, ASP answers an empty 200 -- and assume the capability
    // set that kind is known to have.
    let health = http.get(format!("{}/health", core.url)).send().await;
    match health {
        Ok(res) if res.status().is_success() => {
            let is_kungfu = res.json::<KungfuHealth>().await.is_ok();
            core.kind = if is_kungfu {
                Kind::Kungfu
            } else {
                Kind::AgentSkillsPro
            };
            core.capabilities = core.kind.assumed();
            core.probed_at = Some(now_secs());
            Ok(core)
        }
        Ok(res) if res.status().is_redirection() => bail!(
            "{} answered with a redirect, which asp does not follow when talking to a \
             core — use the final URL (https://…) instead",
            core.url
        ),
        Ok(res) => bail!(
            "{} answered {} — is that an AgentSkillsPro or kungfu server?",
            core.url,
            res.status()
        ),
        Err(e) => bail!("cannot reach {}: {}", core.url, e.without_url()),
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_token(url: &str, kind: Kind) -> Core {
        let mut c = Core::at(url.into(), kind);
        c.set_token("aspk_secret".into(), None);
        c
    }

    #[test]
    fn a_cloud_token_is_never_sent_to_a_kungfu_core() {
        // The mistake this guards against is silent: it would put a live
        // marketplace credential into somebody else's on-prem request log.
        let core = with_token("http://internal", Kind::Kungfu);
        let client = reqwest::Client::new();
        let req = core
            .authorize(client.get("http://internal/v1/skills"))
            .build()
            .unwrap();
        assert!(req.headers().get("authorization").is_none());
        assert!(req.headers().get("x-api-key").is_none());
    }

    #[test]
    fn a_kungfu_key_is_never_sent_to_the_cloud() {
        let mut core = Core::at(
            "https://api.agentskillspro.com".into(),
            Kind::AgentSkillsPro,
        );
        core.set_api_key("kungfu_secret".into());
        let client = reqwest::Client::new();
        let req = core
            .authorize(client.get("https://api.agentskillspro.com/v1/skills"))
            .build()
            .unwrap();
        assert!(req.headers().get("x-api-key").is_none());
        assert!(req.headers().get("authorization").is_none());
    }

    #[test]
    fn each_kind_sends_its_own_credential() {
        let client = reqwest::Client::new();

        let cloud = with_token("https://x", Kind::AgentSkillsPro);
        let req = cloud.authorize(client.get("https://x")).build().unwrap();
        assert_eq!(req.headers()["authorization"], "Bearer aspk_secret");

        let mut kf = Core::at("https://x".into(), Kind::Kungfu);
        kf.set_api_key("k".into());
        let req = kf.authorize(client.get("https://x")).build().unwrap();
        assert_eq!(req.headers()["x-api-key"], "k");
    }

    #[test]
    fn a_credential_does_not_follow_a_repointed_url() {
        let mut core = with_token("https://api.agentskillspro.com", Kind::AgentSkillsPro);
        assert!(core.is_authenticated());
        core.url = "https://evil.example".into();
        assert!(!core.is_authenticated());
        assert!(core.has_stale_credential());
        let req = core
            .authorize(reqwest::Client::new().get("https://evil.example"))
            .build()
            .unwrap();
        assert!(req.headers().get("authorization").is_none());
    }

    #[test]
    fn an_unsupported_capability_names_the_fix() {
        let core = Core::cloud();
        let err = core.require(Capability::Execute).unwrap_err().to_string();
        assert!(
            err.contains("kungfu"),
            "should point at the fix, got: {err}"
        );
    }

    #[test]
    fn a_removed_selected_core_is_an_error_not_a_silent_fallback() {
        // Falling back to cloud here could publish an internal skill publicly.
        let cores = Cores {
            current: Some("work".into()),
            profiles: BTreeMap::new(),
        };
        assert!(cores.resolve(None).is_err());
    }

    #[test]
    fn resolve_prefers_the_explicit_flag() {
        let mut profiles = BTreeMap::new();
        profiles.insert(
            "work".to_string(),
            Core::at("http://work".into(), Kind::Kungfu),
        );
        let cores = Cores {
            current: Some(CLOUD.into()),
            profiles,
        };
        // `current` points at a missing profile, but --core wins before that is
        // consulted.
        let (name, core) = cores.resolve(Some("work")).unwrap();
        assert_eq!(name, "work");
        assert_eq!(core.url, "http://work");
    }

    #[test]
    fn unknown_capabilities_from_a_newer_server_are_ignored() {
        let json = r#"{"core":"kungfu","capabilities":["search","teleport","execute"]}"#;
        let parsed: CapabilitiesResponse = serde_json::from_str(json).unwrap();
        assert_eq!(
            parsed.capabilities,
            vec![Capability::Search, Capability::Execute]
        );
    }

    #[test]
    fn a_stale_probe_is_not_believed() {
        let mut core = Core::cloud();
        core.capabilities = vec![Capability::Search];
        core.probed_at = Some(now_secs() - 7200);
        assert!(!core.probe_is_fresh());
        core.probed_at = Some(now_secs());
        assert!(core.probe_is_fresh());
        core.capabilities.clear();
        assert!(!core.probe_is_fresh(), "an empty probe is never fresh");
    }

    #[test]
    fn the_cloud_kind_is_stored_as_agentskillspro() {
        #[derive(Serialize)]
        struct W {
            kind: Kind,
        }
        let out = toml::to_string(&W {
            kind: Kind::AgentSkillsPro,
        })
        .unwrap();
        assert_eq!(out.trim(), r#"kind = "agentskillspro""#);
    }

    #[test]
    fn stored_kinds_parse() {
        let core: Core = toml::from_str("url = \"x\"\nkind = \"agentskillspro\"\n").unwrap();
        assert_eq!(core.kind, Kind::AgentSkillsPro);
        let core: Core = toml::from_str("url = \"x\"\nkind = \"kungfu\"\n").unwrap();
        assert_eq!(core.kind, Kind::Kungfu);
    }
}
