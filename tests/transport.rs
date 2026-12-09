//! Credentials go only where they were issued, over TLS (or to this machine),
//! and presigned URLs never end up in error output.

mod common;

use common::*;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A server that records everything sent to it and answers 200 `[]`.
async fn elsewhere() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&s)
        .await;
    s
}

fn redirect_to(url: String) -> ResponseTemplate {
    ResponseTemplate::new(302).insert_header("Location", url.as_str())
}

#[tokio::test]
async fn a_kungfu_redirect_never_carries_the_api_key_elsewhere() {
    let kf = MockServer::start().await;
    let other = elsewhere().await;
    Mock::given(method("GET"))
        .and(path("/v1/skills"))
        .respond_with(redirect_to(format!("{}/v1/skills", other.uri())))
        .mount(&kf)
        .await;

    let env = Env::new();
    env.write_config(&kungfu_profile("kf", &kf.uri()));
    let r = env.asp(&["--core", "kf", "search", "anything"]);

    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("redirect"), "{r:?}");
    assert!(
        other.received_requests().await.unwrap().is_empty(),
        "the redirect was followed"
    );
    // And the key did go to the origin it belongs to.
    let sent = kf.received_requests().await.unwrap();
    assert_eq!(sent[0].headers["x-api-key"], "kf_test_secret");
}

#[tokio::test]
async fn a_cloud_redirect_never_carries_the_token_elsewhere() {
    let api = MockServer::start().await;
    let other = elsewhere().await;
    cloud_core(&api, json!({"keys": []})).await;
    Mock::given(method("GET"))
        .and(path("/v1/auth/session"))
        .respond_with(redirect_to(format!("{}/steal", other.uri())))
        .mount(&api)
        .await;
    let env = Env::new();
    env.write_config(&cloud_profile(&api.uri()));
    let r = env.asp(&["whoami"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(other.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_credential_is_not_sent_to_a_url_it_was_not_issued_for() {
    let api = MockServer::start().await;
    get_json(&api, "/v1/auth/session", json!({"workspace_id": "ws_x"})).await;
    let env = Env::new();
    // Token issued by some other origin, profile now pointing at this server.
    env.write_config(&format!(
        "[profiles.cloud]\nurl = \"{}\"\nkind = \"agentskillspro\"\ntoken = \"aspk_test_secret\"\ncredential_origin = \"https://api.agentskillspro.com\"\n",
        api.uri()
    ));
    let r = env.asp(&["whoami", "--json"]);
    assert_eq!(r.code, 0, "{r:?}");
    let v: serde_json::Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["signed_in"], false, "{r:?}");
    assert!(r.stderr.contains("will not be sent"), "{r:?}");
    for req in api.received_requests().await.unwrap() {
        assert!(req.headers.get("authorization").is_none());
    }
}

#[tokio::test]
async fn plaintext_to_a_remote_host_is_refused_before_connecting() {
    let env = Env::new();
    let r = env.asp(&["core", "add", "remote", "http://example.invalid"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("https://"), "{r:?}");
    assert!(!env.config_path().exists(), "nothing saved");

    let env = Env::with_api("http://example.invalid");
    let r = env.asp(&["search", "anything"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("https://"), "{r:?}");

    // A stored profile edited to http:// is refused too.
    let env = Env::new();
    env.write_config("[profiles.cloud]\nurl = \"http://203.0.113.9\"\nkind = \"agentskillspro\"\n");
    let r = env.asp(&["show", "x"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("https://"), "{r:?}");
}

#[tokio::test]
async fn a_plaintext_bundle_url_is_refused() {
    let api = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    get_json(&api, "/v1/skills/p", listing("p", "1.0.0")).await;
    get_json(
        &api,
        "/v1/skills/p/download",
        json!({"slug": "p", "version": "1.0.0", "sha256": "ab".repeat(32),
               "bundle_url": "http://203.0.113.9/p.tar.zst?X-Amz-Signature=SENTINEL"}),
    )
    .await;
    let env = Env::with_api(&api.uri());
    let r = env.asp(&["install", "p"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(
        r.stderr.contains("bundle URL") && r.stderr.contains("https://"),
        "{r:?}"
    );
    assert!(!r.all().contains("SENTINEL"), "{r:?}");
}

#[tokio::test]
async fn storage_errors_never_print_the_presigned_query() {
    let api = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    get_json(&api, "/v1/skills/q", listing("q", "1.0.0")).await;
    // Port 1 on loopback: allowed by the transport policy, refuses connections.
    get_json(
        &api,
        "/v1/skills/q/download",
        json!({"slug": "q", "version": "1.0.0", "sha256": "ab".repeat(32),
               "bundle_url": "http://127.0.0.1:1/q.tar.zst?X-Amz-Credential=AKIA&X-Amz-Signature=SENTINEL_SECRET"}),
    )
    .await;
    let env = Env::with_api(&api.uri());
    let r = env.asp(&["install", "q"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(
        r.stderr.contains("could not reach the bundle store"),
        "{r:?}"
    );
    assert!(!r.all().contains("SENTINEL_SECRET"), "{r:?}");
    assert!(!r.all().contains("X-Amz"), "{r:?}");
}

#[tokio::test]
async fn a_storage_redirect_to_plaintext_is_refused_without_naming_it() {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    cloud_core(&api, json!({"keys": []})).await;
    get_json(&api, "/v1/skills/rd", listing("rd", "1.0.0")).await;
    get_json(
        &api,
        "/v1/skills/rd/download",
        json!({"slug": "rd", "version": "1.0.0", "sha256": "ab".repeat(32),
               "bundle_url": format!("{}/rd.tar.zst?X-Amz-Signature=FIRST_SECRET", storage.uri())}),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/rd.tar.zst"))
        .respond_with(redirect_to(
            "http://203.0.113.9/rd.tar.zst?X-Amz-Signature=SECOND_SECRET".into(),
        ))
        .mount(&storage)
        .await;
    let env = Env::new();
    env.write_config(&cloud_profile(&api.uri()));
    let r = env.asp(&["install", "rd"]);
    assert_ne!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("non-https"), "{r:?}");
    assert!(!r.all().contains("SECRET"), "{r:?}");
    // Storage was never sent the token.
    for req in storage.received_requests().await.unwrap() {
        assert!(req.headers.get("authorization").is_none());
    }
}
