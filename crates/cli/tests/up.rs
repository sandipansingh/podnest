mod common;

use std::{collections::BTreeMap, io::Read, path::Path};

use common::{Server, app, deploy, link};
use serde_json::json;

/// The files that were sent, by path.
fn sent(server: &Server) -> BTreeMap<String, String> {
    let uploads = server.seen("POST /services/svc_1/upload");
    assert_eq!(uploads.len(), 1);
    assert_eq!(uploads[0].content_type, "application/gzip");
    let mut files = tar::Archive::new(flate2::read::GzDecoder::new(&*uploads[0].body));
    let mut all = BTreeMap::new();
    for file in files.entries().unwrap() {
        let mut file = file.unwrap();
        let path = file.path().unwrap().to_str().unwrap().to_owned();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        all.insert(path, text);
    }
    all
}

fn write(folder: &Path, path: &str, text: &str) {
    let path = folder.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

async fn ready_server() -> Server {
    let server = Server::start().await;
    server.on("GET /services/svc_1", 200, app("svc_1", "shop"));
    server.done("POST /services/svc_1/upload", "dep_1");
    server.log("GET /deploys/dep_1/logs", &["installing", "built"]);
    server
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_folder_becomes_a_live_app() {
    let server = ready_server().await;
    server
        .list("GET /projects", json!([]))
        .list("GET /teams", json!([{ "id": "team_1", "name": "Us" }]));
    server.done("POST /projects", "prj_1");
    server.list(
        "GET /environments",
        json!([{ "id": "env_1", "project_id": "prj_1", "name": "production", "kind": "production" }]),
    );
    server.list("GET /services", json!([])).done("POST /services", "svc_1");
    server.on("GET /deploys/dep_1", 200, deploy("building", false));
    server.on("GET /deploys/dep_1", 200, deploy("ready", false));
    server.on("GET /deploys/dep_1", 200, deploy("ready", true));

    let parent = tempfile::tempdir().unwrap();
    let folder = parent.path().join("shop");
    write(&folder, "package.json", "{}");
    let out = server.run(&folder, &["up", "--yes"]).await.ok();
    assert!(out.contains("installing") && out.contains("built"), "{out}");
    assert!(out.contains("https://shop.example.com"), "{out}");

    let project = server.seen("POST /projects")[0].json();
    assert_eq!(project, json!({ "team_id": "team_1", "name": "shop" }));
    let service = server.seen("POST /services")[0].json();
    assert_eq!(service["environment_id"], "env_1");
    assert_eq!(service["name"], "shop");
    assert_eq!(service["source"]["kind"], "upload");

    // The second time it knows where the folder belongs.
    server.run(&folder, &["up"]).await.ok();
    assert_eq!(server.seen("POST /projects").len(), 1);
    assert_eq!(server.seen("POST /services").len(), 1);
    assert_eq!(server.seen("POST /services/svc_1/upload").len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_app_is_not_called_live() {
    let server = ready_server().await;
    let mut stopped = app("svc_1", "shop");
    stopped["stopped"] = json!(true);
    server.on("GET /services/svc_1", 200, stopped);
    server.on("GET /deploys/dep_1", 200, deploy("ready", true));
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    write(folder.path(), "index.html", "hello");
    let out = server.run(folder.path(), &["up"]).await.ok();
    assert!(out.contains("shop is stopped") && out.contains("podnest start"), "{out}");
    assert!(!out.contains("Live:"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_folder_is_not_deployed_without_asking() {
    let server = ready_server().await;
    server.list("GET /projects", json!([]));
    let folder = tempfile::tempdir().unwrap();
    write(folder.path(), "index.html", "hello");
    let err = server.run(folder.path(), &["up"]).await.fails(1);
    assert!(err.contains("--yes"), "{err}");
    assert_eq!(server.changes(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_files_of_the_app_are_sent() {
    let server = ready_server().await;
    server.on("GET /deploys/dep_1", 200, deploy("ready", true));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();
    link(&server, folder);
    write(folder, ".gitignore", "dist\n");
    write(folder, ".podnestignore", "*.psd\n");
    write(folder, ".dockerignore", "docs\n");
    write(folder, "src/main.js", "hello");
    write(folder, "docs/a.md", "Docker decides about this one");
    write(folder, "dist/main.js", "old");
    write(folder, "art.psd", "big");
    write(folder, "node_modules/x/index.js", "x");
    write(folder, ".git/config", "token");
    write(folder, ".env", "PASSWORD=1");
    write(folder, "api/.env.local", "PASSWORD=1");
    write(folder, ".env.example", "PASSWORD=");

    let ran = server.run(folder, &["up"]).await;
    let names: Vec<_> = sent(&server).into_keys().collect();
    let expected = [
        ".dockerignore",
        ".env.example",
        ".gitignore",
        ".podnestignore",
        "docs/a.md",
        "src/main.js",
    ];
    assert_eq!(names, expected);
    let secret = std::path::Path::new("api").join(".env.local").display().to_string();
    assert!(ran.err.contains(&secret), "it says which secrets stayed: {}", ran.err);
    ran.ok();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_link_out_of_the_folder_is_not_followed() {
    let server = ready_server().await;
    server.on("GET /deploys/dep_1", 200, deploy("ready", true));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path();
    link(&server, folder);
    write(folder, "a/file.txt", "hello");
    std::os::unix::fs::symlink("../a/file.txt", folder.join("a/inside")).unwrap();
    std::os::unix::fs::symlink("../../secret", folder.join("a/outside")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", folder.join("absolute")).unwrap();

    server.run(folder, &["up"]).await.ok();
    let names: Vec<_> = sent(&server).into_keys().collect();
    assert_eq!(names, ["a/file.txt", "a/inside"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_folder_is_refused() {
    let server = ready_server().await;
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    let err = server.run(folder.path(), &["up"]).await.fails(1);
    assert!(err.contains("no files"), "{err}");
    assert_eq!(server.changes(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_deploy_fails_the_command_and_says_why() {
    let server = ready_server().await;
    let mut failed = deploy("failed", false);
    failed["reason"] = json!("The app listens on 9999, but PORT was 8080.");
    server.on("GET /deploys/dep_1", 200, failed);
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    write(folder.path(), "index.html", "hello");
    let err = server.run(folder.path(), &["up"]).await.fails(1);
    assert!(err.contains("listens on 9999"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deploy_after_a_rollback_says_that_it_waits() {
    let server = Server::start().await;
    let mut paused = app("svc_1", "shop");
    paused["auto_deploy_paused_at"] = json!(5);
    server.on("GET /services/svc_1", 200, paused);
    server.done("POST /services/svc_1/upload", "dep_1");
    server.on("GET /deploys/dep_1", 200, deploy("ready", false));
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    write(folder.path(), "index.html", "hello");
    let out = server.run(folder.path(), &["up"]).await.ok();
    assert!(out.contains("podnest resume"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_that_needs_approval_does_not_look_finished() {
    let server = Server::start().await;
    server.on("GET /services/svc_1", 200, app("svc_1", "shop"));
    let plan =
        json!({ "plan_id": "pln_1", "change": { "before": null, "after": null, "warnings": [] } });
    server.on("POST /services/svc_1/upload", 202, plan);
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    write(folder.path(), "index.html", "hello");
    let err = server.run(folder.path(), &["up"]).await.fails(3);
    assert!(err.contains("pln_1") && err.contains("approve"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_from_git_is_not_replaced_without_asking() {
    let server = ready_server().await;
    let mut from_git = app("svc_1", "shop");
    from_git["source"] = json!({ "kind": "github", "repo": "me/shop" });
    server.list("GET /services", json!([from_git]));
    let folder = tempfile::tempdir().unwrap();
    write(folder.path(), "index.html", "hello");
    let err = server.run(folder.path(), &["up", "--service", "shop"]).await.fails(1);
    assert!(err.contains("me/shop"), "{err}");
    assert_eq!(server.changes(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_planned_route_is_named_as_planned() {
    let server = Server::start().await;
    server.on("GET /services/svc_1", 200, app("svc_1", "shop"));
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    write(folder.path(), "index.html", "hello");
    let err = server.run(folder.path(), &["up"]).await.fails(1);
    assert!(err.contains("not built yet"), "{err}");
}
