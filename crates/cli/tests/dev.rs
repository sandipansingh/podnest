#![cfg(unix)] // The commands in here are for a Unix shell.
mod common;

use common::{Server, app, link};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn var(name: &str, value: Option<&str>, scope: &str) -> Value {
    json!({
        "id": format!("var_{name}_{scope}"), "name": name, "value": value, "secret": value.is_none(),
        "build_time": true, "scope_type": scope, "scope_id": "x"
    })
}

async fn server(kind: &str, vars: Value) -> Server {
    let postgres = json!({
        "engine": "postgres", "version": "17", "username": "shop", "database_name": "shop",
        "host": "main-db", "port": 5432, "url_without_password": "postgres://shop@main-db:5432/shop"
    });
    server_with(kind, vars, postgres).await
}

async fn server_with(kind: &str, vars: Value, connection: Value) -> Server {
    let server = Server::start().await;
    let mut service = app("svc_1", "shop");
    service["settings"]["port"] = json!(4000);
    let mut database = app("svc_db", "main-db");
    database["kind"] = json!("database");
    server.on("GET /services/svc_1", 200, service.clone());
    server.list("GET /services", json!([service, database]));
    server.on(
        "GET /environments/env_1",
        200,
        json!({ "id": "env_1", "project_id": "prj_1", "name": kind, "kind": kind }),
    );
    server.list("GET /services/svc_1/env-vars", vars);
    server.on("GET /databases/svc_db/connection", 200, connection);
    server
}

#[tokio::test(flavor = "multi_thread")]
async fn the_app_gets_its_settings() {
    let vars = json!([
        var("GREETING", Some("from the team"), "team"),
        var("GREETING", Some("a \"b\"\n$c 🙂"), "service"),
        var("NODE_ENV", Some("production"), "service"),
    ]);
    let server = server("standard", vars).await;
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    let show = r#"printf '[%s] [%s] [%s]' "$GREETING" "$PORT" "$NODE_ENV""#;
    let out = server.run(folder.path(), &["dev", "--", "sh", "-c", show]).await.ok();
    assert!(out.contains("[a \"b\"\n$c 🙂] [4000] []"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_database_is_reached_through_the_tunnel() {
    let database = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = server("standard", json!([var("DATABASE_URL", None, "service")])).await;
    server.tunnel_to(database.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = database.accept().await.unwrap();
            tokio::spawn(async move {
                let mut asked = [0; 4];
                stream.read_exact(&mut asked).await.unwrap();
                assert_eq!(&asked, b"ping");
                stream.write_all(b"pong from the database").await.unwrap();
            });
        }
    });
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    let secrets = "DATABASE_URL=postgres://shop:pw@main-db:5432/shop\n";
    std::fs::write(folder.path().join(".podnest/dev.env"), secrets).unwrap();
    let ask = r#"echo "$DATABASE_URL"; p=${DATABASE_URL##*:}; p=${p%%/*}
        exec 3<>/dev/tcp/127.0.0.1/$p; printf ping >&3; cat <&3"#;
    let out = server.run(folder.path(), &["dev", "--", "bash", "-c", ask]).await.ok();
    assert!(out.contains("postgres://shop:pw@127.0.0.1:"), "{out}");
    assert!(out.contains("pong from the database"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connected_database_needs_only_its_password() {
    let connected = |name: &str, part: &str| {
        let mut var = var(name, None, "service");
        var["database"] = json!({ "database_id": "svc_db", "part": part });
        var
    };
    let vars = json!([
        connected("DATABASE_HOST", "host"),
        connected("DATABASE_PORT", "port"),
        connected("DATABASE_NAME", "name"),
        connected("DATABASE_PASSWORD", "password"),
    ]);
    let server = server("standard", vars).await;
    server.on("GET /services/svc_db", 200, app("svc_db", "main-db"));
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    let show = r#"echo "$DATABASE_HOST $DATABASE_NAME [$DATABASE_PASSWORD] $DATABASE_PORT""#;
    let ran = server.run(folder.path(), &["dev", "--", "sh", "-c", show]).await;
    assert!(ran.err.contains("Without a value here: DATABASE_PASSWORD."), "{}", ran.err);
    assert!(ran.err.contains("main-db is at 127.0.0.1:"), "{}", ran.err);
    let out = ran.ok();
    assert!(out.contains("127.0.0.1 shop [] ") && !out.contains("5432"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_that_is_a_file_gets_no_tunnel() {
    let vars = json!([
        var("DATABASE_URL", Some("sqlite:///data/app.db"), "service"),
        var("SMTP_HOST", Some(""), "service"),
    ]);
    let sqlite = json!({
        "engine": "sqlite", "version": "3", "username": null, "database_name": "app",
        "host": "", "port": 0, "url_without_password": "", "is_file": true,
        "folders": [{ "service_id": "svc_1", "file": "/data/app.db" }]
    });
    let server = server_with("production", vars, sqlite).await;
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    let show = r#"echo "[$DATABASE_URL] [$SMTP_HOST]""#;
    let ran = server.run(folder.path(), &["dev", "--", "sh", "-c", show]).await;
    assert!(
        ran.err.contains("main-db is a file, so there is no tunnel")
            && ran.err.contains("/data/app.db"),
        "{}",
        ran.err
    );
    assert!(ran.ok().contains("[sqlite:///data/app.db] []"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_secret_is_named() {
    let server = server("standard", json!([var("STRIPE_KEY", None, "service")])).await;
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    let ran = server.run(folder.path(), &["dev", "--", "true"]).await;
    assert_eq!(ran.code, 0);
    assert!(ran.err.contains("STRIPE_KEY") && ran.err.contains("dev.env"), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_production_database_is_not_opened_without_asking() {
    let url = var("DATABASE_URL", Some("postgres://main-db:5432/shop"), "service");
    let server = server("production", json!([url])).await;
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    let ran = server.run(folder.path(), &["dev", "--", "echo", "started"]).await;
    assert!(!ran.out.contains("started"));
    assert!(ran.fails(1).contains("--yes"));
    let out = server.run(folder.path(), &["dev", "--yes", "--", "echo", "started"]).await.ok();
    assert!(out.contains("started"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_command_comes_from_package_json() {
    let server = server("standard", json!([])).await;
    let folder = tempfile::tempdir().unwrap();
    link(&server, folder.path());
    let err = server.run(folder.path(), &["dev"]).await.fails(1);
    assert!(err.contains("podnest dev -- "), "{err}");
    let package = json!({ "name": "shop", "scripts": { "dev": "echo dev server; exit 7" } });
    std::fs::write(folder.path().join("package.json"), package.to_string()).unwrap();
    let ran = server.run(folder.path(), &["dev"]).await;
    assert!(ran.out.contains("dev server"), "{} {}", ran.out, ran.err);
    assert_ne!(ran.code, 0, "the app's failure is passed on");
}
