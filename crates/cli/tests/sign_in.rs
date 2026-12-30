mod common;

use common::{KEY, Server, podnest};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_is_kept_until_sign_out() {
    let server = Server::start().await;
    server.on(
        "GET /system/version",
        200,
        json!({ "version": "0.1.0", "engine": { "status": "ok" } }),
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
