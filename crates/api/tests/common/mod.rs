//! A `web` without a network: requests go straight into the router.
#![allow(dead_code)] // Not every test file uses everything.

use std::{path::Path, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    http::Request,
    response::Response,
    routing::{get, post},
};
use http_body_util::BodyExt;
use podnest_actions::{Actor, Cx, testing::Team};
use podnest_api::{EngineClient, app, guard};
use podnest_core::{Config, new_id};
use podnest_db::{
    Db,
    entities::{members, sessions, teams},
    sea_orm::{ActiveValue::Set, EntityTrait},
};
use serde_json::{Value, json};
use tokio::time::timeout;
use tower::ServiceExt;

pub struct Web {
    pub router: Router,
    pub cx: Cx,
    pub folder: Arc<tempfile::TempDir>,
}

async fn whole(answer: Response) -> Vec<u8> {
    answer.into_body().collect().await.unwrap().to_bytes().to_vec()
}

/// A live log never ends, so this reads until nothing comes for a second.
async fn start_of(mut body: Body) -> Vec<u8> {
    let mut start = Vec::new();
    while let Ok(Some(Ok(part))) = timeout(Duration::from_secs(1), body.frame()).await {
        start.extend_from_slice(part.data_ref().map_or(&[], |data| data));
    }
    start
}

pub struct Reply {
    pub status: u16,
    pub cookie: Option<String>,
    pub cookies: Vec<String>,
    /// Where a redirect goes.
    pub location: String,
    pub text: String,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_else(|_| panic!("not JSON: {}", self.text))
    }

    #[track_caller]
    pub fn is(self, status: u16) -> Value {
        assert_eq!(self.status, status, "{}", self.text);
        if self.text.is_empty() { Value::Null } else { self.json() }
    }

    #[track_caller]
    pub fn fails(self, status: u16, code: &str) -> String {
        let body = self.is(status);
        assert_eq!(body["error"]["code"], code, "{body}");
        body["error"]["message"].as_str().unwrap().to_owned()
    }
}

pub fn config(folder: &Path) -> Config {
    Config {
        data_dir: folder.to_owned(),
        engine_socket: folder.join("engine.sock"),
        dashboard_domain: Some("deploy.example.com".to_owned()),
        apps_domain: Some("apps.example.com".to_owned()),
        tls_internal: true,
        certificate_email: None,
        proxies: Vec::new(),
        ..Config::default()
    }
}

impl Web {
    pub fn new(cx: &Cx) -> Self {
        Self::with_config(cx, |_| ())
    }

    pub fn with_config(cx: &Cx, change: impl FnOnce(&mut Config)) -> Self {
        let folder = Arc::new(tempfile::tempdir().unwrap());
        let mut config = config(folder.path());
        change(&mut config);
        let engine = EngineClient::new(&config.engine_socket);
        Self { router: app(cx.clone(), engine, &config).0, cx: cx.clone(), folder }
    }

    pub async fn with_team(db: Db) -> (Self, Team) {
        let (cx, team) = Team::new(db).await;
        (Self::new(&cx), team)
    }

    /// A `web` nobody has set up yet, and the token of its setup link.
    pub async fn fresh(db: Db) -> (Self, &'static str) {
        podnest_actions::seed(&db).await.unwrap();
        let folder = tempfile::tempdir().unwrap();
        let secrets = podnest_core::SecretBox::load_or_create(&folder.path().join("key")).unwrap();
        let cx = Cx {
            db,
            secrets: Arc::new(secrets),
            clock: Arc::new(podnest_core::SystemClock),
            registry: Arc::new(podnest_actions::Registry::collect()),
            features: podnest_actions::Features::all_on(),
        };
        let web = Self::new(&cx);
        std::fs::write(web.folder.path().join("setup-token"), "right-token\n").unwrap();
        (web, "right-token")
    }

    /// Signs this person in without a password and returns the cookie. The session is an old one
    /// that ends in a minute.
    pub async fn session(&self, person: &Actor) -> String {
        // The ID says when it began. This one says 1970.
        let id = new_id("ses");
        self.session_for(person, &format!("ses_0000000000{}", &id[14..]), 60_000).await
    }

    /// One that has just begun, which changes to a person's own sign-in need.
    pub async fn fresh_session(&self, person: &Actor) -> String {
        self.session_for(person, &new_id("ses"), 30 * 24 * 60 * 60 * 1000).await
    }

    async fn session_for(&self, person: &Actor, id: &str, lasts_ms: i64) -> String {
        let token = guard::new_token("").unwrap();
        let tx = self.cx.db.begin_write().await.unwrap();
        sessions::Entity::insert(sessions::ActiveModel {
            id: Set(id.to_owned()),
            user_id: Set(person.id.clone()),
            token_hash: Set(guard::hash_token(&token)),
            last_seen_at: Set(self.cx.clock.now_ms()),
            expires_at: Set(self.cx.clock.now_ms() + lasts_ms),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        format!("{}={token}", guard::SESSION_COOKIE)
    }

    /// An engine that only says how it is.
    pub async fn engine_says(&self, status: &'static str) {
        let socket = self.folder.path().join("engine.sock");
        std::fs::remove_file(&socket).ok();
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        let health = json!({ "status": status, "message": null });
        let engine = Router::new()
            .route("/health", get(async move || axum::Json(health)))
            .route("/wake", post(async || ()));
        tokio::spawn(async move { axum::serve(listener, engine).await });
    }

    pub async fn send(&self, request: Request<Body>) -> Reply {
        let answer = self.router.clone().oneshot(request).await.unwrap();
        let headers = answer.headers().clone();
        let all = |name| {
            let values = headers.get_all(name).iter();
            values.map(|value| value.to_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        let (cookies, location) = (all("set-cookie"), all("location").concat());
        let cookie = cookies.first().cloned();
        let status = answer.status().as_u16();
        let live = headers.get("content-type");
        let live = live.is_some_and(|kind| kind == "text/event-stream");
        let body = if live { start_of(answer.into_body()).await } else { whole(answer).await };
        Reply { status, cookie, cookies, location, text: String::from_utf8(body).unwrap() }
    }

    /// `line` is like `GET /projects`. Null sends no body.
    pub async fn call(&self, cookie: &str, line: &str, body: Value) -> Reply {
        self.send(request(cookie, line, body)).await
    }

    /// Puts a person into a new team that allows only company login.
    pub async fn join_strict_team(&self, user_id: &str, role: &str) -> String {
        let tx = self.cx.db.begin_write().await.unwrap();
        let team = new_id("team");
        teams::Entity::insert(teams::ActiveModel {
            id: Set(team.clone()),
            name: Set("Strict".to_owned()),
            slug: Set(team.clone()),
            require_sso: Set(true),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(team.clone()),
            user_id: Set(user_id.to_owned()),
            role_id: Set(role.to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        team
    }

    pub async fn new_project(&self, cookie: &str, team: &Team, name: &str) -> String {
        let new = json!({ "team_id": team.id, "name": name });
        let done = self.call(cookie, "POST /projects", new).await.is(200);
        done["id"].as_str().unwrap().to_owned()
    }
}

pub fn request(cookie: &str, line: &str, body: Value) -> Request<Body> {
    let (method, path) = line.split_once(' ').unwrap();
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header("host", "deploy.example.com");
    if !cookie.is_empty() {
        request = request.header("cookie", cookie);
    }
    if body.is_null() {
        request.body(Body::empty()).unwrap()
    } else {
        let request = request.header("content-type", "application/json");
        request.body(Body::from(body.to_string())).unwrap()
    }
}
