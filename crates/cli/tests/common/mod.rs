//! A stand-in for a Podnest server, and a way to run `podnest` against it.
//!
//! Every request is checked against the saved API description, so the tests fail if the program
//! uses an address that Podnest does not have.
#![allow(dead_code)] // Not every test file uses everything.

use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
};

use axum::{
    body::Bytes,
    extract::{
        FromRequestParts, Request, State,
        ws::{Message, WebSocketUpgrade},
    },
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

pub const KEY: &str = "pn_test-key";

/// Agreed with the threads that build them, but not in the API description yet. The description
/// does not name its own address.
const ASKED_FOR: [&str; 1] = ["GET /openapi.json"];

#[derive(Clone, Debug)]
pub struct Seen {
    /// Like `POST /projects`, without the query.
    pub line: String,
    pub query: String,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// The status, the content type and the body.
type Answer = (u16, &'static str, String);

#[derive(Default)]
struct Inner {
    answers: Mutex<HashMap<String, VecDeque<Answer>>>,
    seen: Mutex<Vec<Seen>>,
    /// Where the tunnel leads.
    database: Mutex<Option<SocketAddr>>,
}

#[derive(Clone)]
pub struct Server {
    pub url: String,
    inner: Arc<Inner>,
}

impl Server {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let inner = Arc::new(Inner::default());
        let app = axum::Router::new().fallback(answer).with_state(inner.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, inner }
    }

    /// Several answers for one line are given one after the other. The last one stays.
    pub fn on(&self, line: &str, status: u16, body: Value) -> &Self {
        self.answer(line, status, "application/json", body.to_string())
    }

    pub fn list(&self, line: &str, items: Value) -> &Self {
        self.on(line, 200, json!({ "items": items, "next": null }))
    }

    pub fn done(&self, line: &str, id: &str) -> &Self {
        self.on(line, 200, json!({ "id": id, "audit_event_id": "aud_1" }))
    }

    pub fn log(&self, line: &str, texts: &[&str]) -> &Self {
        let event = |text: &&str| {
            let line = json!({ "at_ms": 1, "source": "build", "stream": "out", "text": text });
            format!(": still here\n\ndata: {line}\n\n")
        };
        self.answer(line, 200, "text/event-stream", texts.iter().map(event).collect())
    }

    fn answer(&self, line: &str, status: u16, kind: &'static str, body: String) -> &Self {
        let mut answers = self.inner.answers.lock().unwrap();
        answers.entry(line.to_owned()).or_default().push_back((status, kind, body));
        drop(answers);
        self
    }

    pub fn tunnel_to(&self, database: SocketAddr) {
        *self.inner.database.lock().unwrap() = Some(database);
    }

    pub fn seen(&self, line: &str) -> Vec<Seen> {
        let seen = self.inner.seen.lock().unwrap();
        seen.iter().filter(|seen| seen.line == line).cloned().collect()
    }

    /// Everything that was asked to change.
    pub fn changes(&self) -> Vec<String> {
        let seen = self.inner.seen.lock().unwrap();
        seen.iter().map(|seen| seen.line.clone()).filter(|line| !line.starts_with("GET")).collect()
    }

    /// Runs `podnest` in this folder, signed in to this server.
    pub async fn run(&self, folder: &Path, args: &[&str]) -> Ran {
        let key = [("PODNEST_URL", &*self.url), ("PODNEST_API_KEY", KEY)];
        podnest(folder, args, &key, "").await
    }
}

fn error(status: u16, code: &str, message: &str) -> Response {
    let body = json!({ "error": { "code": code, "message": message, "field": null } });
    let status = axum::http::StatusCode::from_u16(status).unwrap();
    (status, axum::Json(body)).into_response()
}

async fn answer(State(inner): State<Arc<Inner>>, request: Request) -> Response {
    let (mut parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let Some(path) = path.strip_prefix("/api/v1") else {
        return error(404, "not_found", "No such address.");
    };
    let line = format!("{} {path}", parts.method);
    assert!(is_known(&line), "{line} is not in the API description");
    let header = |name: &str| {
        let value = parts.headers.get(name).and_then(|value| value.to_str().ok());
        value.unwrap_or_default().to_owned()
    };
    if path != "/system/health" && header("authorization") != format!("Bearer {KEY}") {
        return error(401, "signed_out", "Sign in first.");
    }
    let content_type = header("content-type");
    let query = parts.uri.query().unwrap_or_default().to_owned();
    let database = *inner.database.lock().unwrap();
    if path.ends_with("/tunnel")
        && let Some(database) = database
    {
        let socket = WebSocketUpgrade::from_request_parts(&mut parts, &()).await.unwrap();
        return socket.on_upgrade(move |socket| tunnel(socket, database));
    }
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec();
    inner.seen.lock().unwrap().push(Seen { line: line.clone(), query, content_type, body });
    let mut answers = inner.answers.lock().unwrap();
    let Some(queue) = answers.get_mut(&line) else {
        return error(501, "not_built_yet", "This is planned, but not built yet.");
    };
    let next = if queue.len() > 1 { queue.pop_front() } else { queue.front().cloned() };
    let (status, kind, body) = next.unwrap();
    let status = axum::http::StatusCode::from_u16(status).unwrap();
    (status, [("content-type", kind)], body).into_response()
}

fn is_known(line: &str) -> bool {
    let (method, path) = line.split_once(' ').unwrap();
    let fits = |known: &str| {
        let (known, path): (Vec<_>, Vec<_>) =
            (known.split('/').collect(), path.split('/').collect());
        known.len() == path.len()
            && known.iter().zip(path).all(|(known, part)| known.starts_with('{') || *known == part)
    };
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dashboard/src/api/openapi.json");
    let api: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let method = method.to_lowercase();
    api["paths"]
        .as_object()
        .unwrap()
        .iter()
        .any(|(known, item)| fits(known) && !item[&method].is_null())
        || ASKED_FOR.iter().any(|asked| {
            let (asked_method, known) = asked.split_once(' ').unwrap();
            asked_method.to_lowercase() == method && fits(known)
        })
}

async fn tunnel(socket: axum::extract::ws::WebSocket, database: SocketAddr) {
    let (mut to_client, mut from_client) = socket.split();
    let (mut from_database, mut to_database) =
        TcpStream::connect(database).await.unwrap().into_split();
    let up = async {
        while let Some(Ok(message)) = from_client.next().await {
            if let Message::Binary(bytes) = message {
                to_database.write_all(&bytes).await.unwrap();
            }
        }
    };
    let down = async {
        let mut bytes = [0; 1024];
        while let Ok(count @ 1..) = from_database.read(&mut bytes).await {
            let bytes = Bytes::copy_from_slice(&bytes[..count]);
            to_client.send(Message::Binary(bytes)).await.unwrap();
        }
    };
    tokio::select! { () = up => {}, () = down => {} }
}

pub struct Ran {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Ran {
    #[track_caller]
    pub fn ok(self) -> String {
        assert_eq!(self.code, 0, "out: {}\nerr: {}", self.out, self.err);
        self.out
    }

    #[track_caller]
    pub fn fails(self, code: i32) -> String {
        assert_eq!(self.code, code, "out: {}\nerr: {}", self.out, self.err);
        self.err
    }
}

/// `podnest` with only these env vars, so that the machine's own sign-in is never used.
pub async fn podnest(folder: &Path, args: &[&str], env: &[(&str, &str)], input: &str) -> Ran {
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_podnest"))
        .args(args)
        .current_dir(folder)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap())
        // Without these, no program can use the network or temporary files on Windows.
        .envs(
            ["SystemRoot", "TEMP"]
                .into_iter()
                .filter_map(|name| Some((name, std::env::var(name).ok()?))),
        )
        .env("PODNEST_CONFIG_DIR", folder.join(".podnest-config"))
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // It may have ended already without reading.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes()).await;
    let time = std::time::Duration::from_secs(30);
    let out = tokio::time::timeout(time, child.wait_with_output()).await.expect("30 s").unwrap();
    Ran {
        code: out.status.code().unwrap_or(-1),
        out: String::from_utf8(out.stdout).unwrap(),
        err: String::from_utf8(out.stderr).unwrap(),
    }
}

pub fn app(id: &str, name: &str) -> Value {
    json!({
        "id": id, "environment_id": "env_1", "project_id": "prj_1", "server_id": "srv_local",
        "kind": "app", "name": name, "slug": name, "url": format!("https://{name}.example.com"),
        "settings": { "port": null }, "source": { "kind": "upload", "root_dir": "", "watch_paths": [] },
        "live_deploy_id": null, "auto_deploy_paused_at": null, "created_at": 1
    })
}

pub fn deploy(state: &str, live: bool) -> Value {
    json!({
        "id": "dep_1", "service_id": "svc_1", "number": 7, "state": state, "live": live,
        "reason": null, "commit_sha": null, "commit_message": null, "branch": null,
        "trigger": "api", "actor_id": null, "created_at": 1
    })
}

/// Makes the folder belong to the app `svc_1`.
pub fn link(server: &Server, folder: &Path) {
    std::fs::create_dir_all(folder.join(".podnest")).unwrap();
    let link = json!({ "server": server.url, "service_id": "svc_1" });
    std::fs::write(folder.join(".podnest/link.json"), link.to_string()).unwrap();
}
