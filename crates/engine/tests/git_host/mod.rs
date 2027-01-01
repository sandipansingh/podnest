//! A stand-in for every Git host, which only gives out code for the right token, and an app whose
//! private code is there.
#![allow(dead_code)]

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rsa::KeySize,
    signature::RsaKeyPair,
};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, Request, StatusCode, Uri, header::AUTHORIZATION},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use podnest_actions::areas::services::{ChangeService, SourceSpec};
use podnest_api::EngineClient;
use podnest_core::new_id;
use podnest_db::{
    entities::{connections, deploys},
    kinds::{ConnectionKind, SourceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_engine::work::Every;
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::{io::AsyncWriteExt, net::TcpListener, process::Command};
use tower::ServiceExt;

use crate::world::{App, World};

/// What the stand-in wants to see before it gives out code.
pub const TOKEN: &str = "ghs-Token_4711";
pub const HOOK_SECRET: &str = "s3cret-of-the-hook";

pub static KEY: LazyLock<String> = LazyLock::new(|| {
    let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = AsDer::<Pkcs8V1Der>::as_der(&key).unwrap();
    let text = BASE64_STANDARD.encode(der.as_ref());
    format!("-----BEGIN PRIVATE KEY-----\n{text}\n-----END PRIVATE KEY-----\n")
});

/// A Git host with one private repository, whose name there is `acme/<folder>`.
pub struct Host {
    pub address: String,
    pub down: Arc<AtomicBool>,
    pub statuses: Statuses,
    /// Comments on pull requests: the method with the path, and the body.
    pub comments: Statuses,
    /// Whether the token may not write states of commits or comments.
    pub refuses: Arc<AtomicBool>,
    pub tests: Tests,
    pub pulls: Pulls,
    pub deployments: Deployments,
    /// The host's own number for the repository. 0 if it does not say it.
    pub number: Arc<AtomicU64>,
}

/// The end is empty while the test runs.
type NameAndEnd = (String, String);

/// The tests that GitHub knows of.
#[derive(Clone, Default)]
pub struct Tests {
    /// By the commit.
    of: Arc<Mutex<HashMap<String, Vec<NameAndEnd>>>>,
    /// Whether the app at GitHub may not read them.
    pub forbidden: Arc<AtomicBool>,
}

impl Tests {
    pub fn say(&self, commit: &str, tests: &[(&str, &str)]) {
        let tests = tests.iter().map(|(name, end)| (name.to_string(), end.to_string())).collect();
        self.of.lock().unwrap().insert(commit.to_owned(), tests);
    }

    fn answer(&self, commit: &str, what: &str) -> Value {
        let tests = self.of.lock().unwrap().get(commit).cloned().unwrap_or_default();
        let all = tests.iter().enumerate().map(|(id, (name, end))| {
            let running = end.is_empty();
            json!({
                "id": id, "name": name, "check_suite": { "id": id },
                "status": if running { "in_progress" } else { "completed" },
                "conclusion": (!running).then_some(end), "latest_check_runs_count": 1,
                "app": { "slug": "github-actions", "name": "GitHub Actions" },
                "html_url": format!("https://github.test/{name}"),
            })
        });
        let all: Vec<Value> = all.collect();
        match what {
            "check-suites" => json!({ "check_suites": all }),
            "check-runs" => json!({ "check_runs": all }),
            // What Podnest itself said must not count.
            "status" => json!({ "statuses": [{ "context": "podnest/x", "state": "pending" }] }),
            _ => panic!("GitHub has no {what}"),
        }
    }
}

/// What GitHub shows with the button "View deployment", the oldest first.
#[derive(Clone, Default)]
pub struct Deployments(Arc<Mutex<Vec<Deployment>>>, Arc<AtomicBool>);

#[derive(Clone)]
struct Deployment {
    about: Value,
    /// The newest first.
    states: Vec<Value>,
}

impl Deployments {
    /// The commit, the newest state and the address of each.
    pub fn all(&self) -> Vec<(String, String, String)> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let all = self.0.lock().unwrap();
        let all = all.iter().map(|one| {
            let state = one.states.first().cloned().unwrap_or_default();
            (text(&one.about["ref"]), text(&state["state"]), text(&state["environment_url"]))
        });
        all.collect()
    }

    pub fn was_asked(&self) -> bool {
        self.1.load(Ordering::Relaxed)
    }

    fn answer(&self, method: &Method, rest: &str, query: &str, body: &[u8]) -> Value {
        self.1.store(true, Ordering::Relaxed);
        let mut all = self.0.lock().unwrap();
        let told = || serde_json::from_slice::<Value>(body).unwrap();
        let show = |(id, one): (usize, &Deployment)| json!({ "id": id, "sha": one.about["ref"] });
        let id = rest.trim_start_matches('/').strip_suffix("/statuses");
        match (method.as_str(), id.map(|id| id.parse::<usize>().unwrap())) {
            ("GET", None) => {
                let task = |one: &Deployment| {
                    let task = one.about["task"].as_str().unwrap().replace(':', "%3A");
                    query.contains(&format!("task={task}&"))
                };
                all.iter().enumerate().filter(|(_, one)| task(one)).map(show).rev().collect()
            }
            ("POST", None) => {
                all.push(Deployment { about: told(), states: Vec::new() });
                show((all.len() - 1, all.last().unwrap()))
            }
            ("GET", Some(id)) => json!(all[id].states),
            (_, Some(id)) => {
                all[id].states.insert(0, told());
                json!({})
            }
            _ => panic!("GitHub has no {method} {rest}"),
        }
    }
}

/// The pull requests that GitHub knows of: whether each is open, and when it changed.
pub type Pulls = Arc<Mutex<HashMap<u64, (bool, &'static str)>>>;

/// What was told about commits: the path and the body.
pub type Statuses = Arc<Mutex<Vec<(String, Value)>>>;

#[derive(Clone)]
pub struct Serves {
    pub root: PathBuf,
    pub down: Arc<AtomicBool>,
    pub statuses: Statuses,
    /// Comments on pull requests: the method with the path, and the body.
    pub comments: Statuses,
    /// Whether the token may not write states of commits or comments.
    pub refuses: Arc<AtomicBool>,
    pub tests: Tests,
    pub pulls: Pulls,
    pub deployments: Deployments,
    /// The host's own number for the repository. 0 if it does not say it.
    pub number: Arc<AtomicU64>,
}

impl Host {
    pub async fn start(app: &App<'_>) -> Self {
        podnest_integrations::network::allow_this_machine();
        let down = Arc::new(AtomicBool::new(false));
        let statuses = Statuses::default();
        let comments = Statuses::default();
        let root = app.folder.parent().unwrap().to_owned();
        let refuses = Arc::new(AtomicBool::new(false));
        let tests = Tests::default();
        let pulls = Pulls::default();
        let deployments = Deployments::default();
        let number = Arc::new(AtomicU64::new(4711));
        let serves = Serves {
            root,
            down: down.clone(),
            statuses: statuses.clone(),
            comments: comments.clone(),
            refuses: refuses.clone(),
            tests: tests.clone(),
            pulls: pulls.clone(),
            deployments: deployments.clone(),
            number: number.clone(),
        };
        let router = Router::new().fallback(answer).with_state(serves);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { address, down, statuses, comments, refuses, tests, pulls, deployments, number }
    }
}

pub async fn answer(
    State(serves): State<Serves>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if serves.down.load(Ordering::Relaxed) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // What GitHub needs before it gives out a token. All other hosts have one from the start.
    let path = uri.path();
    if path.starts_with("/api/v3/repos/") && path.ends_with("/installation") {
        return axum::Json(json!({ "id": 7 })).into_response();
    }
    if path == "/api/v3/app/installations/7/access_tokens" {
        let wanted: Value = serde_json::from_slice(&body).unwrap();
        let checks = !wanted["permissions"]["checks"].is_null();
        if checks && serves.tests.forbidden.load(Ordering::Relaxed) {
            let words = "The permissions requested are not granted to this installation.";
            let answer = axum::Json(json!({ "message": words }));
            return (StatusCode::UNPROCESSABLE_ENTITY, answer).into_response();
        }
        return axum::Json(json!({ "token": TOKEN })).into_response();
    }
    let deployments = "/api/v3/repos/acme/shop/deployments";
    let is_state = path.contains("/statuses") && !path.starts_with(deployments);
    if method == Method::POST && is_state {
        if serves.refuses.load(Ordering::Relaxed) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let body = serde_json::from_slice(&body).unwrap();
        serves.statuses.lock().unwrap().push((path.to_owned(), body));
        return axum::Json(json!({})).into_response();
    }
    if path.ends_with("/hooks") {
        if method == Method::GET {
            return axum::Json(json!([])).into_response();
        }
        if serves.refuses.load(Ordering::Relaxed) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let body = serde_json::from_slice(&body).unwrap();
        serves.comments.lock().unwrap().push((format!("{method} {path}"), body));
        return axum::Json(json!({ "id": 12 })).into_response();
    }
    if ["/comments", "/notes", "/threads"].iter().any(|part| path.contains(part)) {
        if serves.refuses.load(Ordering::Relaxed) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let body = serde_json::from_slice(&body).unwrap();
        serves.comments.lock().unwrap().push((format!("{method} {path}"), body));
        return axum::Json(json!({ "id": 11 })).into_response();
    }
    if let Some((commit, what)) =
        path.strip_prefix("/api/v3/repos/acme/shop/commits/").and_then(|rest| rest.split_once('/'))
    {
        return axum::Json(serves.tests.answer(commit, what)).into_response();
    }
    if let Some(rest) = path.strip_prefix(deployments) {
        let query = uri.query().unwrap_or_default();
        return axum::Json(serves.deployments.answer(&method, rest, query, &body)).into_response();
    }
    if let Some(number) = path.strip_prefix("/api/v3/repos/acme/shop/pulls/") {
        let known = serves.pulls.lock().unwrap().get(&number.parse().unwrap()).copied();
        if serves.refuses.load(Ordering::Relaxed) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let Some((open, at)) = known else { return StatusCode::NOT_FOUND.into_response() };
        let state = if open { "open" } else { "closed" };
        return axum::Json(json!({ "state": state, "updated_at": at })).into_response();
    }
    let whole = [
        "/api/v3/repos/acme/shop",
        "/api/v4/projects/acme%2Fshop",
        "/api/v1/repos/acme/shop",
        "/2.0/repositories/acme/shop",
        "/acme/_apis/git/repositories/shop",
    ];
    if whole.contains(&path) {
        let number = serves.number.load(Ordering::Relaxed);
        if number == 0 {
            return StatusCode::FORBIDDEN.into_response();
        }
        // Two of them write it as a text.
        let id =
            if path.contains("_apis") { json!(format!("{number}-uuid")) } else { json!(number) };
        return axum::Json(json!({ "id": id, "uuid": format!("{{{number}}}") })).into_response();
    }
    if path == "/api/v3/repos/acme/shop/actions/runs" {
        return axum::Json(json!({ "workflow_runs": [] })).into_response();
    }
    let login = headers.get(AUTHORIZATION).and_then(|value| value.to_str().ok());
    let login = login.and_then(|login| BASE64_STANDARD.decode(login.strip_prefix("Basic ")?).ok());
    let known = login.is_some_and(|login| login.ends_with(format!(":{TOKEN}").as_bytes()));
    if !known && !path.starts_with("/public/") {
        let ask = [("www-authenticate", "Basic realm=\"private\"")];
        return (StatusCode::UNAUTHORIZED, ask).into_response();
    }
    // Files in Git LFS. A test puts them into the folder `lfs`.
    if let Some(id) = path.strip_prefix("/acme/lfs/") {
        return fs::read(serves.root.join("lfs").join(id)).unwrap().into_response();
    }
    if path.ends_with("/info/lfs/objects/batch") {
        let wanted: Value = serde_json::from_slice(&body).unwrap();
        let host = headers["host"].to_str().unwrap();
        let objects = wanted["objects"].as_array().unwrap().iter().map(|object| {
            let href = format!("http://{host}/acme/lfs/{}", object["oid"].as_str().unwrap());
            json!({ "oid": object["oid"], "actions": { "download": { "href": href } } })
        });
        return axum::Json(json!({ "objects": objects.collect::<Vec<_>>() })).into_response();
    }
    if let Some(start) = path.strip_prefix("/2.0/repositories/acme/shop/commit/") {
        let folder = serves.root.join("shop");
        let whole = crate::world::git(&folder, &["rev-parse", &format!("{start}^{{commit}}")]);
        return axum::Json(json!({ "hash": whole })).into_response();
    }
    // `/acme/shop.git/info/refs`, or `/acme/_git/shop/info/refs` at Azure DevOps.
    let path = path
        .trim_start_matches("/public/")
        .trim_start_matches("/acme/")
        .trim_start_matches("_git/");
    let (name, rest) = path.split_once('/').unwrap();
    let folder = format!("/{}/.git/{rest}", name.trim_end_matches(".git"));
    backend(&serves.root, &folder, method, &uri, &headers, &body).await
}

/// The program that Git ships for serving repositories over HTTP.
pub async fn backend(
    root: &Path,
    path: &str,
    method: Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Response {
    let header = |name: &str| headers.get(name).map_or("", |value| value.to_str().unwrap());
    let mut program = Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REQUEST_METHOD", method.as_str())
        .env("PATH_INFO", path)
        .env("QUERY_STRING", uri.query().unwrap_or_default())
        .env("CONTENT_TYPE", header("content-type"))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
        .env("GIT_PROTOCOL", header("git-protocol"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    program.stdin.take().unwrap().write_all(body).await.unwrap();
    let out = program.wait_with_output().await.unwrap().stdout;
    let end = out.windows(4).position(|part| part == b"\r\n\r\n").unwrap();
    let mut answer = Response::builder();
    for line in std::str::from_utf8(&out[..end]).unwrap().lines() {
        let (name, value) = line.split_once(": ").unwrap();
        answer = match name {
            "Status" => answer.status(&value[..3]),
            _ => answer.header(name, value),
        };
    }
    answer.body(Body::from(out[end + 4..].to_vec())).unwrap()
}

pub fn sign(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// The settings of a connection to the stand-in.
pub fn settings(provider: &str, host: &Host, repo: &str) -> Value {
    let url = &host.address;
    let mut settings = match provider {
        "github" => json!({ "url": url, "app_id": "4711", "private_key": *KEY }),
        "plain" => json!({ "url": format!("{url}/{repo}.git"), "password": TOKEN }),
        "gitlab" | "gitea" | "forgejo" => json!({ "url": url, "token": TOKEN }),
        "azure_devops" => json!({ "url": url, "token": TOKEN }),
        "bitbucket" => json!({ "url": url, "email": "ada@acme.test", "api_token": TOKEN }),
        _ => panic!("no stand-in for {provider}"),
    };
    settings["hook_secret"] = json!(HOOK_SECRET);
    settings
}

/// The message of each host, cut to what counts, as in their own docs.
pub fn message(provider: &str, secret: &str, repo: &str, branch: &str, commit: &str) -> Sent {
    // A tag is written with its whole name.
    let whole = branch.starts_with("refs/");
    let name = if whole { branch.to_owned() } else { format!("refs/heads/{branch}") };
    let head = json!({ "id": commit, "message": "from the push", "author": { "name": "Ada" } });
    let common = json!({
        "ref": name, "after": commit, "repository": { "full_name": repo }, "head_commit": head,
    });
    let body = match provider {
        "github" | "plain" | "gitea" | "forgejo" => common,
        "gitlab" => json!({
            "object_kind": if whole { "tag_push" } else { "push" }, "ref": name, "checkout_sha": commit,
            "project": { "path_with_namespace": repo }, "commits": [head],
        }),
        "azure_devops" => {
            let (project, repo) = repo.split_once('/').unwrap();
            json!({ "eventType": "git.push", "resource": {
                "refUpdates": [{ "name": name, "newObjectId": commit }],
                "repository": { "name": repo, "project": { "name": project } },
                "commits": [{ "commitId": commit, "comment": "from the push" }],
            }})
        }
        "bitbucket" => json!({
            "repository": { "full_name": repo },
            "push": { "changes": [{ "new": {
                "type": if whole { "tag" } else { "branch" },
                "name": branch.trim_start_matches("refs/tags/"),
                "target": { "hash": commit, "message": "from the push\n" },
            }}]},
        }),
        _ => panic!("no message of {provider}"),
    };
    let event = if provider == "bitbucket" { "repo:push" } else { "push" };
    signed(provider, secret, event, &body)
}

/// The message about a branch that was deleted.
pub fn deleted_message(provider: &str, secret: &str, repo: &str, branch: &str) -> Sent {
    let none = "0".repeat(40);
    if provider == "bitbucket" {
        let old = json!({ "type": "branch", "name": branch });
        let body = json!({
            "repository": { "full_name": repo },
            "push": { "changes": [{ "old": old, "new": null }] },
        });
        return signed(provider, secret, "repo:push", &body);
    }
    if provider == "gitlab" {
        let body = json!({
            "object_kind": "push", "ref": format!("refs/heads/{branch}"), "after": none,
            "checkout_sha": null, "project": { "path_with_namespace": repo }, "commits": [],
        });
        return signed(provider, secret, "push", &body);
    }
    message(provider, secret, repo, branch, &none)
}

/// A pull request at the host.
#[derive(Clone)]
pub struct Pull<'a> {
    pub number: u64,
    pub branch: &'a str,
    pub commit: &'a str,
    /// The repository with the change.
    pub from: &'a str,
    pub open: bool,
    /// When it changed, by the host's clock.
    pub at: Option<&'a str>,
}

/// The message about a pull request that is new or has a new commit, or was closed.
pub fn pull_message(provider: &str, secret: &str, repo: &str, pull: &Pull) -> Sent {
    let Pull { number, branch, commit, from, open, at } = *pull;
    let title = "Make it blue";
    let mut event = "pull_request";
    let body = match provider {
        "github" | "gitea" | "forgejo" => json!({
            "action": match (open, provider) {
                (false, _) => "closed",
                (true, "github") => "synchronize",
                (true, _) => "synchronized",
            },
            "number": number,
            "repository": { "full_name": repo },
            "pull_request": {
                "title": title,
                "state": if open { "open" } else { "closed" },
                "user": { "login": "ada" },
                "updated_at": at,
                "head": { "ref": branch, "sha": commit, "repo": { "full_name": from } },
                "base": { "ref": "main", "sha": commit, "repo": { "full_name": repo } },
            },
        }),
        "gitlab" => json!({
            "object_kind": "merge_request",
            "project": { "path_with_namespace": repo },
            "object_attributes": {
                "iid": number, "title": title, "source_branch": branch, "target_branch": "main",
                "action": if open { "update" } else { "close" },
                "state": if open { "opened" } else { "closed" },
                "source_project_id": if from == repo { 1 } else { 2 }, "target_project_id": 1,
                "last_commit": { "id": commit }, "oldrev": commit,
            },
        }),
        "azure_devops" => {
            let (project, name) = repo.split_once('/').unwrap();
            let mut body = json!({ "eventType": "git.pullrequest.updated", "resource": {
                "repository": { "name": name, "project": { "name": project } },
                "pullRequestId": number, "title": title,
                "status": if open { "active" } else { "completed" },
                "sourceRefName": format!("refs/heads/{branch}"),
                "targetRefName": "refs/heads/main",
                "lastMergeSourceCommit": { "commitId": commit },
            }});
            if from != repo {
                body["resource"]["forkSource"] = json!({ "name": "refs/heads/main" });
            }
            body
        }
        "bitbucket" => {
            event = if open { "pullrequest:updated" } else { "pullrequest:fulfilled" };
            json!({
                "repository": { "full_name": repo },
                "pullrequest": {
                    "id": number, "title": title,
                    "state": if open { "OPEN" } else { "MERGED" },
                    "source": {
                        "branch": { "name": branch }, "repository": { "full_name": from },
                        // Bitbucket sends only the start of it.
                        "commit": { "hash": &commit[..12] },
                    },
                    "destination": { "branch": { "name": "main" } },
                },
            })
        }
        _ => panic!("no pull requests at {provider}"),
    };
    signed(provider, secret, event, &body)
}

fn signed(provider: &str, secret: &str, event: &str, body: &Value) -> Sent {
    let body = body.to_string();
    let signature = sign(secret, &body);
    let headers = match provider {
        "github" => vec![
            ("x-github-event", event.to_owned()),
            ("x-github-hook-installation-target-id", "4711".to_owned()),
            ("x-hub-signature-256", format!("sha256={signature}")),
        ],
        "plain" => vec![("x-hub-signature-256", format!("sha256={signature}"))],
        "gitlab" => vec![("x-gitlab-token", secret.to_owned())],
        "gitea" => vec![("x-gitea-event", event.into()), ("x-gitea-signature", signature)],
        "forgejo" => vec![("x-forgejo-event", event.into()), ("x-forgejo-signature", signature)],
        "azure_devops" => {
            let login = BASE64_STANDARD.encode(format!("podnest:{secret}"));
            vec![("authorization", format!("Basic {login}"))]
        }
        "bitbucket" => vec![
            ("x-event-key", event.to_owned()),
            ("x-hub-signature", format!("sha256={signature}")),
        ],
        _ => panic!("no message of {provider}"),
    };
    Sent { headers, body }
}

pub struct Sent {
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

async fn change_source(world: &World, service_id: &str, source: SourceSpec) {
    let mut change = ChangeService::new(service_id);
    change.source = Some(source);
    world.act(change).await;
}

/// An app whose private code is at the stand-in of a Git host.
pub struct Shop<'a> {
    pub world: &'a World,
    pub app: App<'a>,
    pub host: Host,
    pub provider: &'static str,
    pub connection: String,
    pub repo: String,
}

impl<'a> Shop<'a> {
    pub async fn new(world: &'a World, provider: &'static str) -> Self {
        let app = world.app("shop").await;
        let repo = "acme/shop".to_owned();
        let host = Host::start(&app).await;
        // Not with the action, because that refuses the address of this machine.
        let connection = new_id("con");
        let plain = settings(provider, &host, &repo).to_string();
        let place = format!("connections:{connection}");
        let row = connections::ActiveModel {
            id: Set(connection.clone()),
            team_id: Set(world.team.id.clone()),
            kind: Set(ConnectionKind::Git),
            provider: Set(provider.into()),
            name: Set(provider.into()),
            settings_sealed: Set(world.cx.secrets.seal(plain.as_bytes(), &place).unwrap().into()),
            status: Set("unchecked".into()),
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let kind = if provider == "github" { SourceKind::Github } else { SourceKind::Git };
        let mut source = SourceSpec::of(kind);
        source.connection_id = Some(connection.clone());
        source.repo = Some(repo.clone());
        source.branch = Some("main".into());
        change_source(world, &app.id, source).await;
        // So that the images are removed with the world.
        let images = app.folder.parent().unwrap().join("images").join(&app.id);
        fs::create_dir_all(images).unwrap();
        Self { world, app, host, provider, connection, repo }
    }

    /// Changes what of the repository deploys.
    pub async fn follow(&self, change: impl FnOnce(&mut SourceSpec)) {
        let source = SourceSpec::find(self.world.cx.db.read(), &self.app.id).await.unwrap();
        let mut source = source.unwrap();
        change(&mut source);
        change_source(self.world, &self.app.id, source).await;
    }

    /// Someone pushes a tag for the newest commit, and the host tells about it.
    pub async fn tagged(&self, tag: &str) {
        crate::world::git(&self.app.folder, &["tag", "-a", "-m", "a release", tag]);
        let commit = crate::world::git(&self.app.folder, &["rev-parse", "HEAD"]);
        let answer = self.send(self.message(&format!("refs/tags/{tag}"), &commit)).await;
        assert_eq!(answer.0, 200, "{}", answer.1);
        self.world.finish().await;
    }

    pub fn message(&self, branch: &str, commit: &str) -> Sent {
        message(self.provider, HOOK_SECRET, &self.repo, branch, commit)
    }

    /// Sends a message to `web`, and gives its answer.
    pub async fn send(&self, message: Sent) -> (u16, Value) {
        let path = match self.provider {
            "github" => "github".to_owned(),
            _ => format!("git/{}", self.connection),
        };
        let mut request = Request::post(format!("/api/v1/hooks/{path}"))
            .header("content-type", "application/json");
        for (name, value) in message.headers {
            request = request.header(name, value);
        }
        // Nobody listens at this address. The test does the work of `engine` itself.
        let engine = EngineClient::new(&self.world.config.engine_socket);
        let web = podnest_api::app(self.world.cx.clone(), engine, &self.world.config).0;
        let answer = web.oneshot(request.body(Body::from(message.body)).unwrap()).await.unwrap();
        let status = answer.status().as_u16();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    /// The host tells about a commit, and all work that is due gets done.
    pub async fn pushed(&self, commit: &str) {
        let answer = self.send(self.message("main", commit)).await;
        assert_eq!(answer, (200, json!({ "accepted": true })));
        self.world.finish().await;
    }

    pub async fn deploys(&self) -> Vec<deploys::Model> {
        deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&self.app.id))
            .order_by_asc(deploys::Column::Number)
            .all(self.world.cx.db.read())
            .await
            .unwrap()
    }

    /// Waits until visitors get this. Right after a change, Caddy may still be making the
    /// certificate of a new site, or answer once more with the old version.
    pub async fn shows(&self, path: &str, text: &str) {
        self.shows_at("shop.apps.test", path, text).await;
    }

    pub async fn shows_at(&self, host: &str, path: &str, text: &str) {
        let start = std::time::Instant::now();
        loop {
            let answer = self.world.visit(host, path).await;
            if answer.as_ref().is_ok_and(|answer| *answer == (200, text.to_owned())) {
                return;
            }
            if start.elapsed() >= Duration::from_secs(5) {
                panic!("not {text}: {answer:?}\n{}", self.world.trouble().await);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Runs a check again that `engine` does on every start and later by the clock, and the jobs that
    /// it orders.
    pub async fn check(&self, name: &str) {
        self.order(name).await;
        self.world.finish().await;
    }

    /// Only the check itself, so that its jobs still wait.
    pub async fn order(&self, name: &str) {
        let check = inventory::iter::<Every>.into_iter().find(|check| check.name == name).unwrap();
        (check.run)(self.world.engine.clone()).await.unwrap();
    }

    /// Lets all the time pass in which Podnest looks again.
    pub async fn wait(&self) {
        for _ in 0..6 {
            self.world.team.clock.advance(Duration::from_secs(300));
            self.world.finish().await;
        }
    }
}
