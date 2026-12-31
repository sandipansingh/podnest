//! A test AI app, connected to the MCP server, which talks to an API over a real network port.
#![allow(dead_code)] // Not every test file uses everything.

use axum::{
    Json, Router,
    extract::Request,
    middleware::{Next, from_fn},
    response::IntoResponse,
    routing::get,
};
use podnest_mcp::Server;
use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, Tool},
    service::RunningService,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

pub struct Ai(RunningService<RoleClient, ()>);

impl Ai {
    pub async fn connect(url: &str, key: &str) -> Self {
        let server = Server::connect(url, key.into()).await.unwrap();
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move { server.serve_on(theirs).await.unwrap() });
        Self(().serve(ours).await.unwrap())
    }

    pub async fn tools(&self) -> Vec<Tool> {
        self.0.list_all_tools().await.unwrap()
    }

    pub fn instructions(&self) -> String {
        self.0.peer_info().unwrap().instructions.clone().unwrap()
    }

    /// The text of the answer, and whether it is an error.
    pub async fn call(&self, tool: &str, arguments: Value) -> (String, bool) {
        let arguments = arguments.as_object().unwrap().clone();
        let call = CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments);
        let answer = self.0.call_tool(call).await.unwrap();
        let text: Vec<_> =
            answer.content.iter().map(|block| block.as_text().unwrap().text.clone()).collect();
        (text.join("\n"), answer.is_error == Some(true))
    }

    pub async fn ok(&self, tool: &str, arguments: Value) -> String {
        let (text, failed) = self.call(tool, arguments).await;
        assert!(!failed, "{text}");
        text
    }

    pub async fn fails(&self, tool: &str, arguments: Value) -> String {
        let (text, failed) = self.call(tool, arguments).await;
        assert!(failed, "{text}");
        text
    }
}

/// The JSON between the two marks around data.
pub fn data(text: &str) -> Value {
    let start = text.find("<data-").unwrap_or_else(|| panic!("no data: {text}"));
    let mark = text[start + 1..].split('>').next().unwrap();
    let inside = text[start..].strip_prefix(&format!("<{mark}>")).unwrap();
    let inside = inside.split(&format!("</{mark}>")).next().unwrap();
    serde_json::from_str(inside).unwrap_or_else(|_| panic!("not JSON: {inside}"))
}

/// Serves the router on a free port and returns its address.
pub async fn serve(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// Stands in for `GET /api-keys/current` until the thread for API keys has built it.
pub fn with_current_key(router: Router, key: Value) -> Router {
    router.layer(from_fn(move |request: Request, next: Next| {
        let key = key.clone();
        async move {
            match request.uri().path() {
                "/api/v1/api-keys/current" => Json(key).into_response(),
                _ => next.run(request).await,
            }
        }
    }))
}

pub fn ai_key() -> Value {
    json!({ "id": "key_1", "team_id": "team_1", "name": "AI", "permissions": ["*.read"],
        "for_ai": true })
}

/// An API with a few operations that the real one does not have yet, described as it will be.
pub fn stand_in(routes: Router, paths: Value) -> Router {
    let description = json!({ "openapi": "3.1.0", "paths": paths, "components": { "schemas": {
        "NewThing": { "type": "object", "required": ["name"], "properties": {
            "name": { "type": "string" }, "inner": { "$ref": "#/components/schemas/Inner" } } },
        "Inner": { "type": "object", "properties": {
            "again": { "$ref": "#/components/schemas/Inner" }, "size": { "type": "integer" } } },
    } } });
    let api = routes.route("/openapi.json", get(async move || Json(description)));
    with_current_key(Router::new().nest("/api/v1", api), ai_key())
}
