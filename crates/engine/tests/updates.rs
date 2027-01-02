use std::{path::Path, sync::Arc};

use podnest_actions::{Actor, Cx, LOCAL_SERVER, areas::system::UpdatePodnest, run, testing::Team};
use podnest_core::{Config, new_id};
use podnest_db::{
    entities::{audit_events, jobs, notification_targets, settings},
    kinds::JobState,
    queue::{self, JobKind},
    sea_orm::{ActiveValue::Set, EntityTrait, QueryOrder},
    testing::both,
    values::Json,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::LocalHost,
    routes::Caddy,
    work::{Every, Handler},
};
use podnest_integrations::network::allow_this_machine;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Runs only what belongs to updates, because the other checks of engine would look at the Docker of
/// this machine.
struct Updates(Arc<Engine>);

impl Updates {
    fn new(cx: Cx, folder: &Path) -> Self {
        let config = Config { engine_socket: folder.join("engine.sock"), ..Config::default() };
        let host = Arc::new(LocalHost::from_env(&config).unwrap());
        let caddy = Caddy::new(config.caddy_socket.clone());
        let builder = Arc::new(Builder::new("not-used", IDLE).unwrap());
        Self(Arc::new(Engine::new(cx, config, host, caddy, builder)))
    }

    /// Asks the stand-in for the registry, if a day is over.
    async fn ask_for_newest(&self) {
        let mut checks = inventory::iter::<Every>.into_iter();
        let check = checks.find(|check| check.name == "updates.look").unwrap();
        (check.run)(self.0.clone()).await.unwrap();
    }

    async fn look(&self) {
        let mut checks = inventory::iter::<Every>.into_iter();
        let check = checks.find(|check| check.name == "updates.automatic").unwrap();
        (check.run)(self.0.clone()).await.unwrap();

        let (db, clock) = (&self.0.cx.db, &*self.0.cx.clock);
        let kind = JobKind::Update;
        let job = queue::claim(db, clock, "test", LOCAL_SERVER, kind, 1).await.unwrap();
        let Some(job) = job else { return };
        let mut handlers = inventory::iter::<Handler>.into_iter();
        let name = job.payload["handler"].as_str().unwrap();
        let handler = handlers.find(|one| one.kind == kind && one.name == name).unwrap();
        let (id, tries) = (job.id.clone(), job.tries);
        let result = (handler.run)(self.0.clone(), job, CancellationToken::new()).await;
        let error = result.err().map(|error| error.public_message());
        queue::finish(db, clock, &id, "test", tries, error).await.unwrap();
    }
}

fn request(folder: &Path) -> Option<String> {
    std::fs::read_to_string(folder.join("update-request")).ok()
}

/// What the server does with a request.
fn answer(folder: &Path, state: &str, tried: &str, at_ms: i64) {
    std::fs::remove_file(folder.join("update-request")).unwrap();
    let status = json!({
        "state": state, "version": "0.1.0", "tried": tried, "message": "It broke.", "at": at_ms / 1000
    });
    std::fs::write(folder.join("update-status.json"), status.to_string()).unwrap();
}

async fn switch_on_automatic(cx: &Cx) {
    switch_on(cx, "updates.automatic").await;
}

async fn switch_on(cx: &Cx, key: &str) {
    let tx = cx.db.begin_write().await.unwrap();
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key.to_owned()),
        value: Set(Some(Json(json!(true)))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_update_that_somebody_started_is_passed_to_the_server() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let folder = tempfile::tempdir().unwrap();
        let updates = Updates::new(cx.clone(), folder.path());
        updates.look().await;
        assert_eq!(request(folder.path()), None);

        run(&cx, &team.owner, UpdatePodnest::default()).await.unwrap();
        updates.look().await;
        assert_eq!(request(folder.path()).as_deref(), Some("latest\n"));
        // Done before the server stops engine, so it does not run again afterwards.
        let job = jobs::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!((job.state, job.error), (JobState::Done, None));
        let left: Vec<_> = std::fs::read_dir(folder.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    })
    .await;
}

#[tokio::test]
async fn a_request_that_cannot_be_written_fails_with_a_reason() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let updates = Updates::new(cx.clone(), Path::new("/nowhere"));
        run(&cx, &team.owner, UpdatePodnest::default()).await.unwrap();
        updates.look().await;
        let job = jobs::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(job.state, JobState::Failed);
        assert!(job.error.unwrap().contains("podnest-admin update"));
    })
    .await;
}

#[tokio::test]
async fn automatic_updates_ask_once_a_day_and_only_when_switched_on() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let folder = tempfile::tempdir().unwrap();
        let updates = Updates::new(cx.clone(), folder.path());
        updates.look().await;
        team.clock.advance(DAY);
        updates.look().await;
        assert_eq!(request(folder.path()), None);

        switch_on_automatic(&cx).await;
        team.clock.advance(DAY);
        updates.look().await;
        assert_eq!(request(folder.path()).as_deref(), Some("latest\nautomatic\n"));
        let record = audit_events::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(record.actor_id.as_deref(), Some("automatic updates"));

        // A failed download is tried again, but not before the next day.
        answer(folder.path(), "failed", "", 1000);
        team.clock.advance(DAY / 2);
        updates.look().await;
        assert_eq!(request(folder.path()), None);
        team.clock.advance(DAY);
        updates.look().await;
        assert!(request(folder.path()).is_some());
    })
    .await;
}

/// The server knows which version did not start, and leaves only that one out.
#[tokio::test]
async fn a_version_that_did_not_start_does_not_end_automatic_updates() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let folder = tempfile::tempdir().unwrap();
        let updates = Updates::new(cx.clone(), folder.path());
        switch_on_automatic(&cx).await;
        updates.look().await;
        for _ in 0..3 {
            answer(folder.path(), "failed", "0.2.0", cx.clock.now_ms());
            updates.look().await;
            assert_eq!(request(folder.path()), None, "not before the next day");
            team.clock.advance(DAY * 2);
            updates.look().await;
            assert_eq!(request(folder.path()).as_deref(), Some("latest\nautomatic\n"));
        }
        // A person may try the same version again.
        answer(folder.path(), "failed", "0.2.0", cx.clock.now_ms());
        let person = Actor::person(&team.owner.id, None);
        run(&cx, &person, UpdatePodnest::default()).await.unwrap();
        updates.look().await;
        assert_eq!(request(folder.path()).as_deref(), Some("latest\n"));
    })
    .await;
}

async fn told(cx: &Cx) -> Vec<Value> {
    let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id).all(cx.db.read()).await.unwrap();
    let jobs = jobs.into_iter().map(|job| job.payload.0).filter(|job| job["handler"] == "notify");
    jobs.map(|job| job["notice"].clone()).collect()
}

async fn wants_messages(cx: &Cx, team: &str) {
    let tx = cx.db.begin_write().await.unwrap();
    notification_targets::Entity::insert(notification_targets::ActiveModel {
        id: Set(new_id("ntt")),
        team_id: Set(team.to_owned()),
        provider: Set("webhook".into()),
        name: Set("Hook".into()),
        settings_sealed: Set(String::new().into()),
        events: Set(Json(json!(["server.*"]))),
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn the_first_team_hears_once_about_each_version_that_failed() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        for team in [&team.id, &other.id] {
            wants_messages(&cx, team).await;
        }
        let folder = tempfile::tempdir().unwrap();
        let updates = Updates::new(cx.clone(), folder.path());
        let says = |state: &str, tried: &str, at| {
            std::fs::write(folder.path().join("update-request"), "").unwrap();
            answer(folder.path(), state, tried, at);
        };

        // The server was offline, or all went well.
        says("failed", "", cx.clock.now_ms());
        updates.look().await;
        says("done", "0.2.0", cx.clock.now_ms());
        updates.look().await;
        // From long ago, and somebody updated on the server since.
        says("failed", "0.2.0", cx.clock.now_ms() - 2 * DAY.as_millis() as i64);
        updates.look().await;
        // Somebody went back from this version, and then forward again on the server.
        says("failed", env!("CARGO_PKG_VERSION"), cx.clock.now_ms());
        updates.look().await;
        // Or even further.
        says("failed", "0.0.9", cx.clock.now_ms());
        updates.look().await;
        // Going back was on purpose, whatever runs now.
        let went_back = json!({
            "state": "failed", "tried": "0.3.0", "message": "Somebody went back from 0.3.0.",
            "at": cx.clock.now_ms() / 1000, "went_back": true,
        });
        std::fs::write(folder.path().join("update-status.json"), went_back.to_string()).unwrap();
        updates.look().await;
        assert_eq!(told(&cx).await, Vec::<Value>::new());

        for _ in 0..3 {
            says("failed", "0.3.0", cx.clock.now_ms());
            updates.look().await;
            updates.look().await;
            team.clock.advance(DAY);
        }
        let messages = told(&cx).await;
        assert_eq!(messages.len(), 1, "only the first team, and only once: {messages:?}");
        assert_eq!(messages[0]["event"], "server.update_failed");
        assert_eq!(messages[0]["title"], "The update of Podnest to 0.3.0 failed");
        assert!(messages[0]["text"].as_str().unwrap().contains("It broke."), "{messages:?}");

        says("failed", "0.4.0", cx.clock.now_ms());
        updates.look().await;
        assert_eq!(told(&cx).await.len(), 2);
    })
    .await;
}

/// A registry that has one image for two kinds of computers, as Podnest's own is.
async fn registry(version: &str) -> MockServer {
    let server = MockServer::start().await;
    let digest = |letter: &str| format!("sha256:{}", letter.repeat(64));
    let realm = format!("Bearer realm=\"{}/token\",service=\"here\"", server.uri());
    let token = json!({ "token": "t0ken" });
    let mount = async |at: String, body: Value| {
        let known = Mock::given(method("GET")).and(path(at));
        let known = known.and(header("authorization", "Bearer t0ken"));
        known.respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(&server).await;
    };
    let list = json!({ "manifests": [{ "digest": digest("a") }, { "digest": digest("b") }] });
    mount("/v2/team/podnest/manifests/latest".into(), list).await;
    let image = json!({ "config": { "digest": digest("c") } });
    mount(format!("/v2/team/podnest/manifests/{}", digest("a")), image).await;
    let about = json!({ "config": { "Labels": { "org.opencontainers.image.version": version } } });
    mount(format!("/v2/team/podnest/blobs/{}", digest("c")), about).await;
    let answer = ResponseTemplate::new(200).set_body_json(token);
    Mock::given(path("/token")).respond_with(answer).mount(&server).await;
    let ask = ResponseTemplate::new(401).insert_header("WWW-Authenticate", &*realm);
    Mock::given(method("GET")).respond_with(ask).mount(&server).await;
    server
}

#[tokio::test]
async fn the_first_team_hears_once_about_a_new_version() {
    allow_this_machine();
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        wants_messages(&cx, &team.id).await;
        let folder = tempfile::tempdir().unwrap();
        let updates = Updates::new(cx.clone(), folder.path());
        let server = registry("99.0.0").await;
        updates.0.own_image.set(format!("{}/team/podnest", server.address())).unwrap();
        updates.ask_for_newest().await;
        assert!(server.received_requests().await.unwrap().is_empty(), "off at first");

        switch_on(&cx, "updates.look").await;
        updates.ask_for_newest().await;
        let asked = server.received_requests().await.unwrap();
        assert!(!asked.is_empty());
        for request in &asked {
            let text = format!("{} {:?}", request.url, request.headers);
            assert!(!text.contains(env!("CARGO_PKG_VERSION")), "it says what runs here: {text}");
        }
        for _ in 0..3 {
            updates.ask_for_newest().await;
        }
        assert_eq!(server.received_requests().await.unwrap().len(), asked.len(), "once a day");
        team.clock.advance(DAY);
        updates.ask_for_newest().await;
        assert!(server.received_requests().await.unwrap().len() > asked.len());

        let messages = told(&cx).await;
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0]["event"], "server.update_ready");
        assert_eq!(messages[0]["title"], "Podnest 99.0.0 is out");
    })
    .await;
}

#[tokio::test]
async fn nobody_hears_about_a_version_that_is_not_newer_or_comes_by_itself() {
    allow_this_machine();
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        wants_messages(&cx, &team.id).await;
        switch_on(&cx, "updates.look").await;
        let folder = tempfile::tempdir().unwrap();
        for version in [env!("CARGO_PKG_VERSION"), "0.0.1", "<b>99.0.0</b>", "latest"] {
            let updates = Updates::new(cx.clone(), folder.path());
            let server = registry(version).await;
            updates.0.own_image.set(format!("{}/team/podnest", server.address())).unwrap();
            updates.ask_for_newest().await;
            team.clock.advance(DAY);
        }
        // Nothing answers there.
        let updates = Updates::new(cx.clone(), folder.path());
        updates.0.own_image.set("127.0.0.1:9/team/podnest".into()).unwrap();
        updates.ask_for_newest().await;
        team.clock.advance(DAY);

        switch_on_automatic(&cx).await;
        let updates = Updates::new(cx.clone(), folder.path());
        let server = registry("99.0.0").await;
        updates.0.own_image.set(format!("{}/team/podnest", server.address())).unwrap();
        updates.ask_for_newest().await;
        assert_eq!(told(&cx).await, Vec::<Value>::new());
    })
    .await;
}
