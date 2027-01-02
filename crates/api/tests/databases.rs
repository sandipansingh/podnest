mod common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::http::HeaderName;
use common::Web;
use futures_util::{SinkExt, StreamExt};
use podnest_actions::{
    Outcome,
    areas::databases::{CreateDatabase, Misplaced, NewDatabase, Upgrade, note_misplaced},
    run,
    testing::Team,
};
use podnest_api::guard;
use podnest_db::{
    Db,
    entities::*,
    kinds::JobState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UnixListener},
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{self, Message, client::IntoClientRequest},
};

/// A database made as `POST /services` does it.
async fn with_database(db: Db) -> (Web, Team, String) {
    let (web, team) = Web::with_team(db).await;
    let owner = web.session(&team.owner).await;
    web.new_project(&owner, &team, "Shop").await;
    let environment = environments::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap();
    let action = CreateDatabase::new(NewDatabase {
        environment_id: environment.id,
        server_id: podnest_actions::LOCAL_SERVER.into(),
        name: "Shop DB".into(),
        engine: "postgres".into(),
        version: Some("17".into()),
        ..Default::default()
    })
    .unwrap();
    let Outcome::Done { value, .. } = run(&web.cx, &team.owner, action).await.unwrap() else {
        panic!("it waits for approval")
    };
    (web, team, value.id)
}

#[tokio::test]
async fn the_connection_shows_everything_but_the_password() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let member = web.session(&team.member).await;
        let line = format!("GET /databases/{id}/connection");
        assert_eq!(
            web.call(&member, &line, Value::Null).await.is(200),
            json!({
                "engine": "postgres",
                "version": "17",
                "username": "app",
                "database_name": "app",
                "host": "shop-db",
                "port": 5432,
                "public_host": null,
                "public_port": null,
                "tls": false,
                "tls_only": false,
                "certificate": null, "certificate_names": [],
                "allowed_addresses": [],
                "url_without_password": "postgres://app:PASSWORD@shop-db:5432/app",
                "is_file": false,
                "folders": [],
                "variables": [
                    { "name": "DATABASE_URL", "part": "url" },
                    { "name": "DATABASE_HOST", "part": "host" },
                    { "name": "DATABASE_PORT", "part": "port" },
                    { "name": "DATABASE_USERNAME", "part": "username" },
                    { "name": "DATABASE_PASSWORD", "part": "password" },
                    { "name": "DATABASE_NAME", "part": "name" },
                ],
                "apps": [],
            })
        );

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        let real = web.call(&stranger, &line, Value::Null).await;
        let fake = web.call(&stranger, "GET /databases/svc_none/connection", Value::Null).await;
        assert_eq!((real.status, &real.text), (404, &fake.text));
        web.call("", &line, Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn an_app_is_connected_in_one_step() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let admin = web.session(&team.admin).await;
        let member = web.session(&team.member).await;
        let environment =
            environments::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap().id;
        let app = json!({ "environment_id": environment, "kind": "app", "name": "Web" });
        let app = web.call(&admin, "POST /services", app).await.is(200)["id"].clone();
        let app = app.as_str().unwrap();
        let connect = format!("POST /databases/{id}/apps");
        let body = json!({ "service_id": app });
        web.call(&member, &connect, body.clone()).await.fails(403, "forbidden");
        let plan = web.call(&admin, &format!("{connect}?plan=true"), body.clone()).await.is(200);
        let after = json!({ "app": "Web", "database": "Shop DB", "env_vars": [
            { "name": "DATABASE_URL", "part": "url", "build_time": false },
        ] });
        assert_eq!(plan["change"]["after"], after);
        web.call(&admin, &connect, body.clone()).await.is(200);
        web.call(&admin, &connect, body).await.fails(409, "conflict");
        let more = json!({ "service_id": app, "build_time": true,
            "variables": [{ "name": "PGHOST", "part": "host" }] });
        web.call(&admin, &connect, more).await.is(200);

        let path = format!("/services/{app}/env-vars");
        let list = web.call(&admin, &format!("GET {path}"), Value::Null).await.is(200);
        let from = |part: &str| json!({ "database_id": id, "part": part });
        let seen = |at: usize| {
            let var = &list["items"][at];
            [&var["name"], &var["value"], &var["database"], &var["secret"], &var["build_time"]]
                .map(Clone::clone)
        };
        assert_eq!(
            seen(0),
            [json!("DATABASE_URL"), json!(null), from("url"), true.into(), false.into()]
        );
        assert_eq!(
            seen(1),
            [json!("PGHOST"), json!(null), from("host"), false.into(), true.into()]
        );
        let look = format!("GET /databases/{id}/connection");
        let apps = json!([{
            "service_id": app, "app": "Web", "env_vars": ["DATABASE_URL", "PGHOST"],
        }]);
        assert_eq!(web.call(&admin, &look, Value::Null).await.is(200)["apps"], apps);

        web.call(&admin, &format!("DELETE /databases/{id}/apps/{app}"), Value::Null).await.is(200);
        let list = web.call(&admin, &format!("GET {path}"), Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));

        // One by one, as with every other env var.
        let new = json!({ "name": "PASS", "database": from("password") });
        let one = web.call(&admin, &format!("POST {path}"), new).await.is(200)["id"].clone();
        let one = format!("{path}/{}", one.as_str().unwrap());
        web.call(&admin, &format!("PATCH {one}"), json!({ "value": "typed" })).await.is(200);
        let change = json!({ "database": from("host") });
        web.call(&admin, &format!("PATCH {one}"), change).await.is(200);
        let var = web.call(&admin, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!((&var["database"], &var["secret"]), (&from("host"), &json!(false)));
    })
    .await;
}

#[tokio::test]
async fn an_app_gets_the_folder_of_a_file() {
    both(|db| async move {
        let (web, team, _) = with_database(db).await;
        let admin = web.session(&team.admin).await;
        let member = web.session(&team.member).await;
        let environment =
            environments::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap().id;
        let new = json!({
            "environment_id": environment, "kind": "database", "name": "Orders",
            "database": { "engine": "sqlite" },
        });
        let made = web.call(&admin, "POST /services", new).await.is(200);
        assert_eq!(made["connection_url"], "file:/data/app.db");
        let id = made["id"].as_str().unwrap();
        let app = json!({ "environment_id": environment, "kind": "app", "name": "Web" });
        let app = web.call(&admin, "POST /services", app).await.is(200)["id"].clone();

        let connect = format!("POST /databases/{id}/folders");
        let body = json!({ "service_id": app });
        web.call(&member, &connect, body.clone()).await.fails(403, "forbidden");
        let volume = web.call(&admin, &connect, body).await.is(200)["id"].clone();
        let look = format!("GET /databases/{id}/connection");
        let shown = web.call(&member, &look, Value::Null).await.is(200);
        assert_eq!((&shown["is_file"], &shown["host"]), (&json!(true), &json!("")));
        let folder = json!([{
            "volume_id": volume, "service_id": app, "app": "Web", "mount_path": "/data",
            "file": "/data/app.db",
        }]);
        assert_eq!(shown["folders"], folder);

        let volume = volume.as_str().unwrap();
        let away = format!("DELETE /services/{}/volumes/{volume}", app.as_str().unwrap());
        web.call(&admin, &away, Value::Null).await.is(200);
        web.call(&admin, &format!("DELETE /services/{id}"), Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn only_a_random_password_is_shown_and_only_once() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let admin = web.session(&team.admin).await;
        let line = format!("POST /databases/{id}/password");

        let done = web.call(&admin, &line, json!({})).await.is(200);
        assert_eq!(done["id"], json!(id));
        let password = done["password"].as_str().unwrap();
        assert_eq!(password.len(), 48);
        let url = format!("postgres://app:{password}@shop-db:5432/app");
        assert_eq!(done["connection_url"], json!(url));

        // Taking it back must not show the older one.
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        let undone = web.call(&admin, &undo, Value::Null).await;
        assert_eq!(undone.status, 200);
        assert!(!undone.text.contains("password"), "{}", undone.text);

        let own = json!({ "password": "correct horse" });
        let done = web.call(&admin, &line, own.clone()).await;
        assert!(!done.text.contains("correct horse"));
        assert_eq!(done.is(200)["password"], Value::Null);

        let plan = web.call(&admin, &format!("{line}?plan=true"), json!({})).await.is(200);
        assert!(plan["change"]["warnings"][0].as_str().unwrap().contains("restarts"));
        let short = json!({ "password": "short" });
        assert_eq!(web.call(&admin, &line, short).await.is(400)["error"]["field"], "password");
        let member = web.session(&team.member).await;
        web.call(&member, &line, own).await.fails(403, "forbidden");
    })
    .await;
}

/// A project's first environment, and a new service in it.
async fn new_service(web: &Web, owner: &str, team: &Team, mut new: Value) -> common::Reply {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    new["environment_id"] = environments["items"][0]["id"].clone();
    web.call(owner, "POST /services", new).await
}

#[tokio::test]
async fn a_database_is_a_service() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let new = json!({
            "kind": "database",
            "name": "Shop DB",
            "database": { "engine": "postgres", "version": "17", "database_name": "shop" },
            "settings": { "memory_mb": 512 },
        });
        let made = new_service(&web, &owner, &team, new).await.is(200);
        assert_eq!(made["password"].as_str().unwrap().len(), 48);
        let id = made["id"].as_str().unwrap();
        let line = |method: &str, end: &str| format!("{method} /services/{id}{end}");
        let read = async || web.call(&owner, &line("GET", ""), Value::Null).await;
        let service = read().await.is(200);
        assert_eq!(service["kind"], "database");
        assert_eq!(service["settings"]["memory_mb"], 512);
        assert_eq!(service["url"], Value::Null);
        let shown = |state: &str, problem: Value| {
            json!({ "engine": "postgres", "engine_name": "PostgreSQL", "version": "17", "is_file": false,
                "state": state, "problem": problem, "misplaced": null })
        };
        assert_eq!(service["database"], shown("starting", Value::Null));
        let end = async |state, error: Option<&str>| {
            let tx = web.cx.db.begin_write().await.unwrap();
            let all = jobs::Entity::find().all(&*tx).await.unwrap();
            for job in all.into_iter().filter(|job| job.group_key.as_deref() == Some(id)) {
                let mut job = job.into_active_model();
                job.state = Set(state);
                job.error = Set(error.map(Into::into));
                job.update(&*tx).await.unwrap();
            }
            tx.commit().await.unwrap();
        };
        end(JobState::Failed, Some("It ran out of memory.")).await;
        let failed = shown("failed", json!("It ran out of memory."));
        assert_eq!(read().await.is(200)["database"], failed);
        end(JobState::Done, None).await;
        let list = web.call(&owner, "GET /services", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["database"], shown("running", Value::Null));
        let outside = Misplaced { version: Some("17".into()) };
        note_misplaced(&web.cx.db, &*web.cx.clock, id, Some(&outside)).await.unwrap();
        let warned = read().await.is(200);
        assert_eq!(warned["database"]["misplaced"], json!({ "version": "17" }));
        assert_eq!(warned["database"]["state"], "running");
        note_misplaced(&web.cx.db, &*web.cx.clock, id, None).await.unwrap();
        assert_eq!(read().await.is(200)["database"], shown("running", Value::Null));
        let connection = format!("GET /databases/{id}/connection");
        let connection = web.call(&owner, &connection, Value::Null).await.is(200);
        assert_eq!(connection["url_without_password"], "postgres://app:PASSWORD@shop-db:5432/shop");

        // Only what is given changes, and null goes back to the default.
        let edit = json!({ "settings": { "cpu_milli": 500 } });
        web.call(&owner, &line("PATCH", ""), edit).await.is(200);
        let edit = json!({ "name": "Orders", "settings": { "memory_mb": null } });
        web.call(&owner, &line("PATCH", ""), edit).await.is(200);
        let service = read().await.is(200);
        assert_eq!((&service["name"], &service["slug"]), (&json!("Orders"), &json!("shop-db")));
        assert_eq!(service["settings"]["memory_mb"], 1024);
        assert_eq!(service["settings"]["cpu_milli"], 500);

        web.call(&owner, &line("POST", "/restart"), Value::Null).await.is(200);
        web.call(&owner, &line("POST", "/stop"), Value::Null).await.is(200);
        let service = read().await.is(200);
        assert_eq!(service["settings"]["stopped"], true);
        assert_eq!(service["database"]["state"], "stopped");
        web.call(&owner, &line("POST", "/restart"), Value::Null).await.fails(409, "conflict");
        web.call(&owner, &line("POST", "/start"), Value::Null).await.is(200);

        let done = web.call(&owner, &line("DELETE", ""), Value::Null).await.is(200);
        read().await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        read().await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_database_that_makes_no_sense_is_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let postgres = json!({ "engine": "postgres" });
        for (field, new) in [
            ("database", json!({ "kind": "database", "name": "a" })),
            ("database", json!({ "kind": "app", "name": "a", "database": postgres })),
            ("engine", json!({ "kind": "database", "name": "a", "database": { "engine": "x" } })),
            (
                "port",
                json!({ "kind": "database", "name": "a", "database": postgres,
                    "settings": { "port": 3000 } }),
            ),
            (
                "memory_mb",
                json!({ "kind": "database", "name": "a", "database": postgres,
                    "settings": { "memory_mb": "much" } }),
            ),
            (
                "source",
                json!({ "kind": "database", "name": "a", "database": postgres,
                    "source": { "kind": "github", "repo": "someone/shop" } }),
            ),
        ] {
            let answer = new_service(&web, &owner, &team, new.clone()).await.is(400);
            assert_eq!(answer["error"]["field"], field, "{new}");
        }
        // A password of one's own is not sent back.
        let own = json!({ "engine": "postgres", "password": "correct horse" });
        let new = json!({ "kind": "database", "name": "a", "database": own });
        let made = new_service(&web, &owner, &team, new).await;
        assert!(!made.text.contains("password"), "{}", made.text);
        made.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_stranger_cannot_tell_that_a_database_exists() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let member = web.session(&team.member).await;
        for (method, end) in [
            ("PATCH", ""),
            ("DELETE", ""),
            ("POST", "/stop"),
            ("POST", "/start"),
            ("POST", "/restart"),
        ] {
            let line = |id: &str| format!("{method} /services/{id}{end}");
            let body = json!({ "name": "Mine" });
            let real = web.call(&stranger, &line(&id), body.clone()).await;
            let fake = web.call(&stranger, &line("svc_none"), body.clone()).await;
            assert_eq!((real.status, &real.text), (404, &fake.text), "{method} {end}");
            if end != "/restart" {
                web.call(&member, &line(&id), body).await.fails(403, "forbidden");
            }
        }
    })
    .await;
}

/// An `engine` that repeats what it gets, and notes what it was asked for.
fn stand_in_engine(web: &Web, answer: &'static str) -> Arc<Mutex<Vec<String>>> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let listener = UnixListener::bind(web.folder.path().join("engine.sock")).unwrap();
    let notes = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap();
            if head.contains("/tunnel") {
                notes.lock().unwrap().push(head.lines().next().unwrap().to_owned());
            }
            stream.write_all(answer.as_bytes()).await.unwrap();
            tokio::spawn(async move {
                let (mut from, mut to) = stream.split();
                tokio::io::copy(&mut from, &mut to).await.ok();
            });
        }
    });
    asked
}

const CONNECTED: &str =
    "HTTP/1.1 101 Switching Protocols\r\nconnection: upgrade\r\nupgrade: tcp\r\n\r\n";

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Opens a tunnel over a real connection. The error is the status and the answer.
async fn tunnel(web: &Web, id: &str, headers: &[(&str, &str)]) -> Result<Socket, (u16, String)> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, web.router.clone()).into_future());
    let mut request =
        format!("ws://{address}/api/v1/databases/{id}/tunnel").into_client_request().unwrap();
    for (name, value) in headers {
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

async fn opened(web: &Web) -> Vec<audit_events::Model> {
    audit_events::Entity::find()
        .filter(audit_events::Column::Action.eq("databases.tunnel"))
        .all(web.cx.db.read())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_tunnel_carries_bytes_both_ways() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let asked = stand_in_engine(&web, CONNECTED);
        let owner = web.session(&team.owner).await;
        let mut socket = tunnel(&web, &id, &[("cookie", &owner)]).await.unwrap();
        for bytes in [vec![0, 159, 146, 150], vec![7; 300_000]] {
            socket.send(Message::binary(bytes.clone())).await.unwrap();
            let mut back = Vec::new();
            while back.len() < bytes.len() {
                match socket.next().await.unwrap().unwrap() {
                    Message::Binary(part) => back.extend(part),
                    other => panic!("{other:?}"),
                }
            }
            assert!(back == bytes);
        }
        socket.send(Message::Ping("still there".into())).await.unwrap();
        let answer = socket.next().await.unwrap().unwrap();
        assert_eq!(answer, Message::Pong("still there".into()));
        socket.close(None).await.unwrap();

        let environment =
            environments::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap();
        let expected = format!(
            "GET /servers/srv_local/databases/{id}/tunnel?name=shop-db&environment_id={}&port=5432 HTTP/1.1",
            environment.id
        );
        assert_eq!(*asked.lock().unwrap(), [expected]);

        // A program opens many connections. One record an hour says enough.
        tunnel(&web, &id, &[("cookie", &owner)]).await.unwrap();
        let records = opened(&web).await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].target_id.as_ref(), Some(&id));
        let admin = web.session(&team.admin).await;
        tunnel(&web, &id, &[("cookie", &admin)]).await.unwrap();
        assert_eq!(opened(&web).await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_tunnel_is_refused_before_it_opens() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let asked = stand_in_engine(&web, CONNECTED);
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let key = api_keys::Entity::find_by_id(&team.key.id).one(web.cx.db.read()).await.unwrap();
        let mut key = key.unwrap().into_active_model();
        key.token_hash = Set(guard::hash_token("pod_secret"));
        let tx = web.cx.db.begin_write().await.unwrap();
        key.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let key = "Bearer pod_secret";
        for (status, headers) in [
            (401, vec![]),
            (403, vec![("cookie", &*member)]),
            (404, vec![("cookie", &*stranger)]),
            // An AI would work on the data without anyone approving it.
            (403, vec![("authorization", key), ("x-podnest-client", "mcp")]),
            // Another website in the same browser. The cookie alone would let it in.
            (403, vec![("cookie", &*owner), ("origin", "https://shop.example.com")]),
        ] {
            let (got, text) = tunnel(&web, &id, &headers).await.unwrap_err();
            assert_eq!(got, status, "{headers:?}: {text}");
            assert!(text.contains("\"error\""), "{text}");
        }
        assert!(asked.lock().unwrap().is_empty());
        assert!(opened(&web).await.is_empty());
        tunnel(&web, &id, &[("authorization", key)]).await.unwrap();

        let line = format!("GET /databases/{id}/tunnel");
        web.call(&owner, &line, Value::Null).await.fails(400, "invalid");
    })
    .await;
}

/// Waits as long as it takes until the rights are checked again.
async fn after_the_next_check() {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_tunnel_closes_when_its_owner_loses_access() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        stand_in_engine(&web, CONNECTED);
        let owner = web.session(&team.owner).await;
        let admin = web.session(&team.admin).await;
        let tx = web.cx.db.begin_write().await.unwrap();
        let key = api_keys::Entity::find_by_id(&team.key.id).one(&*tx).await.unwrap();
        let mut key = key.unwrap().into_active_model();
        key.token_hash = Set(guard::hash_token("pod_secret"));
        key.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let mut stays = tunnel(&web, &id, &[("cookie", &owner)]).await.unwrap();
        let mut by_key =
            tunnel(&web, &id, &[("authorization", "Bearer pod_secret")]).await.unwrap();
        let mut by_session = tunnel(&web, &id, &[("cookie", &admin)]).await.unwrap();
        // They only watch the clock once they carry bytes, which can take a while on a busy machine.
        for socket in [&mut stays, &mut by_key, &mut by_session] {
            socket.send(Message::binary("hello")).await.unwrap();
            assert_eq!(socket.next().await.unwrap().unwrap(), Message::binary("hello"));
        }
        let tx = web.cx.db.begin_write().await.unwrap();
        api_keys::Entity::delete_by_id(&team.key.id).exec(&*tx).await.unwrap();
        sessions::Entity::delete_many()
            .filter(sessions::Column::UserId.eq(&team.admin.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        after_the_next_check().await;
        for socket in [&mut by_key, &mut by_session] {
            let closed = async {
                while let Some(Ok(message)) = socket.next().await {
                    assert!(!message.is_binary());
                }
            };
            timeout(Duration::from_secs(10), closed).await.expect("it is still open");
        }

        stays.send(Message::binary("hello")).await.unwrap();
        let answer = async {
            loop {
                match stays.next().await.unwrap().unwrap() {
                    Message::Binary(bytes) => break bytes,
                    other => assert!(other.is_ping(), "{other:?}"),
                }
            }
        };
        assert_eq!(timeout(Duration::from_secs(10), answer).await.unwrap(), "hello");

        // Also when the database goes to the bin.
        web.call(&owner, &format!("DELETE /services/{id}"), Value::Null).await.is(200);
        // Its first check may still be running. Then it starts to wait for the next one only after that.
        for tries in 1.. {
            after_the_next_check().await;
            let closed = async { while let Some(Ok(_)) = stays.next().await {} };
            match timeout(Duration::from_secs(1), closed).await {
                Ok(()) => break,
                Err(_) => assert!(tries < 10, "it is still open"),
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_tunnel_says_why_it_cannot_connect() {
    const STOPPED: &str = "HTTP/1.1 409 Conflict\r\ncontent-type: application/json\r\n\
        content-length: 87\r\n\r\n\
        {\"error\":{\"code\":\"conflict\",\"message\":\"This database is not running.\",\"field\":null}}   ";
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let owner = web.session(&team.owner).await;
        let (status, _) = tunnel(&web, &id, &[("cookie", &owner)]).await.unwrap_err();
        assert_eq!(status, 409, "engine is not there");
        stand_in_engine(&web, STOPPED);
        let (status, text) = tunnel(&web, &id, &[("cookie", &owner)]).await.unwrap_err();
        assert_eq!(status, 409, "{text}");
        assert!(text.contains("This database is not running."), "{text}");
        assert!(opened(&web).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_database_is_opened_to_the_internet() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let owner = web.session(&team.owner).await;
        let line = format!("POST /databases/{id}/public-access");
        web.call(&owner, &line, json!({ "enabled": true, "port": 80 })).await.fails(400, "invalid");
        let answer = web.call(&owner, &line, json!({ "enabled": true, "port": 15432 })).await;
        assert!(!answer.text.contains("PRIVATE KEY"));
        answer.is(200);
        let connection = format!("GET /databases/{id}/connection");
        let open = web.call(&owner, &connection, Value::Null).await.is(200);
        assert_eq!(open["public_port"], 15432);
        let certificate = open["certificate"].as_str().unwrap();
        assert!(certificate.contains("BEGIN CERTIFICATE") && !certificate.contains("PRIVATE"));

        web.call(&owner, &line, json!({ "enabled": false })).await.is(200);
        let closed = web.call(&owner, &connection, Value::Null).await.is(200);
        assert_eq!((&closed["public_port"], &closed["certificate"]), (&Value::Null, &Value::Null));

        let member = web.session(&team.member).await;
        web.call(&member, &line, json!({ "enabled": true })).await.fails(403, "forbidden");

        // A list changes the firewall of the server.
        let admin = web.session(&team.admin).await;
        let limited = || json!({ "enabled": true, "allowed_addresses": ["203.0.113.7"] });
        let refused = web.call(&admin, &line, limited()).await;
        assert!(refused.status == 403 && refused.text.contains("servers.database_addresses"));
        web.call(&owner, &line, limited()).await.is(200);
        web.call(&admin, &line, json!({ "enabled": false })).await.is(200);
        web.call(&admin, &line, json!({ "enabled": true })).await.fails(403, "forbidden");
    })
    .await;
}

/// The rules are tested with the actions, and the copying with `engine`.
#[tokio::test]
async fn a_database_shows_newer_versions_and_the_way_back() {
    both(|db| async move {
        let (web, team, id) = with_database(db).await;
        let owner = web.session(&team.owner).await;
        let line = format!("GET /databases/{id}/versions");
        let read = async || web.call(&owner, &line, Value::Null).await.is(200);
        let now = read().await;
        assert_eq!((&now["version"], &now["way_back"]), (&json!("17"), &Value::Null));
        assert_eq!(now["newer"][0], "18");

        let store = json!({
            "team_id": team.id, "kind": "local", "name": "Here", "settings": { "folder": "/backups" }
        });
        let store = web.call(&owner, "POST /backup-stores", store).await.is(200)["id"].clone();
        let update = format!("POST /databases/{id}/version");
        let body = |version: &str| json!({ "version": version, "store_id": store });
        web.call(&owner, &update, body("16")).await.fails(400, "invalid");
        web.call(&owner, &update, body("18")).await.is(200);
        let shown = web.call(&owner, &format!("GET /services/{id}"), Value::Null).await.is(200);
        assert_eq!(shown["database"]["state"], "updating");

        // What `engine` does.
        let cx = &web.cx;
        let tx = cx.db.begin_write().await.unwrap();
        let all = jobs::Entity::find().all(&*tx).await.unwrap();
        let job = all.into_iter().find(|job| job.payload.0["version"] == "18").unwrap();
        let upgrade: Upgrade = serde_json::from_value(job.payload.0).unwrap();
        upgrade.save_volume(cx, &tx).await.unwrap();
        upgrade.finish(cx, &tx).await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let now = read().await;
        assert_eq!((&now["version"], &now["way_back"]["version"]), (&json!("18"), &json!("17")));
        // It comes back here, not from the bin.
        assert_eq!(web.call(&owner, "GET /bin", Value::Null).await.is(200)["items"], json!([]));
        let back = json!({ "volume_id": now["way_back"]["volume_id"] });
        let line = format!("POST /databases/{id}/go-back");
        let member = web.session(&team.member).await;
        web.call(&member, &line, back.clone()).await.fails(403, "forbidden");
        web.call(&owner, &line, back).await.is(200);
        let now = read().await;
        assert_eq!((&now["version"], &now["way_back"]["version"]), (&json!("17"), &json!("18")));

        // An empty one comes back in the same way. Here nothing runs, so there is nothing to empty.
        let line = format!("POST /databases/{id}/empty");
        web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        let error = web.call(&owner, &line, Value::Null).await.fails(409, "conflict");
        assert!(error.contains("has not started"), "{error}");

        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let line = format!("GET /databases/{id}/versions");
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn the_form_knows_every_kind_of_database() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let member = web.session(&team.member).await;
        let all = web.call(&member, "GET /databases/engines", Value::Null).await.is(200);
        let kind = |id: &str| {
            let all = all["items"].as_array().unwrap();
            all.iter().find(|kind| kind["id"] == id).unwrap().clone()
        };
        let postgres = kind("postgres");
        assert_eq!(postgres["name"], "PostgreSQL");
        assert!(postgres["versions"][0].is_string());
        for field in ["tls", "has_username", "has_database_name"] {
            assert_eq!(postgres[field], true, "{field}");
        }
        assert_eq!((&kind("dragonfly")["least_memory_mb"]), &json!(320));
        assert_eq!(kind("libsql")["has_username"], false);
        assert_eq!(
            (&postgres["tls_only"], &kind("mysql")["tls_only"]),
            (&json!(true), &json!(false))
        );
        assert_eq!(kind("redis")["has_database_name"], false);
        web.call("", "GET /databases/engines", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

/// Its address holds a token that only the server can make, so it is shown once.
#[tokio::test]
async fn a_database_with_a_token_shows_its_address_once() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let own = json!({ "engine": "libsql", "password": "correct horse" });
        let new = json!({ "kind": "database", "name": "Edge", "database": own });
        let made = new_service(&web, &owner, &team, new).await;
        assert!(!made.text.contains("correct horse"));
        let made = made.is(200);
        let url = made["connection_url"].as_str().unwrap();
        assert!(url.starts_with("http://edge:8080/?authToken="), "{url}");
        let line = format!("GET /databases/{}/connection", made["id"].as_str().unwrap());
        let shown = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(shown["url_without_password"], "http://edge:8080/");
    })
    .await;
}
