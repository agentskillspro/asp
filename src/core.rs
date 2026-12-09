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
//! ## Why credentials are per-core
//!
//! The two backends authenticate differently — ASP takes
//! `Authorization: Bearer aspk_…`, a kungfu server takes `X-API-Key`. Storing
//! the credential on the profile rather than globally is what stops a
//! marketplace token being sent to an internal host. That failure would be
//! silent and would leave a live credential in somebody else's request logs.

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// The built-in cloud profile name.
pub const CLOUD: &str = "cloud";

/// What kind of server a core is, which decides how to authenticate and which
/// paths to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// `api.agentskillspro.com` — the marketplace.
    ///
    /// Stored as `agentskillspro`. Configs written before the rename say
    /// `claude-skill-pro` (the old variant's kebab-case name); those must keep
    /// parsing or every existing profile would be unreadable.
    #[default]
    #[serde(rename = "agentskillspro")]
    #[serde(alias = "claude-skill-pro")] // legacy: pre-rename serialized kind
    #[serde(alias = "claudeskillspro")] // legacy: old display spelling
    AgentSkillsPro,
    /// A self-hosted kungfu server.
    Kungfu,
}

impl Kind {
    /// The capabilities a core of this kind has when it is too old to answer
    /// `/v1/capabilities`.
    ///
    /// A CLI that only worked against servers upgraded in lockstep with it would
    /// be useless the day it shipped, so an unknown-but-identifiable server gets
    /// the capability set its kind is known to have.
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
    /// `aspk_` machine key, for an AgentSkillsPro core. legacy: a `cspk_` key
    /// issued before the rename is stored and sent the same way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// `X-API-Key` value, for a kungfu core.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Workspace this core's credential acts in. Cached for offline `whoami`;
    /// the server is always the authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Capabilities as last probed, and when. Cached so every command does not
    /// pay a round trip before doing its actual work.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<Capability>,
    /// Unix seconds of the last successful probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probed_at: Option<u64>,
}

impl Core {
    /// The default cloud core, used when nothing has been configured.
    pub fn cloud() -> Self {
        Self {
            url: crate::config::api_url(),
            kind: Kind::AgentSkillsPro,
            token: None,
            api_key: None,
            workspace_id: None,
            capabilities: Vec::new(),
            probed_at: None,
        }
    }

    /// Whether the cached probe is still worth believing.
    ///
    /// An hour: long enough that a session of commands pays one round trip,
    /// short enough that upgrading a server is noticed without anyone having to
    /// know a cache exists.
    fn probe_is_fresh(&self) -> bool {
        const TTL_SECS: u64 = 3600;
        match self.probed_at {
            Some(t) => now_secs().saturating_sub(t) < TTL_SECS,
            None => false,
        }
    }

    /// Apply this core's credential to a request.
    ///
    /// The single place a credential meets a request, so "a cloud token can
    /// never go to an on-prem host" is enforced by construction rather than by
    /// remembering.
    pub fn authorize(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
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
        match self.kind {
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

/// All configured cores, plus which one is selected.
#[derive(Debug, Default, Serialize, Deserialize)]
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
    #[serde(default)]
    version: Option<String>,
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

/// Ask a core what it can do, using the cache when it is fresh.
///
/// Returns the core with `capabilities` and `probed_at` filled in. Callers
/// persist it if they want the cache to survive.
pub async fn probe(http: &reqwest::Client, mut core: Core) -> Result<Core> {
    if core.probe_is_fresh() && !core.capabilities.is_empty() {
        return Ok(core);
    }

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
                let _ = body.version;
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
        Ok(res) => bail!(
            "{} answered {} — is that an AgentSkillsPro or kungfu server?",
            core.url,
            res.status()
        ),
        Err(e) => bail!("cannot reach {}: {e}", core.url),
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cloud_token_is_never_sent_to_a_kungfu_core() {
        // The mistake this guards against is silent: it would put a live
        // marketplace credential into somebody else's on-prem request log.
        let core = Core {
            url: "http://internal".into(),
            kind: Kind::Kungfu,
            token: Some("aspk_secret".into()),
            api_key: None,
            workspace_id: None,
            capabilities: vec![],
            probed_at: None,
        };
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
        let core = Core {
            url: "https://api.agentskillspro.com".into(),
            kind: Kind::AgentSkillsPro,
            token: None,
            api_key: Some("kungfu_secret".into()),
            workspace_id: None,
            capabilities: vec![],
            probed_at: None,
        };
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

        let cloud = Core {
            token: Some("aspk_t".into()),
            ..Core::cloud()
        };
        let req = cloud.authorize(client.get("http://x")).build().unwrap();
        assert_eq!(req.headers()["authorization"], "Bearer aspk_t");

        let kf = Core {
            kind: Kind::Kungfu,
            api_key: Some("k".into()),
            ..Core::cloud()
        };
        let req = kf.authorize(client.get("http://x")).build().unwrap();
        assert_eq!(req.headers()["x-api-key"], "k");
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
            Core {
                url: "http://work".into(),
                ..Core::cloud()
            },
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
    fn a_profile_written_before_the_rename_still_parses() {
        // legacy: what the CLI wrote while the variant was `ClaudeSkillPro`.
        for old in ["claude-skill-pro", "claudeskillspro"] {
            let raw = format!("url = \"https://api.example\"\nkind = \"{old}\"\n");
            let core: Core = toml::from_str(&raw).unwrap();
            assert_eq!(core.kind, Kind::AgentSkillsPro, "kind = {old}");
        }
        let core: Core = toml::from_str("url = \"x\"\nkind = \"kungfu\"\n").unwrap();
        assert_eq!(core.kind, Kind::Kungfu);
    }

    #[test]
    fn a_token_issued_before_the_rename_is_still_sent() {
        // legacy: servers still resolve `cspk_` keys, so the CLI must not
        // filter on the prefix.
        let client = reqwest::Client::new();
        for token in ["aspk_new", "cspk_old"] {
            let core = Core {
                token: Some(token.into()),
                ..Core::cloud()
            };
            assert!(core.is_authenticated());
            let req = core.authorize(client.get("http://x")).build().unwrap();
            assert_eq!(req.headers()["authorization"], format!("Bearer {token}"));
        }
    }
}
