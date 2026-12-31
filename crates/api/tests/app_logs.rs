//! The live log of an app, against a stand-in for `engine`.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, BodyDataStream},
    extract::{Path, RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use common::{Web, request};
use futures_util::{StreamExt, stream};
use podnest_actions::testing::Team;
use podnest_db::{
    Db,
    entities::services,
    sea_orm::{EntityTrait, sea_query::Expr},
    testing::both,
};
use serde_json::{Value, json};
use tokio::{net::UnixListener, time::timeout};
use tower::ServiceExt;

/// What `engine` was asked, and the lines it has: container, time, text.
#[derive(Clone, Default)]
struct Engine {
    asked: Arc<Mutex<Vec<String>>>,
    lines: Arc<Mutex<Vec<(String, i64, String)>>>,
}

impl Engine {
    fn start(web: &Web) -> Self {
        let engine = Self::default();
        let listener = UnixListener::bind(web.folder.path().join("engine.sock")).unwrap();
        let app = Router::new()
            .route("/servers/srv_local/containers/{id}/logs", get(answer))
            .route("/wake", axum::routing::post(async || StatusCode::NO_CONTENT))
            .with_state(engine.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        engine
    }

    fn write(&self, container: &str, at_ms: i64, text: &str) {
        self.lines.lock().unwrap().push((container.into(), at_ms, text.into()));
    }
}

async fn answer(
    State(engine): State<Engine>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let query = query.unwrap_or_default();
    engine.asked.lock().unwrap().push(format!("{id}?{query}"));
    let read = move |from: usize| {
        let all = engine.lines.lock().unwrap();
        let all = all.iter().filter(|line| line.0 == id).skip(from);
        all.cloned().collect::<Vec<_>>()
    };
    if read(0).is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let since = query.strip_prefix("since_ms=").and_then(|rest| rest.split('&').next());
    let since: i64 = since.map_or(0, |since| since.parse().unwrap());
    let follow = query.contains("follow=true");
    let lines = stream::unfold((0, true), move |(from, first)| {
        let read = read.clone();
        async move {
            if !first {
                if !follow {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let new = read(from);
            let from = from + new.len();
            let text = new.iter().filter(|line| line.1 >= since).map(|(id, at_ms, text)| {
                let line = json!({ "at_ms": at_ms, "source": id, "stream": "out", "text": text });
                format!("{line}\n")
            });
            Some((Ok::<_, std::io::Error>(text.collect::<String>()), (from, false)))
        }
    });
    Body::from_stream(lines).into_response()
}

async fn app(web: &Web, team: &Team) -> (String, String) {
    let owner = web.session(&team.owner).await;
    let project = web.new_project(&owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(&owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "app",
        "name": "Web",
        "source": { "kind": "github", "repo": "someone/shop" },
    });
    let service = web.call(&owner, "POST /services", new).await.is(200);
    (owner, service["id"].as_str().unwrap().to_owned())
}

/// Starts a deploy and makes it live, as `engine` would.
async fn go_live(web: &Web, db: &Db, owner: &str, service: &str) -> String {
    let line = format!("POST /services/{service}/deploys");
    let made = web.call(owner, &line, json!({})).await.is(200);
    let id = made["id"].as_str().unwrap().to_owned();
    let tx = db.begin_write().await.unwrap();
    services::Entity::update_many()
        .col_expr(services::Column::LiveDeployId, Expr::value(id.clone()))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

struct Events(BodyDataStream, String);

impl Events {
    async fn open(web: &Web, cookie: &str, service: &str, last: Option<&str>) -> Self {
        let mut request = request(cookie, &format!("GET /services/{service}/logs"), Value::Null);
        if let Some(last) = last {
            request.headers_mut().insert("last-event-id", last.parse().unwrap());
        }
        let answer = web.router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), 200);
        Self(answer.into_body().into_data_stream(), String::new())
    }

    /// The ID and the line of the next event.
    async fn next(&mut self) -> (String, Value) {
        loop {
            if let Some((event, rest)) = self.1.split_once("\n\n") {
                let (event, rest) = (event.to_owned(), rest.to_owned());
                self.1 = rest;
                let (id, data) = event.split_once('\n').unwrap();
                let data = serde_json::from_str(data.strip_prefix("data: ").unwrap()).unwrap();
                return (id.strip_prefix("id: ").unwrap().to_owned(), data);
            }
            let part = timeout(Duration::from_secs(10), self.0.next()).await.expect("no event");
            self.1.push_str(std::str::from_utf8(&part.unwrap().unwrap()).unwrap());
        }
    }

    async fn texts(&mut self, count: usize) -> Vec<String> {
        let mut texts = vec![];
        for _ in 0..count {
            texts.push(self.next().await.1["text"].as_str().unwrap().to_owned());
        }
        texts
    }
}

#[tokio::test]
async fn old_lines_come_first_then_new_ones_and_the_next_version() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = app(&web, &team).await;
        // Nothing is live yet, so the log waits.
        let mut log = Events::open(&web, &owner, &service, None).await;
        let first = go_live(&web, &db, &owner, &service).await;
        for (at_ms, text) in [(10, "one"), (20, "two"), (20, "three")] {
            engine.write(&first, at_ms, text);
        }
        let (_, line) = log.next().await;
        assert_eq!(line, json!({ "at_ms": 10, "source": "web", "stream": "out", "text": "one" }));
        assert_eq!(log.texts(2).await, ["two", "three"]);
        // The same moment as the last old one, and none comes twice.
        engine.write(&first, 20, "four");
        engine.write(&first, 30, "five");
        assert_eq!(log.texts(2).await, ["four", "five"]);
        let asked = engine.asked.lock().unwrap().clone();
        assert!(asked.contains(&format!("{first}?last=1000")), "{asked:?}");
        assert_eq!(*asked.last().unwrap(), format!("{first}?since_ms=20&follow=true"));

        let second = go_live(&web, &db, &owner, &service).await;
        engine.write(&second, 5, "a new version");
        assert_eq!(log.texts(1).await, ["a new version"]);
    })
    .await;
}

#[tokio::test]
async fn a_lost_connection_goes_on_after_the_last_line() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = app(&web, &team).await;
        let deploy = go_live(&web, &db, &owner, &service).await;
        for (at_ms, text) in [(10, "one"), (20, "same"), (20, "same"), (20, "same"), (30, "end")] {
            engine.write(&deploy, at_ms, text);
        }
        let mut log = Events::open(&web, &owner, &service, None).await;
        log.next().await;
        log.next().await;
        let (id, _) = log.next().await;
        assert_eq!(id, format!("{deploy}.20.2"));
        let mut log = Events::open(&web, &owner, &service, Some(&id)).await;
        assert_eq!(log.texts(2).await, ["same", "end"]);
        // What another version wrote says nothing about this one.
        let mut log = Events::open(&web, &owner, &service, Some("dep_old.99.1")).await;
        assert_eq!(log.texts(1).await, ["one"]);
    })
    .await;
}

#[tokio::test]
async fn refusals_come_before_the_first_line() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, service) = app(&web, &team).await;
        go_live(&web, &db, &owner, &service).await;
        let line = format!("GET /services/{service}/logs");
        web.call("", &line, Value::Null).await.fails(401, "signed_out");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        // engine is away.
        web.call(&owner, &line, Value::Null).await.fails(500, "internal");
    })
    .await;
}
