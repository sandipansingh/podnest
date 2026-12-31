//! `podnest mcp`, as an AI app starts it: it writes to the input and reads the output.
mod common;

use common::{KEY, Server, podnest};
use serde_json::{Value, json};

async fn server(for_ai: bool) -> Server {
    let server = Server::start().await;
    let key = json!({ "id": "key_1", "team_id": "team_1", "for_ai": for_ai });
    server.on("GET /api-keys/current", 200, key);
    server.on("GET /openapi.json", 200, json!({ "openapi": "3.1.0", "paths": {} }));
    server.on("GET /system/version", 200, json!({}));
    server
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ai_app_can_talk_to_it() {
    let server = server(true).await;
    let folder = tempfile::tempdir().unwrap();
    let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "test", "version": "1" } } });
    let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let env = [("PODNEST_API_KEY", KEY)];
    let input = format!("{hello}\n{ready}\n");
    let out = podnest(folder.path(), &["mcp", &server.url], &env, &input).await.ok();
    // The AI app understands nothing but JSON there.
    let lines: Vec<Value> =
        out.lines().map(|line| serde_json::from_str(line).expect("only JSON")).collect();
    assert_eq!(lines[0]["id"], 1);
    assert!(lines[0]["result"]["capabilities"]["tools"].is_object(), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_persons_own_key_is_never_used() {
    let server = server(false).await;
    let folder = tempfile::tempdir().unwrap();
    podnest(folder.path(), &["login", &server.url], &[], KEY).await.ok();
    let ran = podnest(folder.path(), &["mcp", &server.url], &[], "").await;
    assert_eq!(ran.out, "");
    assert!(ran.fails(1).contains("PODNEST_API_KEY"));
    assert!(server.seen("GET /api-keys/current").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_is_not_for_an_ai_is_refused() {
    let server = server(false).await;
    let folder = tempfile::tempdir().unwrap();
    let ran = server.run(folder.path(), &["mcp"]).await;
    assert_eq!(ran.out, "");
    assert!(ran.fails(1).contains("not made for an AI"));
}
