//! The live log of an app or a database, against a stand-in for `engine`.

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
    entities::{databases, deploys, servers, services},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, sea_query::Expr},
    testing::both,
};
use serde_json::{Value, json};
use tokio::{net::UnixListener, time::timeout};
use tower::ServiceExt;

/// What `engine` was asked, and the lines it has: container, time, text.
#[derive(Clone, Default)]
struct Engine {
    asked: Arc<Mutex<Vec<String>>>,
    servers: Arc<Mutex<Vec<String>>>,
    lines: Arc<Mutex<Vec<(String, i64, String)>>>,
}

impl Engine {
    fn start(web: &Web) -> Self {
        let engine = Self::default();
        let listener = UnixListener::bind(web.folder.path().join("engine.sock")).unwrap();
        let app = Router::new()
            .route("/servers/{server}/containers/{id}/logs", get(answer))
            .route("/compose/{server}/{service}", get(parts))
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
    Path((server, id)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    let query = query.unwrap_or_default();
    engine.asked.lock().unwrap().push(format!("{id}?{query}"));
    engine.servers.lock().unwrap().push(server);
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
    // In small pieces, so that a value is cut in two on the way.
    let pieces = lines.flat_map(|text| {
        let bytes = text.unwrap().into_bytes();
        let pieces = bytes.chunks(5).map(|piece| Ok::<_, std::io::Error>(piece.to_vec()));
        stream::iter(pieces.collect::<Vec<_>>())
    });
    Body::from_stream(pieces).into_response()
}

/// Two containers of a project, whatever its name.
async fn parts() -> axum::Json<Value> {
    let part = |name: &str, state: &str, exit_code: Option<i64>| json!({ "name": name, "state": state, "exit_code": exit_code, "restarts": 2 });
    axum::Json(json!([part("setup", "finished", Some(0)), part("web", "running", None)]))
}

async fn compose(web: &Web, team: &Team) -> (String, String) {
    let owner = web.session(&team.owner).await;
    let project = web.new_project(&owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(&owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "name": "Shop",
        "compose": "services: { web: { image: 'a:${TAG}' }, setup: { image: b }, db: { image: c } }",
        "env": { "TAG": "one-secret" },
        "web": [{ "service": "web", "port": 80 }],
    });
    let service = web.call(&owner, "POST /compose", new).await.is(200);
    (owner, service["id"].as_str().unwrap().to_owned())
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
        Self::open_at(web, cookie, &format!("GET /services/{service}/logs"), last).await
    }

    async fn open_at(web: &Web, cookie: &str, line: &str, last: Option<&str>) -> Self {
        let mut request = request(cookie, line, Value::Null);
        if let Some(last) = last {
            request.headers_mut().insert("last-event-id", last.parse().unwrap());
        }
        let answer = web.router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), 200);
        let mut body = answer.into_body().into_data_stream();
        // Firefox says that it is connected only after the first byte, so one comes at once.
        let hello = timeout(Duration::from_secs(1), body.next()).await.expect("a first byte");
        assert!(hello.unwrap().unwrap().starts_with(b":"));
        Self(body, String::new())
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
async fn a_reader_can_ask_for_more_old_lines_up_to_a_limit() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = app(&web, &team).await;
        let deploy = go_live(&web, &db, &owner, &service).await;
        engine.write(&deploy, 1, "one");
        let line = format!("GET /services/{service}/logs");
        let mut log = Events::open_at(&web, &owner, &format!("{line}?lines=40000"), None).await;
        let (place, _) = log.next().await;
        assert_eq!(engine.asked.lock().unwrap()[0], format!("{deploy}?last=40000"));
        for wrong in ["0", "40001"] {
            let line = format!("{line}?lines={wrong}");
            web.call(&owner, &line, Value::Null).await.fails(400, "invalid");
        }
        // Someone who comes back gets only what is new, however many they asked for before.
        engine.write(&deploy, 2, "two");
        let line = format!("{line}?lines=40000");
        let mut back = Events::open_at(&web, &owner, &line, Some(&place)).await;
        assert_eq!(back.texts(1).await, ["two"]);
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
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

#[tokio::test]
async fn secret_values_of_the_running_version_are_hidden() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = app(&web, &team).await;
        let add = async |name: &str, value: &str, secret: bool| {
            let line = format!("POST /services/{service}/env-vars");
            let new = json!({ "name": name, "value": value, "secret": secret });
            web.call(&owner, &line, new).await.is(200);
        };
        add("API_KEY", "sk-the-key", true).await;
        add("SITE", "https://shop.test", false).await;
        let first = go_live(&web, &db, &owner, &service).await;
        engine.write(&first, 1, "GET https://shop.test?key=sk-the-key");
        let mut log = Events::open(&web, &owner, &service, None).await;
        assert_eq!(log.texts(1).await, ["GET https://shop.test?key=***"]);
        engine.write(&first, 2, "new: sk-the-key");
        let (id, line) = log.next().await;
        assert_eq!(line["text"], "new: ***");

        // Someone who comes back, before and after the next version.
        engine.write(&first, 3, "again: sk-the-key");
        let mut back = Events::open(&web, &owner, &service, Some(&id)).await;
        assert_eq!(back.texts(1).await, ["again: ***"]);
        add("SECOND", "another-key", true).await;
        let second = go_live(&web, &db, &owner, &service).await;
        engine.write(&second, 4, "sk-the-key and another-key");
        assert_eq!(back.texts(1).await, ["*** and ***"]);
    })
    .await;
}

#[tokio::test]
async fn secret_values_are_hidden_on_another_server_too() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = app(&web, &team).await;
        let new = json!({ "name": "API_KEY", "value": "sk-the-key", "secret": true });
        web.call(&owner, &format!("POST /services/{service}/env-vars"), new).await.is(200);
        let deploy = go_live(&web, &db, &owner, &service).await;
        let tx = db.begin_write().await.unwrap();
        let row = servers::Entity::find().one(&*tx).await.unwrap().unwrap();
        let row = servers::ActiveModel { id: Set("srv_second".to_owned()), ..row.into() };
        servers::Entity::insert(row).exec(&*tx).await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::ServerId, Expr::value("srv_second"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        engine.write(&deploy, 1, "the key is sk-the-key");
        for (query, last) in [("", 1000), ("?lines=40000", 40_000)] {
            let line = format!("GET /services/{service}/logs{query}");
            let mut log = Events::open_at(&web, &owner, &line, None).await;
            assert_eq!(log.texts(1).await, ["the key is ***"]);
            let asked = engine.asked.lock().unwrap().clone();
            assert!(asked.contains(&format!("{deploy}?last={last}")), "{asked:?}");
        }
        assert!(engine.servers.lock().unwrap().iter().all(|server| server == "srv_second"));
    })
    .await;
}

#[tokio::test]
async fn without_the_secret_values_no_line_is_shown() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = app(&web, &team).await;
        let deploy = go_live(&web, &db, &owner, &service).await;
        engine.write(&deploy, 1, "the key is sk-the-key");
        let tx = db.begin_write().await.unwrap();
        deploys::Entity::update_many()
            .col_expr(deploys::Column::EnvSealed, Expr::value("broken"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let line = format!("GET /services/{service}/logs");
        web.call(&owner, &line, Value::Null).await.fails(500, "internal");
    })
    .await;
}

#[tokio::test]
async fn each_service_of_a_project_has_its_own_log() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = compose(&web, &team).await;
        let line = format!("GET /services/{service}/logs");
        let why = web.call(&owner, &line, Value::Null).await.fails(400, "invalid");
        assert!(why.contains("db, setup, web"), "{why}");

        go_live(&web, &db, &owner, &service).await;
        let (container, line) = (format!("{service}-web"), format!("{line}?service=web"));
        engine.write(&format!("{service}-db"), 1, "of the database");
        engine.write(&container, 1, "one, one-secret");
        let mut log = Events::open_at(&web, &owner, &line, None).await;
        let (_, first) = log.next().await;
        assert_eq!((&first["source"], &first["text"]), (&json!("web"), &json!("one, ***")));

        // The container of the next version has the same name, and it writes before it is live.
        let vars = format!("GET /services/{service}/env-vars");
        let vars = web.call(&owner, &vars, Value::Null).await.is(200);
        let var = vars["items"][0]["id"].as_str().unwrap().to_owned();
        let change = format!("PATCH /services/{service}/env-vars/{var}");
        web.call(&owner, &change, json!({ "value": "second-secret" })).await.is(200);
        let deploy = format!("POST /services/{service}/deploys");
        web.call(&owner, &deploy, json!({})).await.is(200);
        engine.write(&container, 2, "one-secret and second-secret");
        let mut again = Events::open_at(&web, &owner, &line, None).await;
        assert_eq!(again.texts(2).await, ["one, ***", "*** and ***"]);
    })
    .await;
}

#[tokio::test]
async fn a_project_shows_what_each_of_its_services_does() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, service) = compose(&web, &team).await;
        let line = format!("GET /compose/{service}/services");
        // engine is away.
        let all = web.call(&owner, &line, Value::Null).await.is(200);
        let states = |all: &Value| {
            let items = all["items"].as_array().unwrap().iter();
            items
                .map(|item| format!("{} {}", item["name"], item["state"]).replace('"', ""))
                .collect::<Vec<_>>()
        };
        assert_eq!(states(&all), ["db unknown", "setup unknown", "web unknown"]);

        Engine::start(&web);
        go_live(&web, &db, &owner, &service).await;
        let all = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(states(&all), ["db stopped", "setup finished", "web running"]);
        assert_eq!(all["items"][1]["exit_code"], 0);
        assert_eq!(all["items"][2]["restarts"], 2);
        assert!(!all.to_string().contains("one-secret"), "{all}");

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        let (owner, app) = app(&web, &team).await;
        let line = format!("GET /compose/{app}/services");
        web.call(&owner, &line, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn each_copy_of_an_app_has_its_log() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = app(&web, &team).await;
        let new = json!({ "name": "API_KEY", "value": "sk-the-key", "secret": true });
        web.call(&owner, &format!("POST /services/{service}/env-vars"), new).await.is(200);
        let deploy = go_live(&web, &db, &owner, &service).await;
        engine.write(&deploy, 1, "the first");
        engine.write(&format!("{deploy}-2"), 1, "the second has sk-the-key");
        for (query, expected) in
            [("", "the first"), ("?copy=1", "the first"), ("?copy=2", "the second has ***")]
        {
            let line = format!("GET /services/{service}/logs{query}");
            let mut log = Events::open_at(&web, &owner, &line, None).await;
            assert_eq!(log.texts(1).await, [expected]);
        }
    })
    .await;
}

/// Also returns its password, if it has one.
async fn database(web: &Web, team: &Team, engine: &str) -> (String, String, String) {
    let owner = web.session(&team.owner).await;
    let project = web.new_project(&owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(&owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "database",
        "name": "Shop DB",
        "database": { "engine": engine },
    });
    let service = web.call(&owner, "POST /services", new).await.is(200);
    let password = service["password"].as_str().unwrap_or_default().to_owned();
    (owner, service["id"].as_str().unwrap().to_owned(), password)
}

#[tokio::test]
async fn a_database_has_a_log_without_its_passwords() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service, password) = database(&web, &team, "postgres").await;
        // Its container is not there yet, so the log waits.
        let mut log = Events::open(&web, &owner, &service, None).await;
        engine.write("shop-db", 10, "started");
        engine.write("shop-db", 20, &format!("with {password}"));
        let (_, line) = log.next().await;
        let started =
            json!({ "at_ms": 10, "source": "shop-db", "stream": "out", "text": "started" });
        assert_eq!(line, started);
        let (id, line) = log.next().await;
        assert_eq!((&*id, &line["text"]), ("shop-db.20.1", &json!("with ***")));
        // engine checks that the container really is this database.
        let of = format!("service_id={service}");
        let asked = engine.asked.lock().unwrap().clone();
        assert!(asked.iter().all(|asked| asked.ends_with(&of)), "{asked:?}");
        assert!(asked.contains(&format!("shop-db?last=1000&{of}")), "{asked:?}");

        // The next password is hidden at once in a log that is already open.
        let line = format!("POST /databases/{service}/password");
        web.call(&owner, &line, json!({ "password": "the-second-password" })).await.is(200);
        engine.write("shop-db", 30, &format!("{password}, the-second-password"));
        assert_eq!(log.texts(1).await, ["***, ***"]);
        // engine has changed it. A line can still be about the one before.
        let tx = db.begin_write().await.unwrap();
        let row = databases::Entity::find().one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.password_sealed = Set(row.next_password_sealed.take().unwrap());
        row.next_password_sealed = Set(None);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        engine.write("shop-db", 40, &format!("{password}, the-second-password"));
        assert_eq!(log.texts(1).await, ["***, ***"]);

        let mut back = Events::open(&web, &owner, &service, Some(&id)).await;
        assert_eq!(back.next().await.0, "shop-db.30.1");
    })
    .await;
}

#[tokio::test]
async fn only_who_may_change_a_database_reads_its_log() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (_, service, _) = database(&web, &team, "postgres").await;
        engine.write("shop-db", 10, "a row of a customer");
        let line = format!("GET /services/{service}/logs");
        web.call("", &line, Value::Null).await.fails(401, "signed_out");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        let member = web.session(&team.member).await;
        let why = web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        assert!(why.contains("databases.update"), "{why}");
        // Not even with every permission: nobody approves what an AI reads.
        let owner = web.session(&team.owner).await;
        let new = json!({ "team_id": team.id, "name": "AI", "permissions": ["*"], "for_ai": true });
        let key = web.call(&owner, "POST /api-keys", new).await.is(200);
        let mut ask = request("", &line, Value::Null);
        let key = format!("Bearer {}", key["token"].as_str().unwrap());
        ask.headers_mut().insert("authorization", key.parse().unwrap());
        let why = web.send(ask).await.fails(403, "forbidden");
        assert!(why.contains("An AI"), "{why}");
        assert_eq!(engine.asked.lock().unwrap().len(), 0);

        let admin = web.session(&team.admin).await;
        let mut log = Events::open(&web, &admin, &service, None).await;
        assert_eq!(log.texts(1).await, ["a row of a customer"]);
    })
    .await;
}

#[tokio::test]
async fn a_database_that_is_a_file_has_no_log() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        Engine::start(&web);
        let (owner, service, _) = database(&web, &team, "sqlite").await;
        let line = format!("GET /services/{service}/logs");
        let why = web.call(&owner, &line, Value::Null).await.fails(409, "conflict");
        assert!(why.contains("file"), "{why}");
    })
    .await;
}

/// A Docker Swarm can still stop a container of the version before.
#[tokio::test]
async fn the_secret_of_the_version_before_stays_hidden() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = compose(&web, &team).await;
        go_live(&web, &db, &owner, &service).await;
        let vars = format!("GET /services/{service}/env-vars");
        let vars = web.call(&owner, &vars, Value::Null).await.is(200);
        let change = format!(
            "PATCH /services/{service}/env-vars/{}",
            vars["items"][0]["id"].as_str().unwrap()
        );
        web.call(&owner, &change, json!({ "value": "second-secret" })).await.is(200);
        go_live(&web, &db, &owner, &service).await;
        let container = format!("{service}-web");
        engine.write(&container, 1, "old one-secret");
        engine.write(&container, 2, "new second-secret");
        let line = format!("GET /services/{service}/logs?service=web&lines=40000");
        let mut log = Events::open_at(&web, &owner, &line, None).await;
        assert_eq!(log.texts(2).await, ["old ***", "new ***"]);
    })
    .await;
}

/// A longer secret starts with the one before it. All of it stays hidden.
#[tokio::test]
async fn a_secret_that_got_longer_stays_hidden() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let engine = Engine::start(&web);
        let (owner, service) = compose(&web, &team).await;
        go_live(&web, &db, &owner, &service).await;
        let vars = format!("GET /services/{service}/env-vars");
        let vars = web.call(&owner, &vars, Value::Null).await.is(200);
        let change = format!(
            "PATCH /services/{service}/env-vars/{}",
            vars["items"][0]["id"].as_str().unwrap()
        );
        web.call(&owner, &change, json!({ "value": "one-secret-and-tail" })).await.is(200);
        go_live(&web, &db, &owner, &service).await;
        engine.write(&format!("{service}-web"), 1, "now one-secret-and-tail");
        let line = format!("GET /services/{service}/logs?service=web");
        let mut log = Events::open_at(&web, &owner, &line, None).await;
        assert_eq!(log.texts(1).await, ["now ***"]);
    })
    .await;
}
