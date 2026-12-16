//! Exit codes, JSON output, config handling and display — what scripts and
//! people rely on.

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn one_json_document(stdout: &str) -> Value {
    // Parsing the whole of stdout as one value fails on a second document or
    // any stray text.
    serde_json::from_str(stdout)
        .unwrap_or_else(|e| panic!("not one JSON document ({e}):\n{stdout}"))
}

#[test]
fn test_json_is_one_document_offline() {
    let env = Env::new();
    let dir = env.skill_dir(
        "t",
        "T",
        "Turns meeting notes into a list of decisions.",
        "1.0.0",
    );
    let r = env.asp(&["test", dir.to_str().unwrap(), "--json"]);
    assert_eq!(r.code, 0, "{r:?}");
    let v = one_json_document(&r.stdout);
    assert_eq!(v["structurally_ok"], true);
    assert_eq!(v["scan"], "Clean");
    assert!(v["execution"].is_null());
}

#[tokio::test]
async fn test_json_with_input_is_one_document_and_says_what_ran() {
    let kf = MockServer::start().await;
    get_json(
        &kf,
        "/v1/skills",
        json!([{"name": "echo-notes", "version": "2.0.0"}]),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/v1/skills/execute"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"status": "ok", "output": "hi"})),
        )
        .mount(&kf)
        .await;
    let env = Env::new();
    env.write_config(&kungfu_profile("kf", &kf.uri()));
    let dir = env.skill_dir(
        "e",
        "Echo Notes",
        "Echoes the notes it is given back to the user.",
        "1.0.0",
    );

    let r = env.asp(&[
        "--core",
        "kf",
        "test",
        dir.to_str().unwrap(),
        "--input",
        "{}",
        "--json",
    ]);
    assert_eq!(r.code, 0, "{r:?}");
    let v = one_json_document(&r.stdout);
    let e = &v["execution"];
    assert_eq!(
        e["skill"], "echo-notes",
        "the slug publish would use, not the name"
    );
    assert_eq!(e["core"], "kf");
    assert_eq!(e["result"]["output"], "hi");
    assert_eq!(e["version_matches_local"], false);
    assert!(r.stderr.contains("core's copy"), "{r:?}");
    let sent: Value = kf
        .received_requests()
        .await
        .unwrap()
        .iter()
        .find(|q| q.url.path() == "/v1/skills/execute")
        .unwrap()
        .body_json()
        .unwrap();
    assert_eq!(sent["skill_name"], "echo-notes");
}

#[tokio::test]
async fn install_and_manage_a_codex_skill() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    let bytes = bundle(&[skill_md("notes")]);
    serve_skill(
        &api,
        &storage,
        "notes",
        "1.0.0",
        bytes.clone(),
        json!({"sha256": sha256(&bytes)}),
    )
    .await;

    let env = Env::with_api(&api.uri());
    let project = env.work().join(".agents/skills");
    std::fs::create_dir_all(project.join("handwritten")).unwrap();
    env.write_config("agent = \"codex\"\n");
    let asp = |args: &[&str]| {
        let r = run(env
            .command(args)
            .env_remove("CLAUDE_SKILLS_DIR")
            .output()
            .unwrap());
        assert_eq!(r.code, 0, "{args:?}: {r:?}");
        r.stdout
    };

    asp(&["install", "notes", "--agent", "codex"]);
    assert!(project.join("notes/SKILL.md").is_file());
    let list = one_json_document(&asp(&["list", "--json"]));
    assert_eq!(list["installed"][0]["slug"], "notes");
    assert!(asp(&["upgrade", "--agent", "codex"]).contains("up to date"));

    let doctor = one_json_document(&asp(&["doctor", "--json"]));
    assert_eq!(doctor["installed"], 1);
    let dirs = doctor["agent_dirs"].as_array().unwrap();
    let codex = dirs
        .iter()
        .find(|d| d["agent"] == "codex" && d["scope"] == "project")
        .unwrap();
    assert_eq!(codex["exists"], true);
    assert_eq!(codex["installed"], 1);
    for cmd in ["pin", "deps", "unpin", "uninstall"] {
        asp(&[cmd, "notes", "--agent", "codex"]);
    }
    assert!(!project.join("notes").exists());
}

#[test]
fn agent_and_directory_precedence() {
    let env = Env::new();
    env.write_config("agent = \"gemini\"\n");
    for name in [".gemini", ".cursor", ".opencode"] {
        std::fs::create_dir_all(env.work().join(name).join("skills")).unwrap();
    }
    let list = |args: &[&str], agent: Option<&str>, keep_dir: bool| {
        let mut cmd = env.command(&["list", "--json"]);
        if !keep_dir {
            cmd.env_remove("CLAUDE_SKILLS_DIR");
        }
        if let Some(name) = agent {
            cmd.env("ASP_AGENT", name);
        }
        let r = run(cmd.args(args).output().unwrap());
        assert_eq!(r.code, 0, "{r:?}");
        one_json_document(&r.stdout)["dir"].clone()
    };
    let flags = ["--agent", "opencode"];
    assert_eq!(list(&[], None, false), ".gemini/skills");
    assert_eq!(list(&[], Some("cursor"), false), ".cursor/skills");
    assert_eq!(list(&flags, Some("cursor"), false), ".opencode/skills");
    assert_eq!(list(&flags, Some("cursor"), true), json!(env.skills()));
    assert_eq!(list(&["--dir", "custom"], None, true), "custom");
}

#[tokio::test]
async fn upgrade_exits_non_zero_when_an_upgrade_fails() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    let v1 = bundle(&[skill_md("up")]);
    serve_skill(
        &api,
        &storage,
        "up",
        "1.0.0",
        v1.clone(),
        json!({"sha256": sha256(&v1)}),
    )
    .await;
    let env = Env::with_api(&api.uri());
    assert_eq!(env.asp(&["install", "up"]).code, 0);

    let r = env.asp(&["upgrade"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("up to date"), "{r:?}");

    // 2.0.0 is listed, but its bundle does not match its checksum.
    api.reset().await;
    storage.reset().await;
    cloud_core(&api, json!({"keys": []})).await;
    serve_skill(
        &api,
        &storage,
        "up",
        "2.0.0",
        bundle(&[skill_md("up")]),
        json!({"sha256": "cd".repeat(32)}),
    )
    .await;
    let r = env.asp(&["upgrade"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.stdout.contains("failed"), "{r:?}");
    assert!(!r.stdout.contains("Everything is up to date"), "{r:?}");

    // And a skill that can no longer be checked is a failure too.
    api.reset().await;
    cloud_core(&api, json!({"keys": []})).await;
    let r = env.asp(&["upgrade"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.stdout.contains("could not check"), "{r:?}");
}

#[tokio::test]
async fn an_unversioned_kungfu_skill_is_up_to_date_with_itself() {
    let kf = MockServer::start().await;
    get_json(
        &kf,
        "/v1/skills",
        json!([{"name": "plain", "description": "d"}]),
    )
    .await;
    get_json(
        &kf,
        "/v1/skills/plain",
        json!({"name": "plain", "description": "d", "instructions": "x", "files": [{"path": "SKILL.md"}]}),
    )
    .await;
    let env = Env::new();
    env.write_config(&kungfu_profile("kf", &kf.uri()));
    let r = env.asp(&["--core", "kf", "install", "plain"]);
    assert_eq!(r.code, 0, "{r:?}");
    let r = env.asp(&["upgrade"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("Everything is up to date"), "{r:?}");
    let r = env.asp(&["--core", "kf", "install", "plain"]);
    assert!(r.stdout.contains("already installed"), "{r:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn config_is_written_0600_atomically() {
    use std::os::unix::fs::PermissionsExt as _;
    let kf = MockServer::start().await;
    get_json(
        &kf,
        "/v1/capabilities",
        json!({"core": "kungfu", "capabilities": ["search", "execute"]}),
    )
    .await;
    let env = Env::new();
    let r = env.asp(&["core", "add", "kf", &kf.uri(), "--api-key", "kf_secret"]);
    assert_eq!(r.code, 0, "{r:?}");
    let p = env.config_path();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&p), 0o600);
    assert_eq!(mode(p.parent().unwrap()), 0o700);
    // Only the config itself: the temporary file was renamed into place.
    let names: Vec<_> = std::fs::read_dir(p.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, ["config.toml"]);
    let text = std::fs::read_to_string(&p).unwrap();
    assert!(text.contains("kf_secret") && text.contains("credential_origin"));

    // `core list --json` never prints it.
    let r = env.asp(&["core", "list", "--json"]);
    assert!(!r.stdout.contains("kf_secret"), "{r:?}");

    // A config someone loosened is tightened again.
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(env.asp(&["core", "list"]).code, 0);
    assert_eq!(mode(&p), 0o600);
}

#[cfg(unix)]
#[test]
fn a_symlinked_config_is_refused_and_its_target_untouched() {
    let env = Env::new();
    let victim = env.root().join("victim");
    std::fs::write(&victim, "precious").unwrap();
    let p = env.config_path();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&victim, &p).unwrap();
    for args in [
        vec!["core", "list"],
        vec!["logout"],
        vec!["core", "use", "cloud"],
    ] {
        let r = env.asp(&args);
        assert_ne!(r.code, 0, "{args:?}: {r:?}");
        assert!(r.stderr.contains("symlink"), "{args:?}: {r:?}");
    }
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
}

#[tokio::test]
async fn login_with_key_stores_the_token_on_the_profile_it_signed_in_to() {
    let api = MockServer::start().await;
    get_json(
        &api,
        "/v1/auth/session",
        json!({"workspace_id": "ws_1", "principal": "api_key"}),
    )
    .await;
    let env = Env::with_api(&api.uri());
    let r = env.asp(&["login", "--with-key", "aspk_new"]);
    assert_eq!(r.code, 0, "{r:?}");
    let cfg: toml::Value =
        toml::from_str(&std::fs::read_to_string(env.config_path()).unwrap()).unwrap();
    let cloud = &cfg["profiles"]["cloud"];
    assert_eq!(cloud["token"].as_str(), Some("aspk_new"));
    assert_eq!(
        cloud["credential_origin"].as_str(),
        Some(api.uri().as_str())
    );
    assert!(cfg.get("token").is_none(), "no top-level credential");

    // Signing in again replaces it — the one that is actually used.
    let r = env.asp(&["login", "--with-key", "aspk_newer"]);
    assert_eq!(r.code, 0, "{r:?}");
    let text = std::fs::read_to_string(env.config_path()).unwrap();
    assert!(
        text.contains("aspk_newer") && !text.contains("aspk_new\""),
        "{text}"
    );
    let last = api.received_requests().await.unwrap().pop().unwrap();
    assert_eq!(last.headers["authorization"], "Bearer aspk_newer");

    // Signed in, `whoami --json` says so in the same field the signed-out
    // answer uses, alongside the session.
    let r = env.asp(&["whoami", "--json"]);
    assert_eq!(r.code, 0, "{r:?}");
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["signed_in"], true, "{r:?}");
    assert_eq!(v["core"], "cloud", "{r:?}");
    assert_eq!(v["workspace_id"], "ws_1", "{r:?}");
    assert_eq!(v["principal"], "api_key", "{r:?}");
}

#[tokio::test]
async fn doctor_checks_the_core_live_and_fails_when_it_is_down() {
    let api = MockServer::start().await;
    get_json(
        &api,
        "/v1/capabilities",
        json!({"core": "agentskillspro", "capabilities": ["search"]}),
    )
    .await;
    let env = Env::new();
    // A profile whose capabilities were cached a moment ago.
    env.write_config(&format!(
        "[profiles.cloud]\nurl = \"{}\"\nkind = \"agentskillspro\"\ncapabilities = [\"search\"]\nprobed_at = {}\n",
        api.uri(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
    ));
    let r = env.asp(&["doctor", "--json"]);
    assert_eq!(r.code, 0, "{r:?}");
    let v = one_json_document(&r.stdout);
    assert_eq!(v["healthy"], true);
    assert_eq!(v["core"]["reachable"], true);
    assert_eq!(
        api.received_requests().await.unwrap().len(),
        1,
        "doctor must not trust the cache"
    );

    // A server that has gone away, with a cache that still says it is fine.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    env.write_config(&format!(
        "[profiles.cloud]\nurl = \"http://127.0.0.1:1\"\nkind = \"agentskillspro\"\ncapabilities = [\"search\"]\nprobed_at = {now}\n"
    ));
    let r = env.asp(&["doctor", "--json"]);
    assert_eq!(r.code, 1, "{r:?}");
    let v = one_json_document(&r.stdout);
    assert_eq!(v["healthy"], false);
    assert_eq!(v["core"]["reachable"], false);

    let bad = Env::new();
    bad.write_config("this is not = = toml");
    let r = bad.asp(&["doctor"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.stdout.contains("problems"), "{r:?}");
}

#[tokio::test]
async fn kungfu_search_refuses_filters_it_cannot_apply() {
    let kf = MockServer::start().await;
    get_json(
        &kf,
        "/v1/skills",
        json!([{"name": "a", "description": "x"}]),
    )
    .await;
    let env = Env::new();
    env.write_config(&kungfu_profile("kf", &kf.uri()));
    for flag in [vec!["--verified"], vec!["--vertical", "legal"]] {
        let mut args = vec!["--core", "kf", "search", "a"];
        args.extend(flag.iter().copied());
        let r = env.asp(&args);
        assert_eq!(r.code, 1, "{flag:?}: {r:?}");
        assert!(r.stderr.contains("cannot filter"), "{flag:?}: {r:?}");
    }
    let r = env.asp(&["--core", "kf", "search", "a"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("asp --core kf install <slug>"), "{r:?}");
}

#[test]
fn conflicting_run_inputs_fail_before_any_network_access() {
    // Unroutable core: a network attempt would fail differently and slowly.
    let env = Env::with_api("http://127.0.0.1:9");
    std::fs::write(env.work().join("in.json"), "{}").unwrap();
    let r = env.asp(&["run", "x", "--input", "{}", "--input-file", "in.json"]);
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.contains("cannot be used with"), "{r:?}");
    let r = env.asp(&["run", "x", "--input", "not json"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.stderr.contains("must be JSON"), "{r:?}");
}

#[tokio::test]
async fn show_and_search_read_well() {
    let api = MockServer::start().await;
    get_json(
        &api,
        "/v1/skills/release-notes",
        json!({"slug": "release-notes", "name": "release-notes", "description": "Drafts release notes.",
               "price_cents": 0, "version": "1.0.0", "quality": 0}),
    )
    .await;
    get_json(
        &api,
        "/v1/marketplace/search",
        json!([{"slug": "release-notes", "name": "release-notes", "price_cents": 0,
                "description": "Drafts release notes from merged pull requests, grouped by area and written for the people who read them.\nSecond line.",
                "quality": 0}]),
    )
    .await;
    let env = Env::with_api(&api.uri());

    let r = env.asp(&["show", "release-notes"]);
    assert_eq!(r.code, 0, "{r:?}");
    let first = r.stdout.lines().next().unwrap();
    assert_eq!(
        first, "release-notes",
        "slug printed once when name == slug"
    );
    assert!(r.stdout.contains("quality    not scored yet"), "{r:?}");
    let v = one_json_document(&env.asp(&["show", "release-notes", "--json"]).stdout);
    assert!(v["quality"].is_null());

    let r = env.asp(&["search", "release"]);
    assert_eq!(r.code, 0, "{r:?}");
    let line = r
        .stdout
        .lines()
        .find(|l| l.contains("release-notes"))
        .unwrap();
    assert_eq!(line.matches("release-notes").count(), 1, "{line}");
    assert!(
        line.contains("free") && line.contains("Drafts release notes"),
        "{line}"
    );
    assert!(
        line.ends_with('…'),
        "a long description is truncated: {line}"
    );
    assert!(!r.stdout.contains("Second line"), "{r:?}");

    let r = env.asp(&["--core", "cloud", "show", "release-notes"]);
    assert!(
        r.stdout.contains("asp --core cloud install release-notes"),
        "{r:?}"
    );
}

#[test]
fn new_then_verify_then_publish_refuses_the_placeholder() {
    let env = Env::with_api("http://127.0.0.1:9");
    let r = env.asp(&["new", "Contract: Review # draft"]);
    assert_eq!(r.code, 0, "{r:?}");
    let dir = env.work().join("contract-review-draft");
    let r = env.asp(&["verify", dir.to_str().unwrap(), "--json"]);
    assert_eq!(r.code, 0, "{r:?}");
    let r = env.asp(&["publish", dir.to_str().unwrap()]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.stderr.contains("placeholder"), "{r:?}");
    let r = env.asp(&["test", dir.to_str().unwrap(), "--json"]);
    assert_eq!(
        one_json_document(&r.stdout)["name"],
        "Contract: Review # draft"
    );
}

#[test]
fn scan_of_something_that_is_not_a_skill_is_not_clean() {
    let env = Env::new();
    std::fs::write(env.work().join("README.md"), "hello").unwrap();
    let r = env.asp(&["scan", env.work().join("README.md").to_str().unwrap()]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(!r.stdout.contains("CLEAN"), "{r:?}");
    let r = env.asp(&["scan", env.work().to_str().unwrap()]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.stderr.contains("no SKILL.md"), "{r:?}");
}
