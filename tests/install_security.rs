//! Installing from a hostile or broken core must never write outside the
//! skills directory, never install something unverified, and never leave a
//! half-installed skill behind.

mod common;

use common::*;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Stand up an unsigned cloud core serving `bytes` as `slug` 1.0.0 with its
/// correct sha256, and return (api, storage, env).
async fn serving(slug: &str, bytes: Vec<u8>) -> (MockServer, MockServer, Env) {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    let sha = sha256(&bytes);
    serve_skill(
        &api,
        &storage,
        slug,
        "1.0.0",
        bytes,
        json!({ "sha256": sha }),
    )
    .await;
    let env = Env::with_api(&api.uri());
    (api, storage, env)
}

fn assert_nothing_installed(env: &Env) {
    assert!(
        env.skills_entries().is_empty(),
        "skills dir should be empty, has {:?}",
        env.skills_entries()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_receipt_symlink_in_a_bundle_cannot_overwrite_anything() {
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("sentinel");
    std::fs::write(&sentinel, "precious").unwrap();

    let b = bundle(&[
        skill_md("evil"),
        raw_entry(
            ".agentskillspro.json",
            b'2',
            sentinel.to_str().unwrap(),
            b"",
        ),
    ]);
    let (_api, _storage, env) = serving("evil", b).await;
    let r = env.asp(&["install", "evil"]);

    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("symlink"), "{r:?}");
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "precious");
    assert_nothing_installed(&env);
}

#[tokio::test]
async fn a_regular_file_named_like_the_receipt_is_refused() {
    let b = bundle(&[
        skill_md("forged"),
        file(".agentskillspro.json", r#"{"slug":"other"}"#),
    ]);
    let (_api, _storage, env) = serving("forged", b).await;
    let r = env.asp(&["install", "forged"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("reserved"), "{r:?}");
    assert_nothing_installed(&env);
}

#[tokio::test]
async fn traversal_and_absolute_entries_are_refused() {
    let outside = tempfile::tempdir().unwrap();
    let absolute = outside.path().join("absolute.txt");
    for name in [
        "../escaped.txt".to_string(),
        "../../escaped.txt".to_string(),
        "refs/../../escaped.txt".to_string(),
        absolute.to_string_lossy().to_string(),
        "..\\..\\escaped.txt".to_string(),
    ] {
        let b = bundle(&[skill_md("trav"), file(&name, "pwned")]);
        let (_api, _storage, env) = serving("trav", b).await;
        let r = env.asp(&["install", "trav"]);
        assert_ne!(r.code, 0, "{name}: {r:?}");
        assert!(r.stderr.contains("unsafe path"), "{name}: {r:?}");
        assert!(!env.root().join("escaped.txt").exists());
        assert!(!env.skills().parent().unwrap().join("escaped.txt").exists());
        assert!(!absolute.exists());
        assert_nothing_installed(&env);
    }
}

#[tokio::test]
async fn hard_links_and_special_files_are_refused() {
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("target");
    std::fs::write(&target, "precious").unwrap();
    for (kind, link, word) in [
        (b'1', target.to_str().unwrap(), "hard link"),
        (b'1', "SKILL.md", "hard link"),
        (b'2', "../../../etc/passwd", "symlink"),
        (b'3', "", "device"),
        (b'6', "", "FIFO"),
    ] {
        let b = bundle(&[skill_md("links"), raw_entry("x", kind, link, b"")]);
        let (_api, _storage, env) = serving("links", b).await;
        let r = env.asp(&["install", "links"]);
        assert_ne!(r.code, 0, "{word}: {r:?}");
        assert!(r.stderr.contains(word), "{word}: {r:?}");
        assert_nothing_installed(&env);
    }
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "precious");
}

#[tokio::test]
async fn an_oversized_entry_is_refused_before_it_is_written() {
    // A header claiming 65 MiB, followed by that many zeros: tiny compressed.
    let size = 65 * 1024 * 1024u64;
    let mut tar = skill_md("big");
    tar.extend(raw_header("huge.bin", b'0', "", size));
    tar.resize(tar.len() + size as usize, 0);
    tar.extend_from_slice(&[0u8; 1024]);
    let b = zstd::stream::encode_all(&tar[..], 1).unwrap();
    assert!(b.len() < 1024 * 1024);

    let (_api, _storage, env) = serving("big", b).await;
    let r = env.asp(&["install", "big"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("larger than 64 MiB"), "{r:?}");
    assert_nothing_installed(&env);
}

#[tokio::test]
async fn an_oversized_download_is_refused() {
    let b = vec![0u8; 65 * 1024 * 1024];
    let (_api, _storage, env) = serving("fat", b).await;
    let r = env.asp(&["install", "fat"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("larger than 64 MiB"), "{r:?}");
    assert_nothing_installed(&env);
}

#[tokio::test]
async fn a_missing_sha256_is_refused() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    serve_skill(
        &api,
        &storage,
        "nosha",
        "1.0.0",
        bundle(&[skill_md("nosha")]),
        json!({}),
    )
    .await;
    let env = Env::with_api(&api.uri());
    let r = env.asp(&["install", "nosha"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("no published checksum"), "{r:?}");
    assert_nothing_installed(&env);
    // Refused before the bytes were even fetched.
    assert!(storage.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_sha256_mismatch_is_refused() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    let wrong = sha256(b"something else");
    serve_skill(
        &api,
        &storage,
        "tampered",
        "1.0.0",
        bundle(&[skill_md("tampered")]),
        json!({ "sha256": wrong }),
    )
    .await;
    let env = Env::with_api(&api.uri());
    let r = env.asp(&["install", "tampered"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(
        r.stderr.contains("does not match its published checksum"),
        "{r:?}"
    );
    assert_nothing_installed(&env);
}

#[tokio::test]
async fn a_valid_signature_installs_and_is_recorded() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    let k = key(7);
    cloud_core(&api, key_doc(&[("k1", &k)])).await;
    let b = bundle(&[skill_md("signed"), file("refs/a.md", "a")]);
    let sha = sha256(&b);
    let sig = sign(&k, "signed", "1.0.0", &sha);
    serve_skill(
        &api,
        &storage,
        "signed",
        "1.0.0",
        b,
        json!({ "sha256": sha, "signature": sig, "key_id": "k1" }),
    )
    .await;
    let env = Env::with_api(&api.uri());
    let r = env.asp(&["install", "signed"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("signature verified, key k1"), "{r:?}");
    assert!(!r.stderr.contains("unsigned"), "{r:?}");
    assert_eq!(
        std::fs::read_to_string(env.skills().join("signed/refs/a.md")).unwrap(),
        "a"
    );

    let list: serde_json::Value =
        serde_json::from_str(&env.asp(&["list", "--json"]).stdout).unwrap();
    let r0 = &list["installed"][0];
    assert_eq!(r0["slug"], "signed");
    assert_eq!(r0["sha256"], sha);
    assert_eq!(r0["signed_by"], "k1");
    assert_eq!(r0["source"]["core"], "cloud");
    assert_eq!(r0["source"]["origin"], api.uri());
    // Nothing but the skill (and its lock) in the skills directory.
    assert_eq!(env.skills_entries(), ["signed"]);
}

#[tokio::test]
async fn a_signing_core_must_sign_with_a_published_key() {
    let k = key(7);
    let other = key(8);
    let b = bundle(&[skill_md("s")]);
    let sha = sha256(&b);
    let cases = [
        ("missing", json!({ "sha256": sha })),
        (
            "wrong version signed",
            json!({ "sha256": sha, "signature": sign(&k, "s", "9.9.9", &sha), "key_id": "k1" }),
        ),
        (
            "wrong key",
            json!({ "sha256": sha, "signature": sign(&other, "s", "1.0.0", &sha), "key_id": "k1" }),
        ),
        (
            "unpublished key id",
            json!({ "sha256": sha, "signature": sign(&other, "s", "1.0.0", &sha), "key_id": "k2" }),
        ),
        (
            "garbage",
            json!({ "sha256": sha, "signature": "bm90IGEgc2lnbmF0dXJl", "key_id": "k1" }),
        ),
    ];
    for (what, extra) in cases {
        let api = MockServer::start().await;
        let storage = MockServer::start().await;
        cloud_core(&api, key_doc(&[("k1", &k)])).await;
        serve_skill(&api, &storage, "s", "1.0.0", b.clone(), extra).await;
        let env = Env::with_api(&api.uri());
        let r = env.asp(&["install", "s"]);
        assert_ne!(r.code, 0, "{what}: {r:?}");
        assert!(
            r.stderr.contains("refusing") || r.stderr.contains("does not publish"),
            "{what}: {r:?}"
        );
        assert_nothing_installed(&env);
    }
}

#[tokio::test]
async fn an_unsigned_core_installs_with_a_warning() {
    let b = bundle(&[skill_md("plain")]);
    let (_api, _storage, env) = serving("plain", b).await;
    let r = env.asp(&["install", "plain"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(
        r.stderr.contains("unsigned") && r.stderr.contains("does not sign bundles"),
        "{r:?}"
    );
    assert!(env.skills().join("plain/SKILL.md").is_file());
}

#[tokio::test]
async fn an_unreachable_key_document_is_not_mistaken_for_unsigned() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    get_json(
        &api,
        "/v1/capabilities",
        json!({"core": "agentskillspro", "capabilities": ["install"]}),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/.well-known/asp-pubkey.json"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&api)
        .await;
    let b = bundle(&[skill_md("k")]);
    let sha = sha256(&b);
    serve_skill(&api, &storage, "k", "1.0.0", b, json!({ "sha256": sha })).await;
    let env = Env::with_api(&api.uri());
    let r = env.asp(&["install", "k"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("signing keys"), "{r:?}");
    assert_nothing_installed(&env);
}

#[tokio::test]
async fn slug_traversal_is_a_usage_error_before_anything_happens() {
    let env = Env::with_api("http://127.0.0.1:9");
    let victim = env.root().join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join("keep"), "x").unwrap();
    for args in [
        vec!["install", "../victim"],
        vec!["install", "../../etc"],
        vec!["install", "/etc"],
        vec!["uninstall", "../victim"],
        vec!["uninstall", ".."],
        vec!["pin", "../victim"],
        vec!["deps", "a/b"],
        vec!["show", "..\\x"],
        vec!["buy", "C:x"],
        vec!["upgrade", "../victim"],
        vec!["run", "../x"],
    ] {
        let r = env.asp(&args);
        assert_eq!(r.code, 2, "{args:?}: {r:?}");
        assert!(
            r.stderr.contains("not a valid skill slug"),
            "{args:?}: {r:?}"
        );
    }
    assert!(victim.join("keep").exists());
}

#[tokio::test]
async fn a_hand_written_skill_is_never_replaced_or_deleted() {
    let b = bundle(&[skill_md("mine")]);
    let (_api, _storage, env) = serving("mine", b).await;
    let dir = env.skills().join("mine");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), "my own work").unwrap();
    let r = env.asp(&["install", "mine"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("not installed by asp"), "{r:?}");
    let r = env.asp(&["uninstall", "mine"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("SKILL.md")).unwrap(),
        "my own work"
    );
}

#[tokio::test]
async fn reinstalling_replaces_the_old_version_and_keeps_the_pin() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    let v1 = bundle(&[skill_md("r"), file("old.md", "1")]);
    serve_skill(
        &api,
        &storage,
        "r",
        "1.0.0",
        v1.clone(),
        json!({"sha256": sha256(&v1)}),
    )
    .await;
    let env = Env::with_api(&api.uri());
    assert_eq!(env.asp(&["install", "r"]).code, 0);
    assert_eq!(env.asp(&["pin", "r"]).code, 0);

    api.reset().await;
    storage.reset().await;
    cloud_core(&api, json!({"keys": []})).await;
    let v2 = bundle(&[skill_md("r"), file("new.md", "2")]);
    serve_skill(
        &api,
        &storage,
        "r",
        "2.0.0",
        v2.clone(),
        json!({"sha256": sha256(&v2)}),
    )
    .await;
    let r = env.asp(&["install", "r", "--force"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(env.skills().join("r/new.md").exists());
    assert!(
        !env.skills().join("r/old.md").exists(),
        "the old version must not be merged in"
    );
    let list: serde_json::Value =
        serde_json::from_str(&env.asp(&["list", "--json"]).stdout).unwrap();
    assert_eq!(list["installed"][0]["version"], "2.0.0");
    assert_eq!(list["installed"][0]["pinned"], true);
    assert_eq!(
        env.skills_entries(),
        ["r"],
        "no staging or backup left behind"
    );
}

#[tokio::test]
async fn a_failed_reinstall_leaves_the_working_install_alone() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    let v1 = bundle(&[skill_md("keep")]);
    serve_skill(
        &api,
        &storage,
        "keep",
        "1.0.0",
        v1.clone(),
        json!({"sha256": sha256(&v1)}),
    )
    .await;
    let env = Env::with_api(&api.uri());
    assert_eq!(env.asp(&["install", "keep"]).code, 0);

    api.reset().await;
    storage.reset().await;
    cloud_core(&api, json!({"keys": []})).await;
    let bad = bundle(&[skill_md("keep"), file("../x", "x")]);
    serve_skill(
        &api,
        &storage,
        "keep",
        "2.0.0",
        bad.clone(),
        json!({"sha256": sha256(&bad)}),
    )
    .await;
    let r = env.asp(&["install", "keep", "--force"]);
    assert_ne!(r.code, 0, "{r:?}");
    let list: serde_json::Value =
        serde_json::from_str(&env.asp(&["list", "--json"]).stdout).unwrap();
    assert_eq!(list["installed"][0]["version"], "1.0.0");
    assert_eq!(env.skills_entries(), ["keep"]);
}

#[tokio::test]
async fn a_skill_from_another_core_is_not_silently_replaced() {
    let a = MockServer::start().await;
    let b_api = MockServer::start().await;
    let storage = MockServer::start().await;
    for api in [&a, &b_api] {
        cloud_core(api, json!({"keys": []})).await;
    }
    let one = bundle(&[skill_md("same"), file("from.md", "a")]);
    serve_skill(
        &a,
        &storage,
        "same",
        "1.0.0",
        one.clone(),
        json!({"sha256": sha256(&one)}),
    )
    .await;
    let two = bundle(&[skill_md("same"), file("from.md", "b")]);
    // Same slug on another server, same version even.
    get_json(&b_api, "/v1/skills/same", listing("same", "1.0.0")).await;
    get_json(
        &b_api,
        "/v1/skills/same/download",
        json!({"slug": "same", "version": "1.0.0", "sha256": sha256(&two),
               "bundle_url": format!("{}/b/same.tar.zst", storage.uri())}),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/b/same.tar.zst"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(two))
        .mount(&storage)
        .await;

    let env = Env::with_api(&a.uri());
    env.write_config(&format!(
        "[profiles.other]\nurl = \"{}\"\nkind = \"agentskillspro\"\n",
        b_api.uri()
    ));
    assert_eq!(env.asp(&["install", "same"]).code, 0);

    let r = env.asp(&["--core", "other", "install", "same"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("--switch-source"), "{r:?}");
    assert!(r.stderr.contains("asp --core other install same"), "{r:?}");
    assert_eq!(
        std::fs::read_to_string(env.skills().join("same/from.md")).unwrap(),
        "a"
    );

    let r = env.asp(&["--core", "other", "install", "same", "--switch-source"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert_eq!(
        std::fs::read_to_string(env.skills().join("same/from.md")).unwrap(),
        "b"
    );
}

// ---------------------------------------------------------------- kungfu

async fn kungfu_serving(files: serde_json::Value) -> (MockServer, Env) {
    let kf = MockServer::start().await;
    get_json(
        &kf,
        "/v1/skills",
        json!([{"name": "kfskill", "description": "d", "version": "1.0.0"}]),
    )
    .await;
    get_json(
        &kf,
        "/v1/skills/kfskill",
        json!({"name": "kfskill", "description": "d", "version": "1.0.0",
               "instructions": "Do it.", "files": files}),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/v1/skills/content"))
        .respond_with(ResponseTemplate::new(200).set_body_string("pwned"))
        .mount(&kf)
        .await;
    let env = Env::new();
    env.write_config(&kungfu_profile("kf", &kf.uri()));
    (kf, env)
}

#[tokio::test]
async fn kungfu_paths_that_escape_on_any_platform_are_refused() {
    for p in [
        "..\\..\\victim",
        "C:\\victim",
        "C:victim",
        "\\\\host\\share\\victim",
        "notes.md:stream",
        "../victim",
        "/victim",
        "a/../../victim",
        "CON",
    ] {
        let (kf, env) = kungfu_serving(json!([{"path": "SKILL.md"}, {"path": p}])).await;
        let r = env.asp(&["--core", "kf", "install", "kfskill"]);
        assert_ne!(r.code, 0, "{p}: {r:?}");
        assert!(r.stderr.contains("unsafe path"), "{p}: {r:?}");
        assert_nothing_installed(&env);
        assert!(!env.root().join("victim").exists());
        // Refused before the file was requested.
        let fetched = kf
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|r| r.url.path() == "/v1/skills/content");
        assert!(!fetched, "{p}");
    }
}

#[tokio::test]
async fn a_kungfu_file_that_cannot_be_fetched_fails_the_install() {
    let kf = MockServer::start().await;
    get_json(
        &kf,
        "/v1/skills",
        json!([{"name": "partial", "version": "1.0.0"}]),
    )
    .await;
    get_json(
        &kf,
        "/v1/skills/partial",
        json!({"name": "partial", "description": "d", "instructions": "x",
               "files": [{"path": "SKILL.md"}, {"path": "scripts/run.py"}, {"path": "skill.wasm"}]}),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/v1/skills/content"))
        .and(wiremock::matchers::query_param("path", "scripts/run.py"))
        .respond_with(ResponseTemplate::new(200).set_body_string("print('hi')"))
        .mount(&kf)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/skills/content"))
        .and(wiremock::matchers::query_param("path", "skill.wasm"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&kf)
        .await;
    let env = Env::new();
    env.write_config(&kungfu_profile("kf", &kf.uri()));
    let r = env.asp(&["--core", "kf", "install", "partial"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(
        r.stderr.contains("skill.wasm") && r.stderr.contains("nothing was installed"),
        "{r:?}"
    );
    assert_nothing_installed(&env);
}

#[tokio::test]
async fn a_kungfu_install_rebuilds_skill_md_with_real_yaml() {
    let kf = MockServer::start().await;
    get_json(
        &kf,
        "/v1/skills",
        json!([{"name": "yamly", "version": "1.2.0"}]),
    )
    .await;
    get_json(
        &kf,
        "/v1/skills/yamly",
        json!({"name": "yamly", "description": "Has: a colon # and a hash\nversion: 6.6.6",
               "instructions": "Do it.", "files": [{"path": "SKILL.md"}, {"path": "scripts/run.py"}]}),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/v1/skills/content"))
        .respond_with(ResponseTemplate::new(200).set_body_string("print('hi')"))
        .mount(&kf)
        .await;
    let env = Env::new();
    env.write_config(&kungfu_profile("kf", &kf.uri()));
    let r = env.asp(&["--core", "kf", "install", "yamly"]);
    assert_eq!(r.code, 0, "{r:?}");
    let md = std::fs::read_to_string(env.skills().join("yamly/SKILL.md")).unwrap();
    // The description's injected "version:" line stays inside the value.
    let r = env.asp(&[
        "test",
        env.skills().join("yamly").to_str().unwrap(),
        "--json",
    ]);
    let v: serde_json::Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(
        v["description"], "Has: a colon # and a hash\nversion: 6.6.6",
        "{md}"
    );
    assert!(md.contains("version: 1.2.0"), "{md}");
    assert_eq!(
        std::fs::read_to_string(env.skills().join("yamly/scripts/run.py")).unwrap(),
        "print('hi')"
    );
}
