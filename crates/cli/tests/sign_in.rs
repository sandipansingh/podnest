mod common;

use common::{KEY, Server, podnest};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_is_kept_until_sign_out() {
    let server = Server::start().await;
    server.on(
        "GET /system/version",
        200,
        json!({ "version": env!("CARGO_PKG_VERSION"), "engine": { "status": "ok" } }),
    );
    server.list("GET /services", json!([common::app("svc_1", "shop")]));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();

    // People copy the address with a slash at the end.
    let address = format!("{}/", server.url);
    let input = format!("{KEY}\n");
    let out = podnest(folder, &["login", &address], &[], &input).await.ok();
    assert!(!out.contains(KEY));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = folder.join(".podnest-config/servers.json");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(podnest(folder, &["list"], &[], "").await.ok().contains("shop"));

    podnest(folder, &["logout"], &[], "").await.ok();
    assert!(podnest(folder, &["list"], &[], "").await.fails(1).contains("podnest login"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_key_is_not_kept() {
    let server = Server::start().await;
    let folder = tempfile::tempdir().unwrap();
    let err = podnest(folder.path(), &["login", &server.url], &[], "wrong\n").await.fails(1);
    assert!(err.contains("key"), "{err}");
    assert!(!folder.path().join(".podnest-config/servers.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_is_never_sent_over_the_internet_without_encryption() {
    let folder = tempfile::tempdir().unwrap();
    let args = ["login", "http://podnest.example.com"];
    let err = podnest(folder.path(), &args, &[], &format!("{KEY}\n")).await.fails(1);
    assert!(err.contains("https"), "{err}");
}

async fn signed_in_to_three() -> (Vec<Server>, tempfile::TempDir) {
    let folder = tempfile::tempdir().unwrap();
    let mut servers = Vec::new();
    for name in ["one", "two", "three"] {
        let server = Server::start().await;
        server.on("GET /system/version", 200, json!({}));
        server.list("GET /services", json!([common::app("svc_1", name)]));
        let args = ["login", &server.url];
        podnest(folder.path(), &args, &[], KEY).await.ok();
        servers.push(server);
    }
    (servers, folder)
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_of_another_server_keeps_the_current_one() {
    let (servers, folder) = signed_in_to_three().await;
    podnest(folder.path(), &["use", &servers[1].url], &[], "").await.ok();
    podnest(folder.path(), &["logout", &servers[2].url], &[], "").await.ok();
    assert!(podnest(folder.path(), &["list"], &[], "").await.ok().contains("two"));
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_of_the_current_server_chooses_no_other() {
    let (servers, folder) = signed_in_to_three().await;
    podnest(folder.path(), &["logout"], &[], "").await.ok();
    let err = podnest(folder.path(), &["list"], &[], "").await.fails(1);
    assert!(err.contains("podnest use") && err.contains(&servers[0].url), "{err}");
    podnest(folder.path(), &["use", &servers[2].url], &[], "").await.fails(1);
    podnest(folder.path(), &["use", &servers[0].url], &[], "").await.ok();
    assert!(podnest(folder.path(), &["list"], &[], "").await.ok().contains("one"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unencrypted_key_never_goes_through_a_proxy() {
    let server = Server::start().await;
    server.list("GET /services", json!([common::app("svc_1", "shop")]));
    let folder = tempfile::tempdir().unwrap();
    // Nothing listens there, so a request through it would fail.
    let nowhere = "http://127.0.0.1:1";
    let env = [
        ("PODNEST_URL", &*server.url),
        ("PODNEST_API_KEY", KEY),
        ("HTTP_PROXY", nowhere),
        ("http_proxy", nowhere),
        ("ALL_PROXY", nowhere),
    ];
    assert!(podnest(folder.path(), &["list"], &env, "").await.ok().contains("shop"));
}
