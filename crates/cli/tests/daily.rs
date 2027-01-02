//! The commands for daily work.
mod common;

use common::{Server, app, deploy, link, podnest};
use serde_json::json;

async fn linked() -> (Server, tempfile::TempDir) {
    let server = Server::start().await;
    server.on("GET /services/svc_1", 200, app("svc_1", "shop"));
    server.list("GET /services", json!([app("svc_1", "shop"), app("svc_2", "blog")]));
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    (server, folder)
}

#[tokio::test(flavor = "multi_thread")]
async fn long_lists_are_read_to_the_end() {
    let server = Server::start().await;
    server.on("GET /services", 200, json!({ "items": [app("svc_1", "shop")], "next": "svc_1" }));
    server.on("GET /services", 200, json!({ "items": [app("svc_2", "blog")], "next": null }));
    let folder = tempfile::tempdir().unwrap();
    let out = server.run(folder.path(), &["list", "--json"]).await.ok();
    let all: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((&all[0]["name"], &all[1]["name"]), (&json!("shop"), &json!("blog")));
    assert!(server.seen("GET /services")[1].query.contains("after=svc_1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn env_vars_are_set_changed_and_removed() {
    let (server, folder) = linked().await;
    let old = json!({ "id": "var_1", "name": "OLD", "value": null, "secret": true, "scope_type": "service", "scope_id": "svc_1" });
    let shared = json!({ "id": "var_2", "name": "SHARED", "value": "x", "secret": false, "scope_type": "team", "scope_id": "team_1" });
    server.list("GET /services/svc_1/env-vars", json!([old, shared]));
    server.done("POST /services/svc_1/env-vars", "var_3");
    server.done("PATCH /services/svc_1/env-vars/var_1", "var_1");
    server.done("DELETE /services/svc_1/env-vars/var_1", "var_1");

    let out = server.run(folder.path(), &["env"]).await.ok();
    assert!(out.contains("OLD") && out.contains("SHARED"), "{out}");
    let args = ["env", "set", "OLD=a=b", "SHARED=mine", "--plain"];
    server.run(folder.path(), &args).await.ok();
    let changed = server.seen("PATCH /services/svc_1/env-vars/var_1")[0].json();
    assert_eq!(changed, json!({ "value": "a=b", "secret": false }));
    // The team's own value stays, because other apps use it too.
    let made = server.seen("POST /services/svc_1/env-vars")[0].json();
    assert_eq!(made, json!({ "name": "SHARED", "value": "mine", "secret": false }));

    server.run(folder.path(), &["env", "unset", "OLD"]).await.ok();
    let err = server.run(folder.path(), &["env", "unset", "SHARED"]).await.fails(1);
    assert!(err.contains("team"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_can_be_set_without_showing_it() {
    let (server, folder) = linked().await;
    server.list("GET /services/svc_1/env-vars", json!([]));
    server.done("POST /services/svc_1/env-vars", "var_3");
    let env = [("PODNEST_URL", &*server.url), ("PODNEST_API_KEY", common::KEY)];
    let ran = podnest(folder.path(), &["env", "set", "TOKEN"], &env, "s3cret\n").await;
    assert!(!ran.err.contains("s3cret"));
    assert!(!ran.ok().contains("s3cret"));
    let made = server.seen("POST /services/svc_1/env-vars")[0].json();
    assert_eq!(made, json!({ "name": "TOKEN", "value": "s3cret" }), "secret is the default");
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_finds_the_deploy_by_its_number() {
    let (server, folder) = linked().await;
    let mut old = deploy("ready", false);
    old["number"] = json!(5);
    old["id"] = json!("dep_5");
    server.list("GET /deploys", json!([deploy("ready", true), old]));
    server.done("POST /deploys/dep_5/rollback", "dep_5");
    assert!(server.run(folder.path(), &["deploys"]).await.ok().contains("live"));
    let err = server.run(folder.path(), &["rollback", "5"]).await.fails(1);
    assert!(err.contains("--yes"), "{err}");
    server.run(folder.path(), &["rollback", "5", "--yes"]).await.ok();
    assert_eq!(server.changes(), ["POST /deploys/dep_5/rollback"]);
    assert_eq!(server.seen("GET /deploys")[0].query, "service_id=svc_1&limit=100");
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_say_how_to_take_them_back() {
    let (server, folder) = linked().await;
    server.done("POST /services/svc_2/stop", "svc_2");
    server.on("POST /audit-events/aud_1/undo", 200, json!({ "audit_event_id": "aud_2" }));
    let out = server.run(folder.path(), &["stop", "--service", "blog"]).await.ok();
    assert!(out.contains("podnest undo aud_1"), "{out}");
    server.run(folder.path(), &["undo", "aud_1"]).await.ok();

    // The server refuses to undo a restart.
    server.done("POST /services/svc_2/restart", "svc_2");
    let out = server.run(folder.path(), &["restart", "--service", "blog"]).await.ok();
    assert!(out.contains("blog restarts.") && !out.contains("undo"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn logs_are_shown_line_by_line() {
    let (server, folder) = linked().await;
    server.log("GET /services/svc_1/logs", &["one", "two 🙂"]);
    server.list("GET /deploys", json!([]));
    server.list("GET /deploys", json!([deploy("ready", true)]));
    let ran = server.run(folder.path(), &["logs"]).await;
    assert!(ran.err.contains("No version of shop is live yet"), "{}", ran.err);
    assert_eq!(ran.ok(), "one\ntwo 🙂\n");
    let ran = server.run(folder.path(), &["logs"]).await;
    assert_eq!((&*ran.err, &*ran.out), ("", "one\ntwo 🙂\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn any_other_route_can_be_called() {
    let (server, folder) = linked().await;
    server.done("POST /tags", "tag_1");
    let args = ["api", "POST", "/tags", r#"{"name":"new"}"#];
    assert!(server.run(folder.path(), &args).await.ok().contains("tag_1"));
    assert_eq!(server.seen("POST /tags")[0].json(), json!({ "name": "new" }));
    let err = server.run(folder.path(), &["api", "GET", "/tags"]).await.fails(1);
    assert!(err.contains("not built yet"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_key_of_one_server_is_not_sent_to_another() {
    let (server, folder) = linked().await;
    let other = Server::start().await;
    let ran = other.run(folder.path(), &["logs"]).await;
    assert!(ran.fails(1).contains(&server.url));
}
