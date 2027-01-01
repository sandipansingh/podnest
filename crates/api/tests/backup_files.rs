//! Downloading a backup, and sending a file for a database. A stand-in answers for `engine`, whose
//! own tests use real databases.

mod common;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::{Body, Bytes},
    http::StatusCode,
    response::IntoResponse,
};

use common::{Reply, Web, request};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use podnest_actions::{
    areas::{
        backups::{CreateBackup, FILE_ENDING, dumps},
        databases::{CreateDatabase, NewDatabase},
    },
    run,
    testing::Team,
};
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    entities::{api_keys, backups, environments, jobs},
    kinds::{BackupState, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tower::ServiceExt;

struct Shop {
    web: Web,
    team: Team,
    owner: String,
    environment: String,
    service: String,
    store: String,
    backup: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let environment = new_environment(&web, &owner, &team).await;
        let service = new_database(&web, &team, &environment, "Shop DB").await;
        let store = new_store(&web, &owner, &team).await;
        let made = run(&web.cx, &team.owner, CreateBackup::new(&service, &store)).await.unwrap();
        let backup = value(made).id;
        let tx = web.cx.db.begin_write().await.unwrap();
        let row = backups::Entity::find_by_id(&backup).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.state = Set(BackupState::Done);
        row.location = Set(Some(format!("shop-db/2027-01-01T03-00Z-{backup}.backup")));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        Self { web, team, owner, environment, service, store, backup }
    }

    /// Where a file for this database goes to.
    fn load(&self, service: &str) -> String {
        format!("POST /databases/{service}/backup-from-file?store_id={}", self.store)
    }

    /// A key of the owner for an AI.
    async fn ai(&self) -> String {
        let token = guard::new_token("pod_").unwrap();
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let key = api_keys::ActiveModel {
            id: Set(new_id("key")),
            team_id: Set(self.team.id.clone()),
            user_id: Set(Some(self.team.owner.id.clone())),
            name: Set("ai".to_owned()),
            token_hash: Set(guard::hash_token(&token)),
            permissions: Set(Json(json!(["*"]))),
            ..Default::default()
        };
        api_keys::Entity::insert(key).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        token
    }

    async fn send(&self, who: &str, line: &str, body: impl Into<Body>) -> Reply {
        let key = who.starts_with("pod_");
        let mut request = request(if key { "" } else { who }, line, Value::Null);
        let headers = request.headers_mut();
        headers.insert("content-type", "application/octet-stream".parse().unwrap());
        if key {
            headers.insert("authorization", format!("Bearer {who}").parse().unwrap());
            headers.insert("x-podnest-client", "mcp".parse().unwrap());
        }
        *request.body_mut() = body.into();
        self.web.send(request).await
    }

    async fn history(&self) -> String {
        let events = self.web.call(&self.owner, "GET /audit-events", Value::Null).await;
        events.is(200).to_string()
    }

    /// Every file that was sent and is still there.
    fn saved(&self) -> Vec<PathBuf> {
        let folders = std::fs::read_dir(dumps(self.web.folder.path())).into_iter().flatten();
        folders
            .flat_map(|folder| std::fs::read_dir(folder.unwrap().path()).unwrap())
            .map(|file| file.unwrap().path())
            .collect()
    }

    /// Answers for `engine`, and notes what it was asked.
    fn engine(&self, whole: bool) -> Arc<Mutex<Vec<String>>> {
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let notes = asked.clone();
        let router = Router::new().fallback(move |uri: axum::http::Uri| async move {
            if uri.path() == "/wake" {
                return StatusCode::OK.into_response();
            }
            notes.lock().unwrap().push(uri.to_string());
            let data = Ok(Bytes::from_static(b"PGDMP the data"));
            let end = futures_util::stream::once(async {
                // Late enough that the start of the answer is out by then.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                Err(std::io::Error::other("damaged"))
            });
            let end = end.take(usize::from(!whole));
            let body = Body::from_stream(futures_util::stream::iter([data]).chain(end));
            ([(FILE_ENDING, "zip")], body).into_response()
        });
        let socket = self.web.folder.path().join("engine.sock");
        std::fs::remove_file(&socket).ok();
        let listener = UnixListener::bind(socket).unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await });
        asked
    }
}

async fn new_environment(web: &Web, owner: &str, team: &Team) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project))
        .one(web.cx.db.read())
        .await
        .unwrap();
    environment.unwrap().id
}

async fn new_database(web: &Web, team: &Team, environment: &str, name: &str) -> String {
    let database = CreateDatabase::new(NewDatabase {
        environment_id: environment.into(),
        server_id: podnest_actions::LOCAL_SERVER.into(),
        name: name.into(),
        engine: "postgres".into(),
        ..Default::default()
    });
    value(run(&web.cx, &team.owner, database.unwrap()).await.unwrap()).id
}

async fn new_store(web: &Web, owner: &str, team: &Team) -> String {
    let store = json!({
        "team_id": team.id, "kind": "webdav", "name": "NAS",
        "settings": { "url": "https://nas.example.com/", "username": "me", "password": "x" },
    });
    let store = web.call(owner, "POST /backup-stores", store).await.is(200);
    store["id"].as_str().unwrap().to_owned()
}

fn value<T>(outcome: podnest_actions::Outcome<T>) -> T {
    match outcome {
        podnest_actions::Outcome::Done { value, .. } => value,
        podnest_actions::Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn a_backup_is_downloaded_only_with_the_rights_to_its_data() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let asked = shop.engine(true);
        let line = format!("GET /backups/{}/download", shop.backup);
        let member = shop.web.session(&shop.team.member).await;
        let stranger = shop.web.session(&Team::add(&shop.web.cx, "other").await.owner).await;

        shop.send("", &line, "").await.fails(401, "signed_out");
        shop.send(&stranger, &line, "").await.fails(404, "not_found");
        shop.send(&member, &line, "").await.fails(403, "forbidden");
        shop.send(&shop.ai().await, &line, "").await.fails(403, "forbidden");
        assert!(asked.lock().unwrap().is_empty());
        let history = shop.history().await;
        assert!(history.contains("backups.download.refused"), "{history}");
        assert!(!history.contains("\"backups.download\""), "{history}");

        shop.send(&shop.owner, &format!("{line}?check=true"), "").await.is(204);
        assert!(!shop.history().await.contains("\"backups.download\""));

        let answer = shop.web.router.clone().oneshot(request(&shop.owner, &line, Value::Null));
        let answer = answer.await.unwrap();
        assert_eq!(answer.status(), 200);
        let header = |name: &str| answer.headers()[name].to_str().unwrap().to_owned();
        assert_eq!(
            header("content-disposition"),
            "attachment; filename=\"shop-db-2027-01-01T03-00Z.dump\""
        );
        assert_eq!(header("content-type"), "application/octet-stream");
        assert_eq!(header("cache-control"), "no-store");
        assert!(header("content-security-policy").starts_with("sandbox"));
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"PGDMP the data");
        assert_eq!(*asked.lock().unwrap(), [format!("/backups/{}/content", shop.backup)]);
        assert!(shop.history().await.contains("\"backups.download\""));

        // Only `engine` knows what the file of a database inside a project is.
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let row = backups::Entity::find_by_id(&shop.backup).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.part = Set(Some("db".into()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let answer = shop.web.router.clone().oneshot(request(&shop.owner, &line, Value::Null));
        let name = answer.await.unwrap().headers()["content-disposition"].clone();
        assert_eq!(name, "attachment; filename=\"shop-db-db-2027-01-01T03-00Z.zip\"");

        // A damaged file never ends like a whole one.
        shop.engine(false);
        let answer = shop.web.router.clone().oneshot(request(&shop.owner, &line, Value::Null));
        let answer = answer.await.unwrap();
        assert_eq!(answer.status(), 200);
        assert!(answer.into_body().collect().await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_file_is_saved_for_engine_and_becomes_a_backup() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let line = shop.load(&shop.service);
        let member = shop.web.session(&shop.team.member).await;
        let stranger = shop.web.session(&Team::add(&shop.web.cx, "other").await.owner).await;
        shop.send("", &line, "x").await.fails(401, "signed_out");
        shop.send(&stranger, &line, "x").await.fails(404, "not_found");
        shop.send(&member, &line, "x").await.fails(403, "forbidden");
        shop.send(&shop.ai().await, &line, "x").await.fails(403, "forbidden");
        assert!(shop.history().await.contains("backups.from_file.refused"));
        shop.send(&shop.owner, &line, "").await.fails(400, "invalid");
        let broken = futures_util::stream::iter([Ok("x"), Err("the cable was pulled")]);
        shop.send(&shop.owner, &line, Body::from_stream(broken)).await.fails(400, "invalid");
        let mut big = request(&shop.owner, &line, Value::Null);
        big.headers_mut().insert("content-length", "9999999999".parse().unwrap());
        assert!(shop.web.send(big).await.fails(400, "invalid").contains("5120 MB"));
        assert!(shop.saved().is_empty(), "{:?}", shop.saved());

        let plan = shop.send(&shop.owner, &format!("{line}&plan=true"), "").await.is(200);
        let warnings = plan["change"]["warnings"].to_string();
        assert!(warnings.contains("does not change yet"), "{plan}");

        let made = shop.send(&shop.owner, &line, "CREATE TABLE a ();").await.is(200);
        let id = made["id"].as_str().unwrap();
        let file = dumps(shop.web.folder.path()).join(&shop.service).join(format!("{id}.dump"));
        assert_eq!(shop.saved(), std::slice::from_ref(&file));
        assert_eq!(std::fs::read(file).unwrap(), b"CREATE TABLE a ();");
        let shown = shop.web.call(&shop.owner, &format!("GET /backups/{id}"), Value::Null).await;
        let shown = shown.is(200);
        assert_eq!((&shown["reason"], &shown["state"]), (&json!("upload"), &json!("queued")));
        assert!(shop.history().await.contains("sha256"));

        // One at a time. What was sent for nothing does not stay.
        shop.send(&shop.owner, &line, "x").await.fails(409, "conflict");
        assert_eq!(shop.saved().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_file_that_does_not_fit_says_why() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let made = shop.send(&shop.owner, &shop.load(&shop.service), "not a dump").await.is(200);
        let id = made["id"].as_str().unwrap().to_owned();
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let all = jobs::Entity::find().all(&*tx).await.unwrap();
        let job = all.into_iter().find(|job| job.payload.0["backup_id"] == *id).unwrap();
        let mut job = job.into_active_model();
        job.state = Set(JobState::Failed);
        job.error = Set(Some("The file could not be read.".to_owned()));
        job.update(&*tx).await.unwrap();
        let row = backups::Entity::find_by_id(&id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.state = Set(BackupState::Failed);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let shown = shop.web.call(&shop.owner, &format!("GET /backups/{id}"), Value::Null).await;
        assert_eq!(shown.is(200)["error"], "The file could not be read.");
    })
    .await;
}

#[tokio::test]
async fn a_team_cannot_fill_the_disk_with_files_that_wait() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut sent = Vec::new();
        for name in ["one", "two", "three"] {
            let service = new_database(&shop.web, &shop.team, &shop.environment, name).await;
            let made = shop.send(&shop.owner, &shop.load(&service), "x").await.is(200);
            sent.push(made["id"].as_str().unwrap().to_owned());
        }
        let line = shop.load(&shop.service);
        let said = shop.send(&shop.owner, &line, "x").await.fails(409, "conflict");
        assert!(said.contains("3 files"), "{said}");
        // The page says it before anybody sends a file.
        shop.send(&shop.owner, &format!("{line}&plan=true"), "").await.fails(409, "conflict");
        assert_eq!(shop.saved().len(), 3);

        // Another team still has all its places.
        let other = Team::add(&shop.web.cx, "other").await;
        let owner = shop.web.session(&other.owner).await;
        let environment = new_environment(&shop.web, &owner, &other).await;
        let service = new_database(&shop.web, &other, &environment, "theirs").await;
        let store = new_store(&shop.web, &owner, &other).await;
        let theirs = format!("POST /databases/{service}/backup-from-file?store_id={store}");
        shop.send(&owner, &theirs, "x").await.is(200);

        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let row = backups::Entity::find_by_id(&sent[0]).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.state = Set(BackupState::Failed);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.send(&shop.owner, &line, "x").await.is(200);
    })
    .await;
}
