mod common;

use common::{Server, podnest};
use serde_json::{Value, json};

async fn server(findings: Value) -> Server {
    let server = Server::start().await;
    server.on("GET /system/health", 200, json!({ "status": "ok" }));
    server.on(
        "GET /system/version",
        200,
        json!({ "version": env!("CARGO_PKG_VERSION"), "engine": { "status": "ok", "message": null } }),
    );
    server.on("GET /system/doctor", 200, findings);
    server
}

fn full_disk() -> Value {
    json!([
        { "name": "certificates", "ok": true, "message": "All certificates are valid.", "fix": null },
        { "name": "disk_space", "ok": false, "message": "The disk is 96% full.",
          "fix": "Remove images that no deploy uses.", "can_fix": true },
        { "name": "dns", "ok": false, "message": "shop.example.com points elsewhere.",
          "fix": "Point it to 203.0.113.5.", "can_fix": false }
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_healthy_server_passes() {
    let server = server(
        json!([{ "name": "disk_space", "ok": true, "message": "Enough space.", "fix": null }]),
    )
    .await;
    let folder = tempfile::tempdir().unwrap();
    let out = server.run(folder.path(), &["doctor"]).await.ok();
    assert!(out.contains("Enough space."), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_problem_is_shown_with_its_fix_and_nothing_is_changed() {
    let server = server(full_disk()).await;
    let folder = tempfile::tempdir().unwrap();
    let ran = server.run(folder.path(), &["doctor"]).await;
    assert_eq!(ran.code, 1);
    for text in ["96% full", "Remove images", "Point it to 203.0.113.5", "--fix"] {
        assert!(ran.out.contains(text), "{text}: {}", ran.out);
    }
    assert_eq!(server.changes(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn fix_runs_only_what_podnest_can_do_and_looks_again() {
    let server = server(full_disk()).await;
    let mut better = full_disk();
    better.as_array_mut().unwrap().remove(1);
    server.on("GET /system/doctor", 200, better);
    server.done("POST /system/doctor/disk_space/fix", "disk_space");
    let folder = tempfile::tempdir().unwrap();
    let ran = server.run(folder.path(), &["doctor", "--fix", "--yes"]).await;
    assert_eq!(server.changes(), ["POST /system/doctor/disk_space/fix"]);
    assert_eq!(ran.code, 1, "the DNS problem is still there: {}", ran.out);
    assert!(ran.out.contains("1 problem"), "{}", ran.out);
}

#[tokio::test(flavor = "multi_thread")]
async fn fix_waits_until_the_server_is_done() {
    let server = server(full_disk()).await;
    let mut fixing = full_disk();
    fixing[1]["fixing"] = json!(true);
    server.on("GET /system/doctor", 200, fixing);
    let mut failed = full_disk();
    failed[1]["message"] = json!("The disk is 95% full. The last fix did not help.");
    server.on("GET /system/doctor", 200, failed);
    server.done("POST /system/doctor/disk_space/fix", "disk_space");
    let folder = tempfile::tempdir().unwrap();
    let ran = server.run(folder.path(), &["doctor", "--fix", "--yes"]).await;
    assert_eq!(ran.code, 1);
    // It never says that something is done which did not help.
    assert!(ran.out.contains("did not help") && !ran.out.contains("Done"), "{}", ran.out);
    assert!(ran.out.contains("2 problems"), "{}", ran.out);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_does_not_answer_is_explained() {
    let folder = tempfile::tempdir().unwrap();
    let env = [("PODNEST_URL", "http://127.0.0.1:1"), ("PODNEST_API_KEY", "x")];
    let ran = podnest(folder.path(), &["doctor"], &env, "").await;
    assert_eq!(ran.code, 1);
    assert!(ran.out.contains("127.0.0.1:1") && ran.out.contains("refused"), "{}", ran.out);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_engine_is_a_problem() {
    let server = Server::start().await;
    server.on("GET /system/health", 200, json!({ "status": "ok" }));
    let engine = json!({ "status": "docker_unreachable", "message": "Docker does not answer." });
    server.on(
        "GET /system/version",
        200,
        json!({ "version": env!("CARGO_PKG_VERSION"), "engine": engine }),
    );
    let folder = tempfile::tempdir().unwrap();
    let ran = server.run(folder.path(), &["doctor"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.out.contains("Docker does not answer."), "{}", ran.out);
    // The real answer of today's server.
    assert!(ran.out.contains("not built yet"), "{}", ran.out);
}

#[tokio::test(flavor = "multi_thread")]
async fn fix_says_when_podnest_cannot_fix_anything() {
    let finding = json!([{ "name": "dns", "ok": false, "message": "shop.example.com points elsewhere.",
        "fix": "Point it to 203.0.113.5.", "can_fix": false }]);
    let server = server(finding).await;
    let folder = tempfile::tempdir().unwrap();
    let ran = server.run(folder.path(), &["doctor", "--fix", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.out.contains("cannot fix this by itself"), "{}", ran.out);
    assert_eq!(server.changes(), Vec::<String>::new());
}
