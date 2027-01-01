use podnest_db::{
    Db,
    entities::{audit_events, environments, jobs},
    kinds::JobState,
    testing::both,
    values::Json,
};

use super::*;
use crate::{
    Actor, LOCAL_SERVER, Outcome,
    areas::{
        compose::{CreateCompose, Stack, StopCompose},
        databases::{CreateDatabase, NewDatabase},
        deploy_times::{DeployTimes, QuietTime, SetDeployTimes, held},
        deploys::{UploadDeploy, set_stopped},
        projects::CreateProject,
        services::{CreateService, DeleteService},
    },
    preview, run,
    testing::Team,
};

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let mut shop = Self { cx, team, environment: String::new() };
        shop.environment = shop.place("Shop").await;
        shop
    }

    /// The environment of a new project.
    async fn place(&self, name: &str) -> String {
        let project = self.act(CreateProject::new(&self.team.id, name)).await;
        let first = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project.id))
            .one(self.cx.db.read());
        first.await.unwrap().unwrap().id
    }

    async fn act<A: Action>(&self, action: A) -> A::Output {
        done(run(&self.cx, &self.team.owner, action).await)
    }

    async fn app(&self, name: &str, source: Option<SourceKind>) -> String {
        let mut new = CreateService::new(&self.environment, ServiceKind::App, name);
        new.source = source.map(|kind| SourceSpec {
            repo: (kind == SourceKind::Git).then(|| "https://git.example/shop.git".to_owned()),
            ..SourceSpec::of(kind)
        });
        self.act(new).await.id
    }

    async fn git(&self, name: &str) -> String {
        self.app(name, Some(SourceKind::Git)).await
    }

    fn all(&self) -> DeployAll {
        DeployAll::new(&self.environment, &self.team.owner.id)
    }

    async fn deploys(&self) -> Vec<deploys::Model> {
        let rows = deploys::Entity::find().order_by_asc(deploys::Column::Id);
        rows.all(self.cx.db.read()).await.unwrap()
    }

    /// Gives an app a version that visitors see, and pauses its automatic deploys if asked.
    async fn live(&self, id: &str, paused: bool) {
        let deploy = self.act(CreateDeploy::new(id, None)).await.id;
        let tx = self.cx.db.begin_write().await.unwrap();
        queue::cancel_waiting(&tx, &deploy_group(id)).await.unwrap();
        let row = deploys::ActiveModel {
            id: Set(deploy.clone()),
            state: Set(DeployState::Ready),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        let row = services::ActiveModel {
            id: Set(id.to_owned()),
            live_deploy_id: Set(Some(deploy)),
            auto_deploy_paused_at: Set(paused.then(|| self.cx.clock.now_ms())),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }
}

fn done<T>(outcome: Result<Outcome<T>>) -> T {
    match outcome.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn started(all: &DeployedAll) -> Vec<&str> {
    all.started.iter().map(|one| &*one.name).collect()
}

fn skipped(all: &DeployedAll) -> Vec<(&str, &str)> {
    all.skipped.iter().map(|one| (&*one.name, &*one.reason)).collect()
}

#[tokio::test]
async fn every_app_and_compose_project_gets_a_deploy_in_the_queue() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let web = shop.git("Web").await;
        let file = "services: { web: { image: nginx } }";
        let blog = CreateCompose::new(&shop.environment, "Blog", Stack::new(file));
        let blog = shop.act(blog).await.id;
        let database = CreateDatabase::new(NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: LOCAL_SERVER.into(),
            name: "db".into(),
            engine: "postgres".into(),
            ..Default::default()
        });
        shop.act(database.unwrap()).await;
        let gone = shop.git("Gone").await;
        shop.act(DeleteService { id: gone }).await;
        let here = shop.environment.clone();
        shop.environment = shop.place("Other").await;
        shop.git("Elsewhere").await;
        shop.environment = here;

        // Whoever may deploy one app may deploy all.
        let mut all = shop.all();
        all.actor_id = Some(shop.team.member.id.clone());
        let all = done(run(&shop.cx, &shop.team.member, all).await);
        assert_eq!(started(&all), ["Web", "Blog"]);
        assert_eq!(skipped(&all), []);
        let rows = shop.deploys().await;
        let of = |row: &deploys::Model| (row.id.clone(), row.service_id.clone(), row.number);
        assert_eq!(
            rows.iter().map(of).collect::<Vec<_>>(),
            [
                (all.started[0].deploy_id.clone(), web, 1),
                (all.started[1].deploy_id.clone(), blog, 1)
            ]
        );
        for row in rows {
            assert_eq!((row.state, row.trigger), (DeployState::Queued, DeployTrigger::Manual));
            assert_eq!(row.actor_id.as_ref(), Some(&shop.team.member.id));
            let job = jobs::Entity::find()
                .filter(jobs::Column::GroupKey.eq(deploy_group(&row.service_id)))
                .filter(jobs::Column::State.eq(JobState::Waiting))
                .one(shop.cx.db.read());
            let job = job.await.unwrap().unwrap();
            assert_eq!(job.payload.0, json!({ "handler": "deploy", "deploy_id": row.id }));
        }
    })
    .await;
}

#[tokio::test]
async fn what_cannot_be_deployed_is_left_out_with_a_reason() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.app("No code", None).await;
        shop.app("No files", Some(SourceKind::Upload)).await;
        let files = shop.app("Files", Some(SourceKind::Upload)).await;
        shop.act(UploadDeploy::new(&files)).await;
        shop.live(&files, false).await;
        let running = shop.git("Running").await;
        shop.act(CreateDeploy::new(&running, None)).await;
        let stopped = shop.git("Stopped").await;
        shop.live(&stopped, false).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        set_stopped(&tx, &stopped, true).await.unwrap();
        tx.commit().await.unwrap();
        let file = "services: { web: { image: nginx } }";
        let blog = CreateCompose::new(&shop.environment, "Blog", Stack::new(file));
        let blog = shop.act(blog).await.id;
        shop.act(StopCompose { id: blog }).await;
        let back = shop.git("Went back").await;
        shop.live(&back, true).await;
        shop.git("Web").await;
        let before = shop.deploys().await.len();

        let seen = preview(&shop.cx, &shop.team.owner, shop.all()).await.unwrap();
        assert_eq!(seen.after["deploys"], json!(["Web"]));
        assert_eq!(seen.after["deploys_again"], json!(["Files"]));
        assert_eq!(seen.warnings.len(), 6);
        assert_eq!(
            seen.warnings[0],
            "\"No code\" is left out. Choose first where the code of this service comes from."
        );
        assert_eq!(shop.deploys().await.len(), before, "a look changes nothing");

        let all = shop.act(shop.all()).await;
        assert_eq!(started(&all), ["Files", "Web"]);
        let reasons = skipped(&all);
        let names: Vec<_> = reasons.iter().map(|one| one.0).collect();
        assert_eq!(names, ["No code", "No files", "Running", "Stopped", "Blog", "Went back"]);
        assert_eq!(reasons[1].1, "No files were sent to it yet.");
        assert_eq!(reasons[2].1, "It is being deployed already.");
        assert_eq!(reasons[3].1, "Someone stopped it. Start it first.");
        assert_eq!(reasons[4].1, "Someone stopped it. Start it first.");
        assert_eq!(
            reasons[5].1,
            "Its automatic deploys are paused, so visitors would not see a new version. Resume \
             them first."
        );
        assert_eq!(shop.deploys().await.len(), before + 2);

        // Twice in a row starts nothing twice.
        let again = shop.act(shop.all()).await;
        assert_eq!(started(&again), [""; 0]);
        assert_eq!(shop.deploys().await.len(), before + 2);
    })
    .await;
}

#[tokio::test]
async fn an_imported_app_that_was_never_live_is_deployed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.git("Web").await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let row = services::ActiveModel {
            id: Set(app),
            auto_deploy_paused_at: Set(Some(shop.cx.clock.now_ms())),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(started(&shop.act(shop.all()).await), ["Web"]);
    })
    .await;
}

#[tokio::test]
async fn those_that_are_live_can_be_left_alone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let live = shop.git("Live").await;
        shop.live(&live, false).await;
        shop.git("New").await;
        let mut all = shop.all();
        all.only_not_live = true;
        let all = shop.act(all).await;
        assert_eq!(started(&all), ["New"]);
        assert_eq!(skipped(&all), [("Live", "It is live already.")]);
    })
    .await;
}

#[tokio::test]
async fn a_time_without_deploys_still_counts() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.git("Web").await;
        let now = chrono::DateTime::from_timestamp_millis(shop.cx.clock.now_ms()).unwrap();
        let time = |hours: i64| (now + chrono::Duration::hours(hours)).format("%H:00").to_string();
        let quiet = QuietTime { days: (1..=7).collect(), from: time(-1), until: time(2) };
        let times = Some(DeployTimes { time_zone: "UTC".into(), quiet: vec![quiet] });
        shop.act(SetDeployTimes { service_id: app.clone(), times }).await;
        let seen = preview(&shop.cx, &shop.team.owner, shop.all()).await.unwrap();
        assert_eq!(
            seen.warnings,
            ["\"Web\" has times without deploys. If this is one, its deploy waits until it is over."]
        );
        let all = shop.act(shop.all()).await;
        let waits = held(shop.cx.db.read(), &app).await.unwrap().unwrap();
        assert_eq!(waits.deploy_id, all.started[0].deploy_id);
        // It waits, and nothing takes its place.
        assert_eq!(
            skipped(&shop.act(shop.all()).await),
            [("Web", "A deploy of it already waits for its time.")]
        );
    })
    .await;
}

#[tokio::test]
async fn it_takes_the_right_to_deploy_and_is_recorded_once() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.git("Web").await;
        shop.git("Api").await;
        let other = Team::add(&shop.cx, "other").await;
        let refused = run(&shop.cx, &other.owner, shop.all()).await.err().unwrap();
        assert_eq!(refused.code(), "not_found");
        assert!(shop.deploys().await.is_empty());

        // An AI may do it, as it may deploy one app.
        let ai = Actor { kind: crate::ActorKind::Mcp, ..shop.team.key.clone() };
        assert_eq!(started(&done(run(&shop.cx, &ai, shop.all()).await)), ["Web", "Api"]);
        let records = audit_events::Entity::find()
            .filter(audit_events::Column::TeamId.eq(&shop.team.id))
            .filter(audit_events::Column::Action.starts_with("deploys."))
            .all(shop.cx.db.read())
            .await
            .unwrap();
        let [record] = &records[..] else { panic!("{records:?}") };
        assert_eq!(record.action, "deploys.create_all");
        assert_eq!(record.target_id.as_ref(), Some(&shop.environment));
        let Some(Json(after)) = &record.after else { panic!("{record:?}") };
        assert_eq!(after["deploys"], json!(["Web", "Api"]));
    })
    .await;
}

#[tokio::test]
async fn stopping_all_and_an_undo_leave_what_was_stopped_before() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, api, old) = (shop.git("Web").await, shop.git("API").await, shop.git("Old").await);
        for id in [&web, &api, &old] {
            shop.live(id, false).await;
        }
        shop.git("Never live").await;
        let file = "services: { web: { image: nginx } }";
        let blog = CreateCompose::new(&shop.environment, "Blog", Stack::new(file));
        let blog = shop.act(blog).await.id;
        shop.act(StopApp { id: old.clone() }).await;
        let stopped = async || {
            let mut all = Vec::new();
            for id in [&web, &api, &old, &blog] {
                let row = services::Entity::find_by_id(id).one(shop.cx.db.read()).await;
                let in_settings = row.unwrap().unwrap().settings.0["stopped"] == true;
                all.push(in_settings || is_stopped(shop.cx.db.read(), id).await.unwrap());
            }
            all
        };
        assert_eq!(stopped().await, [false, false, true, false]);

        let all = || StopAll { environment_id: shop.environment.clone(), only: None };
        assert!(run(&shop.cx, &shop.team.member, all()).await.is_err());
        let Outcome::Done { value, audit_event_id } =
            run(&shop.cx, &shop.team.owner, all()).await.unwrap()
        else {
            panic!("it waits")
        };
        assert_eq!(value.services, [web.clone(), api.clone(), blog.clone()]);
        assert_eq!(stopped().await, [true; 4]);
        assert!(run(&shop.cx, &shop.team.owner, all()).await.is_err(), "nothing runs any more");

        // Somebody was faster with one of them.
        shop.act(StartApp { id: web.clone() }).await;
        crate::undo(&shop.cx, &shop.team.owner, &audit_event_id).await.unwrap();
        assert_eq!(stopped().await, [false, false, true, false]);

        shop.act(StartAll { environment_id: shop.environment.clone(), only: None }).await;
        assert_eq!(stopped().await, [false; 4]);
    })
    .await;
}
