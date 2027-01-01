//! Containers, files and terminals over HTTP. A stand-in answers for `engine`, whose own tests use
//! a real Docker.

mod common;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderName, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use common::{Web, request};
use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use podnest_actions::{Actor, LOCAL_SERVER, testing::Team};
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::*,
    kinds::{ServerKind, ServiceKind, VolumeKind},
    queue::{self, JobKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream, UnixListener},
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{
        self, Message,
        client::IntoClientRequest,
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};
use tower::ServiceExt;

/// A service with a volume.
struct App {
    environment: String,
    id: String,
    volume: String,
}

impl App {
    async fn new(web: &Web, team: &Team, kind: ServiceKind) -> Self {
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, team, &new_id("Shop")).await;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(web.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let app = Self { environment: environment.id, id: new_id("svc"), volume: new_id("vol") };
        let tx = web.cx.db.begin_write().await.unwrap();
        services::Entity::insert(services::ActiveModel {
            id: Set(app.id.clone()),
            environment_id: Set(app.environment.clone()),
            server_id: Set(LOCAL_SERVER.to_owned()),
            kind: Set(kind),
            name: Set("Shop".to_owned()),
            slug: Set(app.id.clone()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        volumes::Entity::insert(volumes::ActiveModel {
            id: Set(app.volume.clone()),
            service_id: Set(app.id.clone()),
            name: Set("data".to_owned()),
            mount_path: Set("/data".to_owned()),
            kind: Set(VolumeKind::Volume),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        app
    }

    fn container(&self) -> Value {
        json!({
            "id": "abc", "name": format!("{}-1", self.id), "image": "busybox", "running": true,
            "status": "Up 3 hours", "environment_id": self.environment, "service_id": self.id,
            "created_at": 5, "compose_name": "db",
        })
    }

    fn files(&self, end: &str) -> String {
        format!("/services/{}/files{end}volume_id={}", self.id, self.volume)
    }
}

#[derive(Clone, Default)]
struct Stand {
    asked: Arc<Mutex<Vec<String>>>,
    /// How many of its terminals have ended.
    ended: Arc<AtomicUsize>,
    /// What it answers, by the end of the address.
    answers: Vec<(&'static str, Value)>,
    status: u16,
}

impl Stand {
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    fn ended(&self) -> usize {
        self.ended.load(Ordering::SeqCst)
    }

    /// Waits until this many of its terminals have ended, and not more.
    async fn ends(&self, wanted: usize) {
        let there = async {
            while self.ended() < wanted {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(10), there).await.expect("a terminal is still open");
        assert_eq!(self.ended(), wanted);
    }
}

/// An `engine` that notes what it was asked for. Its terminal repeats what it gets.
fn stand_in(web: &Web, status: u16, answers: Vec<(&'static str, Value)>) -> Stand {
    async fn answer(State(stand): State<Stand>, mut request: Request) -> Response {
        let path = request.uri().path().to_owned();
        if path == "/wake" {
            return StatusCode::OK.into_response();
        }
        stand.asked.lock().unwrap().push(request.uri().to_string());
        let status = StatusCode::from_u16(stand.status).unwrap();
        if status != 200 {
            let error = json!({ "code": "x", "message": "This container is not running." });
            return (status, Json(json!({ "error": error }))).into_response();
        }
        if path.ends_with("/files/content") {
            return "<script>alert(1)</script>".into_response();
        }
        if path.ends_with("terminal") {
            let upgrade = request.extensions_mut().remove::<OnUpgrade>().unwrap();
            tokio::spawn(async move {
                let stream = TokioIo::new(upgrade.await.unwrap());
                let (mut from, mut to) = tokio::io::split(stream);
                tokio::io::copy(&mut from, &mut to).await.ok();
                stand.ended.fetch_add(1, Ordering::SeqCst);
            });
            let headers = [(header::CONNECTION, "upgrade"), (header::UPGRADE, "tcp")];
            return (StatusCode::SWITCHING_PROTOCOLS, headers).into_response();
        }
        let found = stand.answers.iter().find(|(end, _)| path.ends_with(end));
        Json(found.unwrap_or_else(|| panic!("{path}")).1.clone()).into_response()
    }
    let stand = Stand { answers, status, ..Default::default() };
    let listener = UnixListener::bind(web.folder.path().join("engine.sock")).unwrap();
    let router = Router::new().fallback(answer).with_state(stand.clone());
    tokio::spawn(async move { axum::serve(listener, router).await });
    stand
}

/// Does the next job, as `engine` would.
fn finish_next_job(web: &Web, error: Option<&str>) {
    let (cx, error) = (web.cx.clone(), error.map(str::to_owned));
    tokio::spawn(async move {
        loop {
            let job =
                queue::claim(&cx.db, &*cx.clock, "test", LOCAL_SERVER, JobKind::Check, 9).await;
            if let Some(job) = job.unwrap() {
                queue::finish(&cx.db, &*cx.clock, &job.id, "test", job.tries, error).await.unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
}

/// Makes the team's key usable.
async fn key(web: &Web, team: &Team) -> &'static str {
    let key = api_keys::Entity::find_by_id(&team.key.id).one(web.cx.db.read()).await.unwrap();
    let mut key = key.unwrap().into_active_model();
    key.token_hash = Set(guard::hash_token("pod_secret"));
    let tx = web.cx.db.begin_write().await.unwrap();
    key.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    "Bearer pod_secret"
}

async fn records(db: &Db, action: &str) -> Vec<audit_events::Model> {
    let records = audit_events::Entity::find().filter(audit_events::Column::Action.eq(action));
    records.all(db.read()).await.unwrap()
}

#[tokio::test]
async fn everyone_sees_only_what_belongs_to_their_projects() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other_team = Team::add(&web.cx, "other").await;
        let own = App::new(&web, &team, ServiceKind::App).await;
        let other = App::new(&web, &other_team, ServiceKind::App).await;
        let lost = json!({
            "id": "z", "name": "z", "image": "z", "running": true, "status": "", "created_at": 1,
            "environment_id": "env_gone", "service_id": null,
        });
        let image = |name: &str, environments: Value, services: Value| {
            json!({
                "id": name,
                // Docker has one image under all the names that anybody gave it.
                "names": [
                    name, "their.example.com/secret:1", format!("podnest-app/{}:x", other.id),
                    format!("podnest-app/{}:x", own.id),
                ],
                "size_bytes": 7, "created_at": 1, "environments": environments,
                "service_ids": services,
            })
        };
        let secret = "their.example.com/secret:1";
        let theirs = json!({ &other.environment: [secret] });
        let both_use =
            json!({ &other.environment: [secret], &own.environment: ["used", "sha256:abc"] });
        let own_image = format!("podnest-app/{}:x", own.id);
        let stand = stand_in(
            &web,
            200,
            vec![
                ("/containers", json!([own.container(), other.container(), lost])),
                (
                    "/images",
                    json!([
                        image("used", both_use, json!([])),
                        image("built", theirs.clone(), json!([own.id, other.id])),
                        image("foreign", theirs.clone(), json!([other.id])),
                    ]),
                ),
            ],
        );
        let member = web.session(&team.member).await;
        let stranger = web.session(&other_team.member).await;
        let get = async |who: &str, line: String| {
            let answer = web.call(who, &format!("GET {line}"), Value::Null).await;
            assert!(answer.status != 200 || who == stranger || !answer.text.contains(&other.id));
            answer
        };

        let containers = format!("/servers/{LOCAL_SERVER}/containers");
        let list = get(&member, containers.clone()).await.is(200)["items"].clone();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(
            (&list[0]["service_id"], &list[0]["service_name"]),
            (&json!(own.id), &json!("Shop"))
        );
        assert_eq!(list[0]["compose_name"], "db");
        let list = get(&stranger, containers).await.is(200)["items"].clone();
        assert_eq!((list.as_array().unwrap().len(), &list[0]["service_id"]), (1, &json!(other.id)));

        let images = get(&member, format!("/servers/{LOCAL_SERVER}/images")).await.is(200);
        let short = images["items"].as_array().unwrap().iter();
        let short: Vec<_> = short.map(|it| (&it["id"], &it["names"], &it["in_use"])).collect();
        assert_eq!(
            short,
            [
                (&json!("used"), &json!([own_image, "used"]), &json!(true)),
                (&json!("built"), &json!([own_image]), &json!(false)),
            ]
        );

        let line = format!("/services/{}/containers", own.id);
        assert_eq!(get(&member, line.clone()).await.is(200)["items"].as_array().unwrap().len(), 1);
        get(&stranger, line).await.fails(404, "not_found");
        stand.asked();
        for server in ["srv_none", "srv%2F..%2Fx"] {
            get(&member, format!("/servers/{server}/containers")).await.fails(404, "not_found");
        }
        assert!(stand.asked().is_empty());
    })
    .await;
}

#[tokio::test]
async fn files_are_listed_for_members_and_read_by_admins() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let neighbour = App::new(&web, &team, ServiceKind::App).await;
        let database = App::new(&web, &team, ServiceKind::Database).await;
        let files = json!({
            "items": [{ "name": "a", "kind": "file", "size_bytes": 1, "changed_at": 2 }],
            "complete": true,
        });
        let stand = stand_in(&web, 200, vec![("/files", files.clone())]);
        let member = web.session(&team.member).await;
        let admin = web.session(&team.admin).await;
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let get = async |who: &str, path: String| {
            web.call(who, &format!("GET {path}"), Value::Null).await
        };

        assert_eq!(get(&member, app.files("?path=a%20%26x%3D1/b&")).await.is(200), files);
        let expected = format!(
            "/inspect/{LOCAL_SERVER}/files?volume={}&environment_id={}&path=a+%26x%3D1%2Fb",
            app.volume, app.environment
        );
        assert_eq!(stand.asked(), [expected]);

        for wrong in ["../x", "/etc", "a/../../b"] {
            let path = format!("?path={}&", wrong.replace('/', "%2F"));
            get(&admin, app.files(&path)).await.fails(400, "invalid");
            let path = format!("/content{path}");
            get(&admin, app.files(&path)).await.fails(400, "invalid");
        }
        get(&stranger, app.files("?")).await.fails(404, "not_found");
        let mixed = format!("/services/{}/files?volume_id={}", app.id, neighbour.volume);
        get(&admin, mixed).await.fails(404, "not_found");
        get(&admin, database.files("?")).await.fails(409, "conflict");
        get(&member, app.files("/content?path=a&")).await.fails(403, "forbidden");
        get(&stranger, app.files("/content?path=a&")).await.fails(404, "not_found");
        get(&admin, database.files("/content?path=a&")).await.fails(409, "conflict");
        assert!(stand.asked().is_empty());
        assert!(records(&web.cx.db, "files.read").await.is_empty());

        // A page from an app must not run here.
        let line = format!("GET {}", app.files("/content?path=a&"));
        let ask = request(&admin, &line, Value::Null);
        let answer = web.router.clone().oneshot(ask).await.unwrap();
        let header = |name: &str| answer.headers()[name].to_str().unwrap().to_owned();
        assert_eq!(answer.status(), 200);
        assert_eq!(header("content-type"), "application/octet-stream");
        assert_eq!(header("content-disposition"), "attachment");
        assert_eq!(header("x-content-type-options"), "nosniff");
        assert!(header("content-security-policy").starts_with("sandbox"));
        let records = records(&web.cx.db, "files.read").await;
        assert_eq!(records.len(), 1);
        assert!(!format!("{records:?}").contains("alert(1)"));

        // Nobody can approve it for an AI.
        let mut ask = request("", &line, Value::Null);
        let key = key(&web, &team).await;
        ask.headers_mut().insert("authorization", key.parse().unwrap());
        ask.headers_mut().insert("x-podnest-client", "mcp".parse().unwrap());
        stand.asked();
        assert_eq!(web.send(ask).await.status, 403);
        assert!(stand.asked().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_change_says_whether_it_worked() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let member = web.session(&team.member).await;
        let admin = web.session(&team.admin).await;
        let line = format!("POST /services/{}/files", app.id);
        let new = |size: usize| {
            let content = BASE64_STANDARD.encode(vec![7; size]);
            json!({ "volume_id": app.volume, "path": "conf/.env", "content_base64": content })
        };
        web.call(&member, &line, new(1)).await.fails(403, "forbidden");
        let plan = web.call(&admin, &format!("{line}?plan=true"), new(3)).await.is(200);
        assert_eq!(plan["change"]["after"]["size_bytes"], 3, "{plan}");
        // The largest one that is allowed.
        finish_next_job(&web, None);
        let done = web.call(&admin, &line, new(5 * 1024 * 1024)).await.is(200);
        assert_eq!((&done["id"], &done["done"]), (&json!(app.volume), &json!(true)));
        assert!(done["audit_event_id"].is_string());
        web.call(&admin, &line, new(5 * 1024 * 1024 + 1)).await.fails(400, "invalid");
        web.call(&admin, &line, new(8 * 1024 * 1024)).await.fails(400, "invalid");

        finish_next_job(&web, Some("This is a folder, not a file."));
        let error = web.call(&admin, &line, new(1)).await.fails(409, "conflict");
        assert_eq!(error, "This is a folder, not a file.");

        let line = format!("DELETE {}", app.files("?path=conf&"));
        web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        finish_next_job(&web, None);
        let done = web.call(&admin, &line, Value::Null).await.is(200);
        assert_eq!(done["done"], true);
    })
    .await;
}

#[tokio::test]
async fn a_large_file_is_passed_on_and_written_down() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let member = web.session(&team.member).await;
        let admin = web.session(&team.admin).await;
        let stand = stand_in(&web, 200, vec![]);
        let line = app.files("/content?path=films/one&");
        let send = async |who: &str, line: &str, size: Option<usize>| {
            let mut ask = request(who, &format!("PUT {line}"), Value::Null);
            ask.headers_mut().remove(header::CONTENT_TYPE);
            if let Some(size) = size {
                ask.headers_mut().insert(header::CONTENT_LENGTH, size.into());
            }
            *ask.body_mut() = vec![7_u8; 6 * 1024 * 1024].into();
            web.router.clone().oneshot(ask).await.unwrap().status().as_u16()
        };
        let size = 6 * 1024 * 1024;
        assert_eq!(send(&member, &line, Some(size)).await, 403);
        assert_eq!(send(&admin, &line, None).await, 400);
        assert_eq!(send(&admin, &line, Some(1024 * 1024 * 1024 + 1)).await, 400);
        assert_eq!(send(&admin, &format!("{line}&plan=true"), Some(size)).await, 200);
        assert!(stand.asked().is_empty());
        let before = records(&web.cx.db, "files.upload").await.len();
        assert_eq!(send(&admin, &line, Some(size)).await, 200);
        let asked = stand.asked();
        assert!(asked.len() == 1 && asked[0].contains(&format!("size_bytes={size}")), "{asked:?}");
        assert_eq!(records(&web.cx.db, "files.upload").await.len(), before + 1);
    })
    .await;
}

#[tokio::test]
async fn folders_are_made_and_names_are_changed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let member = web.session(&team.member).await;
        let admin = web.session(&team.admin).await;
        for (end, body) in [
            ("folder", json!({ "volume_id": app.volume, "path": "conf/new" })),
            ("rename", json!({ "volume_id": app.volume, "path": "conf/a", "name": "b" })),
        ] {
            let line = format!("POST /services/{}/files/{end}", app.id);
            web.call(&member, &line, body.clone()).await.fails(403, "forbidden");
            finish_next_job(&web, None);
            let done = web.call(&admin, &line, body.clone()).await.is(200);
            assert_eq!(done["done"], true, "{done}");
            finish_next_job(&web, Some("There is already something with this name."));
            web.call(&admin, &line, body).await.fails(409, "conflict");
        }
    })
    .await;
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Opens a terminal over a real connection. The error is the status and the answer.
async fn terminal(
    web: &Web,
    id: &str,
    headers: &[(&str, &str)],
    origin: Option<&str>,
) -> Result<Socket, (u16, String)> {
    let path = format!("/services/{id}/terminal?container=a%26b&columns=100&rows=0");
    terminal_at(web, &path, headers, origin).await
}

async fn terminal_at(
    web: &Web,
    path: &str,
    headers: &[(&str, &str)],
    origin: Option<&str>,
) -> Result<Socket, (u16, String)> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, web.router.clone()).into_future());
    let path = format!("/api/v1{path}");
    let mut request = format!("ws://{address}{path}").into_client_request().unwrap();
    let own = format!("http://{address}");
    let origin = origin.map(|origin| ("origin", if origin == "own" { &*own } else { origin }));
    for (name, value) in headers.iter().copied().chain(origin) {
        let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
        request.headers_mut().insert(name, value.parse().unwrap());
    }
    match tokio_tungstenite::connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(answer)) => {
            let body = answer.body().clone().unwrap_or_default();
            Err((answer.status().as_u16(), String::from_utf8(body).unwrap()))
        }
        Err(error) => panic!("{error}"),
    }
}

async fn by(web: &Web, person: &Actor) -> String {
    web.session(person).await
}

#[tokio::test]
async fn a_terminal_carries_what_is_typed_and_the_size() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let stand = stand_in(&web, 200, vec![]);
        let admin = by(&web, &team.admin).await;
        let mut socket = terminal(&web, &app.id, &[("cookie", &admin)], Some("own")).await.unwrap();
        socket.send(Message::binary("top-secret\n")).await.unwrap();
        socket.send(Message::text(r#"{"columns":120,"rows":40}"#)).await.unwrap();
        let mut back = Vec::new();
        let wanted = b"\0\0\0\0\x0btop-secret\n\x01\0\0\0\x04\0\x78\0\x28";
        while back.len() < wanted.len() {
            match timeout(Duration::from_secs(5), socket.next()).await.unwrap().unwrap().unwrap() {
                Message::Binary(part) => back.extend(part),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(back, wanted);
        socket.close(None).await.unwrap();
        assert_eq!(
            stand.asked(),
            [format!(
                "/inspect/{LOCAL_SERVER}/terminal?container=a%26b&service_id={}&environment_id={}\
                 &columns=100&rows=1",
                app.id, app.environment
            )]
        );
        let records = records(&web.cx.db, "services.terminal").await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].actor_id.as_ref(), Some(&team.admin.id));
        assert!(!format!("{records:?}").contains("top-secret"));
    })
    .await;
}

#[tokio::test]
async fn a_terminal_is_refused_before_it_opens() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let stand = stand_in(&web, 200, vec![]);
        let owner = by(&web, &team.owner).await;
        let member = by(&web, &team.member).await;
        let stranger = by(&web, &Team::add(&web.cx, "other").await.owner).await;
        let key = key(&web, &team).await;
        for (status, headers, origin) in [
            (401, vec![], Some("own")),
            (403, vec![("cookie", &*member)], Some("own")),
            (404, vec![("cookie", &*stranger)], Some("own")),
            // A key and an AI, which nobody watches.
            (409, vec![("authorization", key)], Some("own")),
            (409, vec![("authorization", key)], None),
            (409, vec![("authorization", key), ("x-podnest-client", "mcp")], None),
            // Another website in the same browser, or something that does not say who it is.
            (403, vec![("cookie", &*owner)], Some("https://shop.example.com")),
            (403, vec![("cookie", &*owner)], Some("null")),
            (403, vec![("cookie", &*owner)], None),
        ] {
            let (got, text) = terminal(&web, &app.id, &headers, origin).await.unwrap_err();
            assert_eq!(got, status, "{headers:?} {origin:?}: {text}");
        }
        assert!(stand.asked().is_empty());
        assert!(records(&web.cx.db, "services.terminal").await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_terminal_says_why_it_cannot_open() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        stand_in(&web, 409, vec![]);
        let owner = by(&web, &team.owner).await;
        let mut socket = terminal(&web, &app.id, &[("cookie", &owner)], Some("own")).await.unwrap();
        let first = socket.next().await.unwrap().unwrap();
        assert_eq!(first, Message::text(r#"{"error":"This container is not running."}"#));
        assert!(socket.next().await.unwrap().unwrap().is_close());
    })
    .await;
}

/// Waits as long as it takes until the rights are checked again.
async fn after_the_next_check() {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(16)).await;
    tokio::time::resume();
}

async fn closes(socket: &mut Socket) {
    let closed = async { while let Some(Ok(_)) = socket.next().await {} };
    // On a busy machine the clock can jump before the next wait of 15 seconds has begun.
    timeout(Duration::from_secs(40), closed).await.expect("it is still open");
}

#[tokio::test]
async fn a_terminal_closes_when_its_owner_loses_access() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        stand_in(&web, 200, vec![]);
        let (owner, admin) = (by(&web, &team.owner).await, by(&web, &team.admin).await);
        let signed_out = by(&web, &team.owner).await;
        let open = async |cookie: &str| {
            let headers = [("cookie", cookie)];
            let mut socket = terminal(&web, &app.id, &headers, Some("own")).await.unwrap();
            // Only an answer shows that it is fully open and its time runs.
            socket.send(Message::binary("x")).await.unwrap();
            let answer = timeout(Duration::from_secs(10), socket.next()).await;
            assert!(answer.unwrap().unwrap().unwrap().is_binary());
            socket
        };
        let mut stays = open(&owner).await;
        let (mut demoted, mut out) = (open(&admin).await, open(&signed_out).await);
        let tx = web.cx.db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(
                members::Column::RoleId,
                podnest_db::sea_orm::sea_query::Expr::value(podnest_actions::ROLE_MEMBER),
            )
            .filter(members::Column::UserId.eq(&team.admin.id))
            .exec(&*tx)
            .await
            .unwrap();
        let token = signed_out.split_once('=').unwrap().1;
        sessions::Entity::delete_many()
            .filter(sessions::Column::TokenHash.eq(guard::hash_token(token)))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        after_the_next_check().await;
        closes(&mut demoted).await;
        closes(&mut out).await;

        stays.send(Message::binary("hello")).await.unwrap();
        let answer = timeout(Duration::from_secs(10), stays.next()).await;
        assert!(answer.unwrap().unwrap().unwrap().is_binary());

        // Also when the service goes to the bin.
        web.call(&owner, &format!("DELETE /services/{}", app.id), Value::Null).await.is(200);
        after_the_next_check().await;
        closes(&mut stays).await;
    })
    .await;
}

/// A shell in a container that sees folders of the server gives these folders too.
#[tokio::test]
async fn a_terminal_does_not_lead_to_folders_of_the_server() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::Compose).await;
        stand_in(&web, 200, vec![]);
        let (owner, admin) = (by(&web, &team.owner).await, by(&web, &team.admin).await);
        let folders = async |folders: Value| {
            let tx = web.cx.db.begin_write().await.unwrap();
            let row = services::Entity::find_by_id(&app.id).one(&*tx).await.unwrap().unwrap();
            let mut row = row.into_active_model();
            row.settings = Set(podnest_db::values::Json(json!({ "server_folders": folders })));
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        folders(json!([])).await;
        let mut open =
            terminal(&web, &app.id, &[("cookie", &admin)], Some("own")).await.expect("allowed");
        open.send(Message::binary("x")).await.unwrap();
        assert!(open.next().await.unwrap().unwrap().is_binary());

        folders(json!(["/"])).await;
        let refused = terminal(&web, &app.id, &[("cookie", &admin)], Some("own")).await;
        assert_eq!(refused.expect_err("it opened").0, 403);
        assert!(terminal(&web, &app.id, &[("cookie", &owner)], Some("own")).await.is_ok());
        after_the_next_check().await;
        closes(&mut open).await;
    })
    .await;
}

/// Another server, which belongs to a team that is not the first one.
async fn second_server(web: &Web, team_id: &str) {
    let tx = web.cx.db.begin_write().await.unwrap();
    servers::Entity::insert(servers::ActiveModel {
        id: Set("srv_second".to_owned()),
        team_id: Set(Some(team_id.to_owned())),
        name: Set("Second".to_owned()),
        kind: Set(ServerKind::Ssh),
        host: Set(Some("192.0.2.1".to_owned())),
        username: Set(Some("root".to_owned())),
        roles: Set(podnest_db::values::Json(json!([]))),
        builds_at_once: Set(1),
        status: Set("online".to_owned()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_terminal_on_a_server_is_only_for_the_owner_of_the_install() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        second_server(&web, &other.id).await;
        let stand = stand_in(&web, 200, vec![]);
        let owner = web.fresh_session(&team.owner).await;
        let admin = web.fresh_session(&team.admin).await;
        // Even though the server is theirs, because it has parts of Podnest on it.
        let stranger = web.fresh_session(&other.owner).await;
        let key = key(&web, &team).await;
        let path = "/servers/srv_second/terminal?columns=100&rows=30";
        let switch = "PUT /servers/srv_second/terminal-access";
        let state = "GET /servers/srv_second/terminal-access";
        let open = async |headers: &[(&str, &str)], origin| {
            terminal_at(&web, path, headers, origin).await.map(drop).map_err(|error| error.0)
        };

        // It is off until somebody switches it on.
        assert_eq!(web.call(&owner, state, Value::Null).await.is(200)["on"], false);
        assert_eq!(open(&[("cookie", &owner)], Some("own")).await, Err(409));
        let on = json!({ "on": true });
        web.call(&admin, switch, on.clone()).await.fails(403, "forbidden");
        web.call(&stranger, switch, on.clone()).await.fails(404, "not_found");
        web.call(&admin, state, Value::Null).await.fails(403, "forbidden");
        web.call(&stranger, state, Value::Null).await.fails(404, "not_found");
        let old = by(&web, &team.owner).await;
        web.call(&old, switch, on.clone()).await.fails(403, "sign_in_again");
        web.call(&owner, switch, on).await.is(200);
        assert_eq!(web.call(&owner, state, Value::Null).await.is(200)["on"], true);

        for (status, headers, origin) in [
            (401, vec![], Some("own")),
            (403, vec![("cookie", &*admin)], Some("own")),
            (404, vec![("cookie", &*stranger)], Some("own")),
            (409, vec![("authorization", key)], Some("own")),
            (409, vec![("authorization", key), ("x-podnest-client", "mcp")], None),
            (403, vec![("cookie", &*owner)], Some("https://shop.example.com")),
            (403, vec![("cookie", &*owner)], None),
        ] {
            assert_eq!(open(&headers, origin).await, Err(status), "{headers:?} {origin:?}");
        }
        // A session that was left open somewhere is not enough.
        let mut socket =
            terminal_at(&web, path, &[("cookie", &old)], Some("own")).await.expect("it says why");
        let first = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(first.contains("sign_in_again"), "{first}");
        assert!(socket.next().await.unwrap().unwrap().is_close());
        assert!(
            stand.asked().is_empty() && records(&web.cx.db, "servers.terminal").await.is_empty()
        );

        let mut socket =
            terminal_at(&web, path, &[("cookie", &owner)], Some("own")).await.expect("allowed");
        socket.send(Message::binary("top-secret")).await.unwrap();
        assert!(socket.next().await.unwrap().unwrap().is_binary());
        assert_eq!(stand.asked(), ["/inspect/srv_second/server-terminal?columns=100&rows=30"]);
        let record = &records(&web.cx.db, "servers.terminal").await[0];
        assert_eq!(record.actor_id.as_deref(), Some(&*team.owner.id));
        assert!(!format!("{record:?}").contains("top-secret"));

        // Off ends the open ones too, and an undo does not switch it on again.
        web.call(&owner, switch, json!({ "on": false })).await.is(200);
        after_the_next_check().await;
        closes(&mut socket).await;
        let off = records(&web.cx.db, "servers.terminal.set").await.pop().unwrap();
        let undo = format!("POST /audit-events/{}/undo", off.id);
        assert_ne!(web.call(&owner, &undo, Value::Null).await.status, 200);
        assert_eq!(web.call(&owner, state, Value::Null).await.is(200)["on"], false);
    })
    .await;
}

/// Whoever has it controls Podnest itself, so a role with some rights is not enough there.
#[tokio::test]
async fn a_terminal_on_podnests_own_server_needs_every_right() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        second_server(&web, &team.id).await;
        let stand = stand_in(&web, 200, vec![]);
        let tx = web.cx.db.begin_write().await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set("role_servers".to_owned()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Servers".to_owned()),
            permissions: Set(podnest_db::values::Json(json!(["servers.*"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .col_expr(
                members::Column::RoleId,
                podnest_db::sea_orm::sea_query::Expr::value("role_servers"),
            )
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let owner = web.fresh_session(&team.owner).await;
        let helper = web.fresh_session(&team.member).await;
        let on = json!({ "on": true });
        let switch = |server: &str| format!("PUT /servers/{server}/terminal-access");
        web.call(&helper, &switch("srv_second"), on.clone()).await.is(200);
        web.call(&helper, &switch(LOCAL_SERVER), on.clone()).await.fails(403, "forbidden");
        web.call(&owner, &switch(LOCAL_SERVER), on).await.is(200);

        let path = format!("/servers/{LOCAL_SERVER}/terminal");
        let refused = terminal_at(&web, &path, &[("cookie", &helper)], Some("own")).await;
        assert_eq!(refused.map(drop).unwrap_err().0, 403);
        assert!(stand.asked().is_empty());
        let mut socket =
            terminal_at(&web, &path, &[("cookie", &owner)], Some("own")).await.expect("allowed");
        socket.send(Message::binary("x")).await.unwrap();
        assert!(socket.next().await.unwrap().unwrap().is_binary());

        // The owner loses the right to everything while it is open.
        let tx = web.cx.db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(
                members::Column::RoleId,
                podnest_db::sea_orm::sea_query::Expr::value("role_servers"),
            )
            .filter(members::Column::UserId.eq(&team.owner.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        after_the_next_check().await;
        closes(&mut socket).await;
    })
    .await;
}

const KEEP: &str = "0123456789abcdef0123456789abcdef";

/// Opens a terminal that may be kept, or joins it again.
async fn kept(web: &Web, id: &str, cookie: &str, keep: &str, join: bool) -> Socket {
    let path =
        format!("/services/{id}/terminal?container=a&columns=100&rows=30&keep={keep}&join={join}");
    terminal_at(web, &path, &[("cookie", cookie)], Some("own")).await.expect("allowed")
}

async fn next(socket: &mut Socket) -> Message {
    timeout(Duration::from_secs(10), socket.next()).await.expect("an answer").unwrap().unwrap()
}

/// Types something and waits until it comes back.
async fn types(socket: &mut Socket, text: &str) {
    socket.send(Message::binary(text.to_owned())).await.unwrap();
    let mut back = Vec::new();
    while !contains(&back, text) {
        back.extend(next(socket).await.into_data());
    }
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|part| part == text.as_bytes())
}

/// Opens one, types in it and leaves it.
async fn leaves(web: &Web, id: &str, cookie: &str, keep: &str) {
    let mut socket = kept(web, id, cookie, keep, false).await;
    types(&mut socket, "x").await;
    drop(socket);
    // Until `web` has noticed it.
    tokio::time::sleep(Duration::from_millis(200)).await;
}

/// What was shown before, for somebody who joins again.
async fn history(socket: &mut Socket) -> Vec<u8> {
    assert_eq!(next(socket).await, Message::text(r#"{"history":true}"#));
    let Message::Binary(shown) = next(socket).await else { panic!("no history") };
    shown.to_vec()
}

/// Joins one that must not be there for this person.
async fn is_gone(web: &Web, id: &str, cookie: &str, keep: &str) {
    let mut socket = kept(web, id, cookie, keep, true).await;
    let Message::Text(why) = next(&mut socket).await else { panic!("it joined") };
    assert!(why.contains(r#""code":"ended""#), "{why}");
    assert!(next(&mut socket).await.is_close());
}

async fn time_passes(seconds: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[tokio::test]
async fn a_terminal_that_was_left_is_there_again() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let stand = stand_in(&web, 200, vec![]);
        let admin = by(&web, &team.admin).await;
        let mut socket = kept(&web, &app.id, &admin, KEEP, false).await;
        types(&mut socket, "sleep 60").await;
        drop(socket);
        time_passes(100).await;

        let mut socket = kept(&web, &app.id, &admin, KEEP, true).await;
        assert!(contains(&history(&mut socket).await, "sleep 60"));
        // Full-screen programs only draw again when the size changes.
        let sizes = b"\x01\0\0\0\x04\0\x64\0\x1d\x01\0\0\0\x04\0\x64\0\x1e";
        let mut back = Vec::new();
        while back.len() < sizes.len() {
            back.extend(next(&mut socket).await.into_data());
        }
        assert_eq!(back, sizes);
        types(&mut socket, "more").await;

        // Each time is a new 2 minutes. After them it ends.
        drop(socket);
        time_passes(100).await;
        let mut socket = kept(&web, &app.id, &admin, KEEP, true).await;
        assert!(contains(&history(&mut socket).await, "more"));
        assert_eq!(stand.ended(), 0);
        drop(socket);
        tokio::time::sleep(Duration::from_millis(200)).await;
        time_passes(125).await;
        stand.ends(1).await;
        is_gone(&web, &app.id, &admin, KEEP).await;

        assert_eq!(stand.asked().len(), 1);
        assert_eq!(records(&web.cx.db, "services.terminal").await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn nobody_else_joins_a_terminal() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let neighbour = App::new(&web, &team, ServiceKind::App).await;
        let stand = stand_in(&web, 200, vec![]);
        let owner = by(&web, &team.owner).await;
        leaves(&web, &app.id, &owner, KEEP).await;

        is_gone(&web, &app.id, &by(&web, &team.admin).await, KEEP).await;
        // The same person who signed in on another computer.
        is_gone(&web, &app.id, &by(&web, &team.owner).await, KEEP).await;
        is_gone(&web, &neighbour.id, &owner, KEEP).await;
        is_gone(&web, &app.id, &owner, &KEEP.replace('0', "1")).await;
        // Another website in the same browser, and somebody who has no right to it.
        let path = format!("/services/{}/terminal?container=a&keep={KEEP}&join=true", app.id);
        let member = by(&web, &team.member).await;
        for (cookie, origin) in [(&owner, "https://shop.example.com"), (&member, "own")] {
            let refused = terminal_at(&web, &path, &[("cookie", cookie)], Some(origin)).await;
            assert_eq!(refused.expect_err("it opened").0, 403);
        }
        for wrong in ["short", "0123456789abcdef%2F..%2Fabcdef", &"a".repeat(65)] {
            let path = format!("/services/{}/terminal?container=a&keep={wrong}", app.id);
            let refused = terminal_at(&web, &path, &[("cookie", &owner)], Some("own")).await;
            assert_eq!(refused.expect_err("it opened").0, 400, "{wrong}");
        }
        assert_eq!(stand.asked().len(), 1);

        let mut first = kept(&web, &app.id, &owner, KEEP, true).await;
        history(&mut first).await;
        // A second new one cannot take its name.
        let path = path.replace("&join=true", "");
        let refused = terminal_at(&web, &path, &[("cookie", &owner)], Some("own")).await;
        assert_eq!(refused.expect_err("it opened").0, 409);

        // The newest page of the same person gets it, also while the old connection hangs.
        let mut second = kept(&web, &app.id, &owner, KEEP, true).await;
        history(&mut second).await;
        let mut said = String::new();
        while let Some(Ok(message)) = first.next().await {
            if let Message::Text(text) = message {
                said.push_str(&text);
            }
        }
        assert!(said.contains(r#""code":"taken""#), "{said}");
        types(&mut second, "still here").await;
        assert_eq!(stand.ended(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_terminal_that_was_left_ends_without_the_right_to_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let stand = stand_in(&web, 200, vec![]);
        let (owner, admin) = (by(&web, &team.owner).await, by(&web, &team.admin).await);
        leaves(&web, &app.id, &owner, KEEP).await;
        leaves(&web, &app.id, &admin, KEEP).await;

        let tx = web.cx.db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(
                members::Column::RoleId,
                podnest_db::sea_orm::sea_query::Expr::value(podnest_actions::ROLE_MEMBER),
            )
            .filter(members::Column::UserId.eq(&team.admin.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        time_passes(16).await;
        stand.ends(1).await;

        // Signing out does not wait for the next check of the rights.
        web.call(&owner, "POST /sign-out", json!({})).await.is(204);
        time_passes(3).await;
        stand.ends(2).await;
    })
    .await;
}

#[tokio::test]
async fn a_terminal_ends_at_once_when_nobody_wants_it_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let stand = stand_in(&web, 200, vec![]);
        let owner = by(&web, &team.owner).await;

        // "Close terminal".
        let mut socket = kept(&web, &app.id, &owner, KEEP, false).await;
        types(&mut socket, "x").await;
        let code = CloseCode::Library(4000);
        socket.close(Some(CloseFrame { code, reason: "".into() })).await.unwrap();
        stand.ends(1).await;
        is_gone(&web, &app.id, &owner, KEEP).await;

        // Nothing was typed, so nothing can run in it.
        let socket = kept(&web, &app.id, &owner, KEEP, false).await;
        drop(socket);
        stand.ends(2).await;

        // It did not ask to be kept.
        let headers = [("cookie", &*owner)];
        let mut socket = terminal(&web, &app.id, &headers, Some("own")).await.unwrap();
        types(&mut socket, "x").await;
        drop(socket);
        stand.ends(3).await;
    })
    .await;
}

#[tokio::test]
async fn only_a_few_terminals_are_kept() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        let stand = stand_in(&web, 200, vec![]);
        let (owner, admin) = (by(&web, &team.owner).await, by(&web, &team.admin).await);
        let second = by(&web, &team.owner).await;
        let name = |number: usize| format!("{number:020}");
        for number in 0..5 {
            leaves(&web, &app.id, &owner, &name(number)).await;
        }
        assert_eq!(stand.ended(), 0);
        // The one that was left first makes room, also for another sign-in of the same person.
        leaves(&web, &app.id, &second, &name(5)).await;
        stand.ends(1).await;
        is_gone(&web, &app.id, &owner, &name(0)).await;
        let mut back = kept(&web, &app.id, &owner, &name(1), true).await;
        history(&mut back).await;
        // One that is in use does not count.
        leaves(&web, &app.id, &owner, &name(6)).await;
        assert_eq!(stand.ended(), 1);

        // Colleagues never end each other's. This team has 5 of the owner and 3 of the admin.
        for number in 0..3 {
            leaves(&web, &app.id, &admin, &name(number)).await;
        }
        assert_eq!(stand.ended(), 1);
        // Another team has its own room.
        let other = Team::add(&web.cx, "other").await;
        let theirs = App::new(&web, &other, ServiceKind::App).await;
        leaves(&web, &theirs.id, &by(&web, &other.owner).await, KEEP).await;
        assert_eq!(stand.ended(), 1);
        leaves(&web, &app.id, &admin, &name(3)).await;
        stand.ends(2).await;
        is_gone(&web, &app.id, &admin, &name(0)).await;
        history(&mut kept(&web, &app.id, &owner, &name(2), true).await).await;
    })
    .await;
}

#[tokio::test]
async fn what_a_terminal_said_meanwhile_has_a_limit() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let app = App::new(&web, &team, ServiceKind::App).await;
        stand_in(&web, 200, vec![]);
        let owner = by(&web, &team.owner).await;
        let mut socket = kept(&web, &app.id, &owner, KEEP, false).await;
        types(&mut socket, "the first\n").await;
        let lines = "a line\n".repeat(60_000) + "the last\n";
        socket.send(Message::binary(lines)).await.unwrap();
        while !contains(&next(&mut socket).await.into_data(), "the last") {}
        drop(socket);
        let mut socket = kept(&web, &app.id, &owner, KEEP, true).await;
        let shown = history(&mut socket).await;
        assert!(contains(&shown, "the last") && !contains(&shown, "the first"));
        assert!(shown.len() <= 64 * 1024, "{}", shown.len());
        // Not from the middle of a line, or of a color.
        assert!(shown.starts_with(b"a line") || shown.starts_with(b"\0"));
    })
    .await;
}
