//! Installing a specific release: `asp install <slug>@<version>` fetches that
//! version, verifies it exactly like a current install, and pins it; `upgrade`
//! only moves unpinned installs, and only forward.

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A signing cloud core whose `rel` is at 1.1.0, with 1.0.0 still published.
/// Returns (api, storage, env, the 1.0.0 bundle's sha256).
async fn two_releases() -> (MockServer, MockServer, Env, String) {
    let api = MockServer::start().await;
    let storage = MockServer::start().await;
    let k = key(9);
    cloud_core(&api, key_doc(&[("k1", &k)])).await;

    let new = bundle(&[skill_md("rel"), file("v.md", "1.1.0")]);
    let new_sha = sha256(&new);
    serve_skill(
        &api,
        &storage,
        "rel",
        "1.1.0",
        new,
        json!({"sha256": new_sha, "signature": sign(&k, "rel", "1.1.0", &new_sha), "key_id": "k1"}),
    )
    .await;

    let old = bundle(&[skill_md("rel"), file("v.md", "1.0.0")]);
    let old_sha = sha256(&old);
    Mock::given(method("GET"))
        .and(path("/v1/skills/rel/download"))
        .and(query_param("version", "1.0.0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "slug": "rel",
            "version": "1.0.0",
            "bundle_url": format!("{}/bundles/rel-1.0.0.tar.zst", storage.uri()),
            "sha256": old_sha,
            "signature": sign(&k, "rel", "1.0.0", &old_sha),
            "key_id": "k1",
        })))
        .with_priority(1)
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/skills/rel/download"))
        .and(query_param("version", "9.9.9"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path("/bundles/rel-1.0.0.tar.zst"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(old))
        .mount(&storage)
        .await;
    let env = Env::with_api(&api.uri());
    (api, storage, env, old_sha)
}

fn receipt(env: &Env, slug: &str) -> Value {
    let list: Value = serde_json::from_str(&env.asp(&["list", "--json"]).stdout).unwrap();
    list["installed"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["slug"] == slug)
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn an_earlier_version_installs_verified_and_pinned() {
    let (api, _storage, env, old_sha) = two_releases().await;
    let r = env.asp(&["install", "rel@1.0.0"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("Installed `rel` 1.0.0"), "{r:?}");
    assert!(r.stdout.contains("signature verified, key k1"), "{r:?}");
    assert!(
        r.stdout
            .contains("pinned at 1.0.0; `asp unpin rel` to allow upgrades"),
        "{r:?}"
    );
    assert_eq!(
        std::fs::read_to_string(env.skills().join("rel/v.md")).unwrap(),
        "1.0.0"
    );
    let rc = receipt(&env, "rel");
    assert_eq!(rc["version"], "1.0.0");
    assert_eq!(rc["pinned"], true);
    assert_eq!(rc["sha256"], old_sha);
    assert_eq!(rc["signed_by"], "k1");

    let downloads: Vec<_> = api
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/v1/skills/rel/download")
        .collect();
    assert_eq!(downloads.len(), 1);
    assert_eq!(downloads[0].url.query(), Some("version=1.0.0"));

    // Pinned: upgrade leaves it where it was asked to be.
    let r = env.asp(&["upgrade"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("rel  1.0.0 (pinned, skipped)"), "{r:?}");
    assert_eq!(receipt(&env, "rel")["version"], "1.0.0");

    // Unpinned, it moves to the current release.
    assert_eq!(env.asp(&["unpin", "rel"]).code, 0);
    let r = env.asp(&["upgrade"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("rel  1.0.0 -> 1.1.0"), "{r:?}");
    let rc = receipt(&env, "rel");
    assert_eq!(rc["version"], "1.1.0");
    assert!(rc.get("pinned").is_none_or(|p| p == false), "{rc}");
}

#[tokio::test]
async fn the_installed_version_asked_for_again_is_pinned_not_refetched() {
    let (_api, storage, env, _) = two_releases().await;
    assert_eq!(env.asp(&["install", "rel"]).code, 0);
    assert_eq!(receipt(&env, "rel")["version"], "1.1.0");
    let fetched = storage.received_requests().await.unwrap().len();

    let r = env.asp(&["install", "rel@1.1.0"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("already installed"), "{r:?}");
    assert!(r.stdout.contains("pinned at 1.1.0"), "{r:?}");
    assert_eq!(receipt(&env, "rel")["pinned"], true);
    assert_eq!(storage.received_requests().await.unwrap().len(), fetched);
}

#[tokio::test]
async fn an_unknown_version_is_a_clear_not_found() {
    let (_api, _storage, env, _) = two_releases().await;
    let r = env.asp(&["install", "rel@9.9.9"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(
        r.stderr.contains(
            "`rel` has no published version 9.9.9 on `cloud` (its current version is 1.1.0)"
        ),
        "{r:?}"
    );
    assert!(
        env.skills_entries().is_empty(),
        "{:?}",
        env.skills_entries()
    );
}

#[tokio::test]
async fn a_different_release_than_the_one_asked_for_is_refused() {
    // A validly signed bundle of another version must not pass for this one.
    let (_api, _storage, env, _) = two_releases().await;
    let r = env.asp(&["install", "rel@1.0.1"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(
        r.stderr
            .contains("`rel` 1.0.1 was asked for, but the core served 1.1.0"),
        "{r:?}"
    );
    assert!(
        env.skills_entries().is_empty(),
        "{:?}",
        env.skills_entries()
    );
}

#[test]
fn a_bad_version_spec_is_a_usage_error_before_anything_happens() {
    let env = Env::with_api("http://127.0.0.1:9");
    for (spec, says) in [
        ("rel@1.0", "not a SemVer version"),
        ("rel@", "names no version"),
        ("rel@latest", "not a SemVer version"),
        ("../rel@1.0.0", "not a valid skill slug"),
    ] {
        let r = env.asp(&["install", spec]);
        assert_eq!(r.code, 2, "{spec}: {r:?}");
        assert!(r.stderr.contains(says), "{spec}: {r:?}");
    }
}

#[tokio::test]
async fn kungfu_refuses_a_version_it_cannot_serve() {
    let kf = MockServer::start().await;
    let env = Env::new();
    env.write_config(&kungfu_profile("kf", &kf.uri()));
    let r = env.asp(&["--core", "kf", "install", "kfskill@1.0.0"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(
        r.stderr
            .contains("`kf` is a kungfu server, which serves only the current version"),
        "{r:?}"
    );
    assert!(kf.received_requests().await.unwrap().is_empty());
}
