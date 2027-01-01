use std::time::Duration;

use podnest_db::{Db, entities::environments, testing::both};

use super::*;
use crate::{
    Outcome,
    areas::{
        deploys::{CancelDeploy, CreateDeploy, DeployAll},
        git::{PushJob, enqueue},
        projects::CreateProject,
        services::CreateService,
    },
    run,
    testing::Team,
    undo,
};

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
}

fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let mut shop = Self { cx, team, environment: String::new() };
        shop.environment = shop.place("Shop").await;
        shop
    }

    async fn place(&self, name: &str) -> String {
        let project = self.act(CreateProject::new(&self.team.id, name)).await;
        let first = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project.id))
            .one(self.cx.db.read());
        first.await.unwrap().unwrap().id
    }

    async fn act<A: Action>(&self, action: A) -> A::Output {
        done(run(&self.cx, &self.team.owner, action).await).0
    }

    async fn app(&self, name: &str) -> String {
        let mut new = CreateService::new(&self.environment, ServiceKind::App, name);
        new.source = Some(SourceSpec {
            repo: Some("https://git.example/shop.git".into()),
            ..SourceSpec::of(SourceKind::Git)
        });
        self.act(new).await.id
    }

    async fn refused(&self, app: &str, before: &[&str]) -> String {
        let error = run(&self.cx, &self.team.owner, set(app, before)).await.unwrap_err();
        error.public_message()
    }

    async fn before(&self, app: &str) -> Vec<String> {
        apps_before(self.cx.db.read(), app).await.unwrap()
    }

    /// Ends a deploy as `engine` does.
    async fn ends(&self, deploy: &str, state: DeployState) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = deploys::ActiveModel {
            id: Set(deploy.to_owned()),
            state: Set(state),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn reason(&self, deploy: &str) -> Option<String> {
        let row = deploys::Entity::find_by_id(deploy).one(self.cx.db.read()).await.unwrap();
        row.unwrap().reason
    }

    /// Looks as `engine` does when it takes the newest job of a deploy.
    async fn look(&self, deploy: &str) -> Look {
        let jobs = jobs::Entity::find()
            .filter(jobs::Column::Kind.eq(JobKind::Deploy))
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .all(self.cx.db.read())
            .await
            .unwrap();
        let mut mine = jobs.into_iter().filter(|job| job.payload.0["deploy_id"] == *deploy);
        let (Some(job), None) = (mine.next(), mine.next()) else { panic!("not one job") };
        let tx = self.cx.db.begin_write().await.unwrap();
        let mut taken = job.clone().into_active_model();
        taken.state = Set(JobState::Done);
        taken.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        look(&self.cx, &job.payload.0).await.unwrap()
    }
}

fn set(app: &str, before: &[&str]) -> SetAppsBefore {
    let services = before.iter().map(|&id| id.to_owned()).collect();
    SetAppsBefore { service_id: app.into(), services }
}

#[tokio::test]
async fn apps_of_one_environment_can_wait_but_not_in_a_circle() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let (web, api, jobs) =
            (shop.app("Web").await, shop.app("API").await, shop.app("Jobs").await);
        assert!(run(&shop.cx, &shop.team.member, set(&web, &[&api])).await.is_err());
        let (saved, event) = done(run(&shop.cx, &shop.team.owner, set(&web, &[&api, &api])).await);
        assert_eq!(
            (saved.services, shop.before(&web).await),
            (vec![api.clone()], vec![api.clone()])
        );
        shop.act(set(&api, &[&jobs])).await;

        assert!(shop.refused(&web, &[&web]).await.contains("itself"));
        assert!(shop.refused(&jobs, &[&web]).await.contains("\"Web\" waits for this one already"));
        shop.environment = shop.place("Other").await;
        let elsewhere = shop.app("Elsewhere").await;
        for id in [&*elsewhere, "svc_none"] {
            assert!(shop.refused(&web, &[id]).await.contains("same environment"));
        }

        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(shop.before(&web).await, Vec::<String>::new());
        shop.act(set(&jobs, &[&web])).await;
    })
    .await;
}

#[tokio::test]
async fn a_deploy_waits_for_those_that_are_deployed_at_the_same_time() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, api) = (shop.app("Web").await, shop.app("API").await);
        shop.act(set(&web, &[&api])).await;
        let both = async || {
            let all = shop.act(DeployAll::new(&shop.environment, &shop.team.owner.id)).await;
            let of = |id: &str| all.started.iter().find(|one| one.service_id == id).unwrap();
            (of(&web).deploy_id.clone(), of(&api).deploy_id.clone())
        };

        let (one, before) = both().await;
        assert_eq!(shop.look(&before).await, Look::Go);
        assert_eq!(shop.look(&one).await, Look::Wait);
        assert_eq!(shop.reason(&one).await.as_deref(), Some("It waits until \"API\" is live."));
        shop.ends(&before, DeployState::Checking).await;
        assert_eq!(shop.look(&one).await, Look::Wait);
        shop.ends(&before, DeployState::Ready).await;
        assert_eq!(shop.look(&one).await, Look::Go);
        assert_eq!(shop.reason(&one).await, None);
        shop.ends(&one, DeployState::Ready).await;

        let (two, before) = both().await;
        assert_eq!(shop.look(&two).await, Look::Wait);
        shop.ends(&before, DeployState::Failed).await;
        let refused = Look::Refuse(
            "\"API\" did not go live, and this app waits for it. So this version was not deployed."
                .into(),
        );
        assert_eq!(shop.look(&two).await, refused);
        shop.ends(&two, DeployState::Failed).await;

        // Alone it does not wait, also after the other one failed.
        let alone = shop.act(CreateDeploy::new(&web, None)).await.id;
        assert_eq!(shop.look(&alone).await, Look::Go);
        shop.ends(&alone, DeployState::Ready).await;

        // Nobody waits for ever, and who stops it ends the wait.
        let (three, _) = both().await;
        assert_eq!(shop.look(&three).await, Look::Wait);
        shop.team.clock.advance(Duration::from_secs(2 * 60 * 60));
        let Look::Refuse(reason) = shop.look(&three).await else { panic!("it waits for ever") };
        assert!(reason.contains("within 2 hours"), "{reason}");
        shop.act(CancelDeploy { id: three.clone() }).await;
        let payload = json!({ "handler": "deploy", "deploy_id": three });
        assert_eq!(look(&shop.cx, &payload).await.unwrap(), Look::Go);
    })
    .await;
}

#[tokio::test]
async fn a_push_waits_for_the_same_push_to_another_app() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, api) = (shop.app("Web").await, shop.app("API").await);
        shop.act(set(&web, &[&api])).await;
        let push = PushJob {
            service_id: api.clone(),
            branch: Some("main".into()),
            commit: Some("a".repeat(40)),
            ..Default::default()
        };
        let tx = shop.cx.db.begin_write().await.unwrap();
        enqueue(&tx, crate::LOCAL_SERVER, &push, shop.cx.clock.now_ms()).await.unwrap();
        tx.commit().await.unwrap();

        // A person who deploys one app means this one.
        let by_hand = shop.act(CreateDeploy::new(&web, None)).await.id;
        assert_eq!(shop.look(&by_hand).await, Look::Go);
        shop.ends(&by_hand, DeployState::Ready).await;
        let mut pushed = CreateDeploy::new(&web, None);
        pushed.trigger = DeployTrigger::Push;
        let pushed = shop.act(pushed).await.id;
        assert_eq!(shop.look(&pushed).await, Look::Wait);

        // The push changed nothing in the other app.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let done = jobs::ActiveModel { state: Set(JobState::Done), ..Default::default() };
        jobs::Entity::update_many()
            .set(done)
            .filter(jobs::Column::GroupKey.starts_with(git::HANDLER))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(shop.look(&pushed).await, Look::Go);
    })
    .await;
}

#[tokio::test]
async fn one_that_failed_before_the_first_look_counts() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        // The one that others wait for was made first, as usual.
        let (api, web) = (shop.app("API").await, shop.app("Web").await);
        shop.act(set(&web, &[&api])).await;
        let all = shop.act(DeployAll::new(&shop.environment, &shop.team.owner.id)).await;
        let of = |id: &str| all.started.iter().find(|one| one.service_id == id).unwrap();
        let (one, before) = (of(&web).deploy_id.clone(), of(&api).deploy_id.clone());
        // The server builds one at a time, so the other one is over before this one is looked at.
        assert_eq!(shop.look(&before).await, Look::Go);
        shop.ends(&before, DeployState::Failed).await;
        assert!(matches!(shop.look(&one).await, Look::Refuse(_)));
    })
    .await;
}
