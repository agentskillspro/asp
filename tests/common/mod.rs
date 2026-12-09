//! Shared harness for the public integration suite.
//!
//! Every test drives the real `asp` binary against a mock HTTP server
//! (wiremock, bound to 127.0.0.1) with its own HOME, config directory and
//! skills directory — nothing private, nothing on the network, nothing shared
//! between tests.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// An isolated world for one test.
pub struct Env {
    pub tmp: tempfile::TempDir,
    /// `ASP_API_URL` for the default cloud core, when set.
    pub api_url: Option<String>,
}

/// The result of one `asp` run.
pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    pub fn all(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

impl std::fmt::Debug for Run {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "exit {}\n--- stdout\n{}\n--- stderr\n{}",
            self.code, self.stdout, self.stderr
        )
    }
}

impl Env {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        for d in ["home", "config", "skills", "work"] {
            std::fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        Self { tmp, api_url: None }
    }

    pub fn with_api(url: &str) -> Self {
        let mut e = Self::new();
        e.api_url = Some(url.to_string());
        e
    }

    pub fn root(&self) -> &Path {
        self.tmp.path()
    }

    pub fn skills(&self) -> PathBuf {
        self.root().join("skills")
    }

    pub fn work(&self) -> PathBuf {
        self.root().join("work")
    }

    /// Where `asp` keeps its config under this HOME / XDG_CONFIG_HOME.
    pub fn config_path(&self) -> PathBuf {
        let base = if cfg!(target_os = "macos") {
            self.root().join("home/Library/Application Support")
        } else {
            self.root().join("config")
        };
        base.join("agentskillspro").join("config.toml")
    }

    pub fn write_config(&self, toml: &str) {
        let p = self.config_path();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, toml).unwrap();
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_asp"));
        c.args(args)
            .current_dir(self.work())
            .env("HOME", self.root().join("home"))
            .env("XDG_CONFIG_HOME", self.root().join("config"))
            .env("CLAUDE_SKILLS_DIR", self.skills())
            .env_remove("ASP_CORE")
            .env_remove("ASP_API_KEY")
            .env_remove("ASP_API_URL");
        if let Some(u) = &self.api_url {
            c.env("ASP_API_URL", u);
        }
        c
    }

    pub fn asp(&self, args: &[&str]) -> Run {
        run(self.command(args).output().unwrap())
    }

    /// Every entry in the skills directory other than lock files.
    pub fn skills_entries(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.skills())
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| !n.ends_with("~lock"))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    /// A skill directory under `work/`.
    pub fn skill_dir(&self, dir: &str, name: &str, description: &str, version: &str) -> PathBuf {
        let d = self.work().join(dir);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: {description}\nversion: {version}\n---\n\n# {name}\n\nFollow the steps.\n"
            ),
        )
        .unwrap();
        d
    }
}

pub fn run(out: Output) -> Run {
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

// -------------------------------------------------------------- bundles

/// One tar entry with its header written by hand, the way an attacker would:
/// the `tar` crate refuses to *write* `..` paths and link entries.
pub fn raw_entry(name: &str, kind: u8, link: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = raw_header(name, kind, link, payload.len() as u64);
    out.extend_from_slice(payload);
    out.resize(out.len().div_ceil(512) * 512, 0);
    out
}

pub fn raw_header(name: &str, kind: u8, link: &str, size: u64) -> Vec<u8> {
    let mut header = [0u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..107].copy_from_slice(b"0000644");
    header[108..115].copy_from_slice(b"0000000");
    header[116..123].copy_from_slice(b"0000000");
    header[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    header[136..147].copy_from_slice(b"00000000000");
    header[156] = kind;
    header[157..157 + link.len()].copy_from_slice(link.as_bytes());
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    header[148..156].fill(b' ');
    let sum: u32 = header.iter().map(|&b| b as u32).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    header.to_vec()
}

pub fn file(name: &str, body: &str) -> Vec<u8> {
    raw_entry(name, b'0', "", body.as_bytes())
}

pub fn skill_md(name: &str) -> Vec<u8> {
    file(
        "SKILL.md",
        &format!(
            "---\nname: {name}\ndescription: A skill used by the integration tests.\n---\n\nbody\n"
        ),
    )
}

/// A `.tar.zst` of raw entries.
pub fn bundle(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut tar: Vec<u8> = entries.concat();
    tar.extend_from_slice(&[0u8; 1024]);
    zstd::stream::encode_all(&tar[..], 3).unwrap()
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// List and read a `.tar.zst`.
pub fn unpack_names(bytes: &[u8]) -> Vec<String> {
    let tar = zstd::stream::decode_all(bytes).unwrap();
    let mut a = tar::Archive::new(&tar[..]);
    a.entries()
        .unwrap()
        .map(|e| e.unwrap().path().unwrap().to_string_lossy().to_string())
        .collect()
}

// -------------------------------------------------------------- signing

pub fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

pub fn sign(k: &SigningKey, slug: &str, version: &str, sha: &str) -> String {
    let msg = format!("asp-bundle-v1\n{slug}\n{version}\n{sha}");
    B64.encode(k.sign(msg.as_bytes()).to_bytes())
}

pub fn key_doc(keys: &[(&str, &SigningKey)]) -> Value {
    json!({
        "keys": keys.iter().map(|(id, k)| json!({
            "key_id": id,
            "alg": "ed25519",
            "public_key": B64.encode(k.verifying_key().as_bytes()),
            "status": "current",
        })).collect::<Vec<_>>()
    })
}

// -------------------------------------------------------------- mock cores

pub async fn get_json(server: &MockServer, p: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(p))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

/// The parts of an AgentSkillsPro API every cloud test needs.
pub async fn cloud_core(server: &MockServer, keys: Value) {
    get_json(
        server,
        "/v1/capabilities",
        json!({"core": "agentskillspro", "capabilities": ["search", "install", "publish", "purchase"]}),
    )
    .await;
    get_json(server, "/.well-known/asp-pubkey.json", keys).await;
}

pub fn listing(slug: &str, version: &str) -> Value {
    json!({
        "slug": slug, "name": slug, "description": "A skill used by the integration tests.",
        "price_cents": 0, "version": version, "verified": false, "quality": 0,
    })
}

/// Serve `slug` at `version`: listing, download pointing at `storage`, and
/// the bytes there. `extra` is merged into the download JSON (sha256,
/// signature, key_id…).
pub async fn serve_skill(
    api: &MockServer,
    storage: &MockServer,
    slug: &str,
    version: &str,
    bytes: Vec<u8>,
    extra: Value,
) {
    get_json(api, &format!("/v1/skills/{slug}"), listing(slug, version)).await;
    let mut dl = json!({
        "slug": slug,
        "version": version,
        "bundle_url": format!("{}/bundles/{slug}.tar.zst?X-Amz-Signature=presigned", storage.uri()),
    });
    for (k, v) in extra.as_object().unwrap() {
        dl[k] = v.clone();
    }
    get_json(api, &format!("/v1/skills/{slug}/download"), dl).await;
    Mock::given(method("GET"))
        .and(path(format!("/bundles/{slug}.tar.zst")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
        .mount(storage)
        .await;
}

/// A cloud profile holding a token for `uri`.
pub fn cloud_profile(uri: &str) -> String {
    format!(
        "[profiles.cloud]\nurl = \"{uri}\"\nkind = \"agentskillspro\"\ntoken = \"aspk_test_secret\"\ncredential_origin = \"{uri}\"\n"
    )
}

/// A kungfu profile, already probed, holding an API key for `uri`.
pub fn kungfu_profile(name: &str, uri: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    format!(
        "[profiles.{name}]\nurl = \"{uri}\"\nkind = \"kungfu\"\napi_key = \"kf_test_secret\"\ncredential_origin = \"{uri}\"\ncapabilities = [\"search\", \"install\", \"publish\", \"execute\"]\nprobed_at = {now}\n"
    )
}
