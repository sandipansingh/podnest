#![cfg(unix)] // The tests press Ctrl-C with a Unix signal.
mod common;

use std::{path::Path, process::Stdio, time::Duration};

use common::{KEY, Server, app};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::timeout,
};

const SOON: Duration = Duration::from_secs(30);

fn database(id: &str, name: &str, slug: &str) -> Value {
    let mut database = app(id, name);
    database["kind"] = json!("database");
    database["slug"] = json!(slug);
    database
}

/// A server with one PostgreSQL, which says that it listens on this port.
async fn server(kind: &str, port: u16) -> Server {
    let server = Server::start().await;
    // An app may have the same name.
    server.list(
        "GET /services",
        json!([app("svc_1", "main-db"), database("svc_db", "main-db", "main-db-x1")]),
    );
    server.on(
        "GET /environments/env_1",
        200,
        json!({ "id": "env_1", "project_id": "prj_1", "name": kind, "kind": kind }),
    );
    server.on(
        "GET /databases/svc_db/connection",
        200,
        json!({
            "engine": "postgres", "version": "17", "username": "shop", "database_name": "orders",
            "host": "main-db-x1", "port": port,
            "url_without_password": format!("postgres://shop:PASSWORD@main-db-x1:{port}/orders")
        }),
    );
    server
}

/// A database that answers `ping`.
async fn answering() -> std::net::SocketAddr {
    let database = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = database.local_addr().unwrap();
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
    at
}

async fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port()
}

/// Starts `podnest db` and reads what it prints up to the address.
async fn open(server: &Server, folder: &Path, args: &[&str]) -> (Child, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_podnest"))
        .arg("db")
        .args(args)
        .current_dir(folder)
        .env("PODNEST_URL", &server.url)
        .env("PODNEST_API_KEY", KEY)
        .env("PODNEST_CONFIG_DIR", folder.join(".podnest-config"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut shown = String::new();
    while !shown.contains("postgres://") {
        let line = timeout(SOON, lines.next_line()).await.expect("30 s").unwrap();
        shown += &(line.expect("it ended too early") + "\n");
    }
    (child, shown)
}

async fn answers(port: u16) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut answer = String::new();
    timeout(SOON, stream.read_to_string(&mut answer)).await.expect("30 s").unwrap();
    assert_eq!(answer, "pong from the database");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_is_open_until_ctrl_c() {
    let server = server("standard", 5432).await;
    server.tunnel_to(answering().await);
    let folder = tempfile::tempdir().unwrap();
    let port = free_port().await;
    let (mut child, shown) =
        open(&server, folder.path(), &["main-db", "--port", &port.to_string()]).await;
    for part in ["127.0.0.1", "shop", "orders"] {
        assert!(shown.contains(part), "{shown}");
    }
    assert!(
        shown.contains(&format!("postgres://shop:PASSWORD@127.0.0.1:{port}/orders")),
        "{shown}"
    );
    // A program such as DBeaver opens several connections.
    tokio::join!(answers(port), answers(port));

    let id = child.id().unwrap().to_string();
    assert!(Command::new("kill").args(["-INT", &id]).status().await.unwrap().success());
    let ended = timeout(SOON, child.wait()).await.expect("Ctrl-C ends it").unwrap();
    assert_eq!(ended.code(), Some(0));
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    assert_eq!(server.changes(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_port_it_takes_the_usual_one_or_a_free_one() {
    let usual = free_port().await;
    let server = server("standard", usual).await;
    server.tunnel_to(answering().await);
    let folder = tempfile::tempdir().unwrap();
    let (_first, shown) = open(&server, folder.path(), &["main-db-x1"]).await;
    assert!(shown.contains(&format!("@127.0.0.1:{usual}/")), "{shown}");
    answers(usual).await;

    let (_second, shown) = open(&server, folder.path(), &["svc_db"]).await;
    assert!(!shown.contains(&format!("@127.0.0.1:{usual}/")), "{shown}");
    let port = shown.split("@127.0.0.1:").nth(1).unwrap().split('/').next().unwrap();
    answers(port.parse().unwrap()).await;

    let port = usual.to_string();
    let err = server.run(folder.path(), &["db", "main-db", "--port", &port]).await.fails(1);
    assert!(err.contains(&port) && err.contains("--port"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_production_database_is_not_opened_without_asking() {
    let server = server("production", 5432).await;
    let folder = tempfile::tempdir().unwrap();
    let ran = server.run(folder.path(), &["db", "main-db", "--port", "0"]).await;
    assert!(!ran.out.contains("127.0.0.1"), "{}", ran.out);
    let err = ran.fails(1);
    assert!(err.contains("production") && err.contains("--yes"), "{err}");
    let (_child, shown) = open(&server, folder.path(), &["main-db", "--port", "0", "--yes"]).await;
    assert!(shown.contains("@127.0.0.1:") && !shown.contains(":0/"), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_name_or_a_file_is_explained() {
    let server = Server::start().await;
    server.list(
        "GET /services",
        json!([
            app("svc_1", "shop"),
            database("svc_a", "main", "main-a1"),
            database("svc_b", "main", "main-b2"),
            database("svc_file", "notes", "notes-c3"),
        ]),
    );
    server.on(
        "GET /databases/svc_file/connection",
        200,
        json!({
            "engine": "sqlite", "version": "3", "username": null, "database_name": "app",
            "host": "", "port": 0, "url_without_password": "", "is_file": true, "folders": []
        }),
    );
    let folder = tempfile::tempdir().unwrap();
    let fails = async |name| server.run(folder.path(), &["db", name]).await.fails(1);
    assert!(fails("shop").await.contains("no database named shop"));
    let several = fails("main").await;
    assert!(several.contains("main-a1") && several.contains("main-b2"), "{several}");
    assert!(fails("notes").await.contains("is a file"));
}
