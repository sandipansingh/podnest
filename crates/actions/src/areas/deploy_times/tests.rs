use podnest_core::Clock;
use podnest_db::{
    Db,
    entities::{environments, members, roles, servers},
    kinds::{DeployTrigger, ScopeType, ServerKind, SourceKind},
    sea_orm::QueryOrder,
    testing::both,
};

use super::*;
use crate::{
    LOCAL_SERVER, Outcome,
    areas::{
        copies::ChangeEnvironment,
        deploys::{
            CancelDeploy, CreateDeploy, Rollback, UploadDeploy, is_without_cache, open_env,
            switch_group,
        },
        env_vars::{ChangeEnvVar, CreateEnvVar},
        environments::CreateEnvironment,
        moves::MoveService,
        pending_changes,
        projects::CreateProject,
        servers::ONLINE,
        services::{ChangeService, CreateService, SourceSpec},
    },
    run,
    testing::Team,
    undo,
};
const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;

struct Shop {
    cx: Cx,
    team: Team,
    app: String,
}

impl Shop {
    async fn new(db: Db) -> Self {
        Self::with(db, SourceKind::Git).await
    }

    async fn with(db: Db, kind: SourceKind) -> Self {
        let (cx, team) = Team::new(db).await;
        let mut shop = Self { cx, team, app: String::new() };
        let project = shop.act(CreateProject::new(&shop.team.id, "Shop")).await;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project.id))
            .one(shop.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let mut new = CreateService::new(&environment.id, ServiceKind::App, "Web");
        let repo = (kind == SourceKind::Git).then(|| "https://git.example/shop.git".to_owned());
        new.source = Some(SourceSpec { repo, ..SourceSpec::of(kind) });
        shop.app = shop.act(new).await.id;
        shop
    }

    async fn act<A: Action>(&self, action: A) -> A::Output {
        self.act_as(&self.team.owner, action).await.unwrap()
    }

    async fn act_as<A: Action>(&self, actor: &Actor, action: A) -> Result<A::Output> {
        match run(&self.cx, actor, action).await? {
            Outcome::Done { value, .. } => Ok(value),
            _ => panic!("it waits for approval"),
        }
    }

    /// Quiet from an hour ago until in two hours, by the clock of UTC.
    fn now_quiet(&self) -> DeployTimes {
        let now = chrono::DateTime::from_timestamp_millis(self.team.clock.now_ms()).unwrap();
        let time = |hours: i64| (now + chrono::Duration::hours(hours)).format("%H:00").to_string();
        let quiet = QuietTime { days: vec![1, 2, 3, 4, 5, 6, 7], from: time(-1), until: time(2) };
        DeployTimes { time_zone: "UTC".to_owned(), quiet: vec![quiet] }
    }

    async fn set(&self, times: Option<DeployTimes>) {
        self.act(SetDeployTimes { service_id: self.app.clone(), times }).await;
    }

    async fn deploy_as(&self, actor: &Actor) -> String {
        let mut action = CreateDeploy::new(&self.app, None);
        action.actor_id = Some(actor.id.clone());
        self.act_as(actor, action).await.unwrap().id
    }

    async fn row(&self, id: &str) -> deploys::Model {
        deploys::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn deploys(&self) -> Vec<deploys::Model> {
        let rows = deploys::Entity::find().order_by_asc(deploys::Column::Number);
        rows.all(self.cx.db.read()).await.unwrap()
    }

    async fn held(&self) -> Option<Held> {
        held(self.cx.db.read(), &self.app).await.unwrap()
    }

    async fn planned(&self) -> Option<Planned> {
        planned(self.cx.db.read(), &self.app).await.unwrap()
    }

    /// The jobs that `engine` could take now, as handler names.
    async fn due(&self) -> Vec<String> {
        let rows = jobs::Entity::find()
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .filter(jobs::Column::RunAt.lte(self.cx.clock.now_ms()))
            .all(self.cx.db.read())
            .await
            .unwrap();
        let name = |job: jobs::Model| job.payload.0["handler"].as_str().unwrap().to_owned();
        rows.into_iter().map(name).filter(|name| name.contains("deploy")).collect()
    }

    fn pass(&self, ms: i64) {
        self.team.clock.advance(std::time::Duration::from_millis(ms as u64));
    }

    async fn leave(&self, actor: &Actor) {
        let tx = self.cx.db.begin_write().await.unwrap();
        members::Entity::delete_many()
            .filter(members::Column::UserId.eq(&actor.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    fn plan(&self, at: i64, commit: Option<&str>) -> PlanDeploy {
        PlanDeploy::new(&self.app, at, commit.map(str::to_owned), &self.team.member)
    }
}

#[tokio::test]
async fn without_quiet_times_a_deploy_starts_at_once() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.deploy_as(&shop.team.owner).await;
        assert_eq!((shop.held().await, shop.due().await), (None, vec!["deploy".to_owned()]));

        // Nor with one that is over.
        let mut later = shop.now_quiet();
        shop.pass(3 * HOUR);
        shop.set(Some(later.clone())).await;
        let id = shop.deploy_as(&shop.team.owner).await;
        assert_eq!((shop.held().await, shop.row(&id).await.reason), (None, None));

        later.time_zone = "Mars".to_owned();
        let wrong = SetDeployTimes { service_id: shop.app.clone(), times: Some(later) };
        let error = shop.act_as(&shop.team.owner, wrong).await.err().unwrap();
        assert!(matches!(error, Error::Invalid { field, .. } if field == "time_zone"));
    })
    .await;
}

#[tokio::test]
async fn in_a_quiet_time_the_newest_deploy_waits_with_the_env_vars_of_its_start() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let color = CreateEnvVar::new(ScopeType::Service, &shop.app, "COLOR", "old".into());
        let color = shop.act(color).await.id;
        shop.set(Some(shop.now_quiet())).await;

        let first = shop.deploy_as(&shop.team.owner).await;
        let held = shop.held().await.unwrap();
        assert_eq!(held.deploy_id, first);
        let wait = held.starts_at - shop.team.clock.now_ms();
        assert!(wait > HOUR && wait <= 2 * HOUR, "{wait}");
        assert_eq!(shop.due().await, Vec::<String>::new());
        let reason = shop.row(&first).await.reason.unwrap();
        assert!(reason.contains("It starts on") && reason.contains("(UTC)"), "{reason}");

        // A push during the wait replaces it.
        let mut push = CreateDeploy::new(&shop.app, None);
        push.trigger = DeployTrigger::Push;
        let second = shop.act_as(&Actor::system("git"), push).await.unwrap().id;
        assert_eq!(shop.row(&first).await.state, DeployState::Canceled);
        assert_eq!(shop.held().await.unwrap().deploy_id, second);

        let mut change = ChangeEnvVar::new(&color);
        change.value = Some("new".into());
        shop.act(change).await;
        let mut change = ChangeService::new(&shop.app);
        change.settings.insert("memory_mb".to_owned(), json!(256));
        shop.act(change).await;

        shop.pass(wait);
        assert_eq!(shop.due().await, [START]);
        assert!(start(&shop.cx, &second, false).await.unwrap());
        let row = shop.row(&second).await;
        assert_eq!((row.state, row.reason.clone()), (DeployState::Queued, None));
        assert_eq!(open_env(&shop.cx, &row).unwrap()["COLOR"].value.expose(), "new");
        assert_eq!(row.settings.0["memory_mb"], 256);
        // Again after a crash.
        assert!(start(&shop.cx, &second, false).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_change_of_the_times_moves_the_deploy_that_waits_and_can_be_undone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let times = shop.now_quiet();
        shop.set(Some(times.clone())).await;
        let id = shop.deploy_as(&shop.team.owner).await;
        let before = shop.held().await.unwrap();

        let mut longer = times.clone();
        longer.quiet.push(QuietTime {
            days: vec![1, 2, 3, 4, 5, 6, 7],
            from: times.quiet[0].until.clone(),
            until: {
                let hour: i64 = times.quiet[0].until[..2].parse().unwrap();
                format!("{:02}:00", (hour + 3) % 24)
            },
        });
        shop.set(Some(longer)).await;
        assert_eq!(shop.held().await.unwrap().starts_at, before.starts_at + 3 * HOUR);

        let none = SetDeployTimes { service_id: shop.app.clone(), times: None };
        let done = run(&shop.cx, &shop.team.owner, none).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = done else { panic!() };
        assert_eq!(shop.due().await, [START]);
        assert_eq!(shop.row(&id).await.reason, None);
        undo(&shop.cx, &shop.team.owner, &audit_event_id).await.unwrap();
        assert_eq!(shop.held().await.unwrap().starts_at, before.starts_at + 3 * HOUR);

        // The times changed between the moment the job was taken and its check.
        assert!(!start(&shop.cx, &id, false).await.unwrap());
        assert_eq!(shop.row(&id).await.state, DeployState::Queued);
    })
    .await;
}

#[tokio::test]
async fn it_does_not_start_for_somebody_who_lost_the_right() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.set(Some(shop.now_quiet())).await;
        let id = shop.deploy_as(&shop.team.member).await;
        shop.leave(&shop.team.member).await;
        shop.pass(3 * HOUR);
        assert!(!start(&shop.cx, &id, false).await.unwrap());
        let row = shop.row(&id).await;
        assert_eq!(row.state, DeployState::Canceled);
        assert!(row.reason.unwrap().contains("may not deploy this app any more"));

        // A key counts as itself.
        shop.pass(21 * HOUR);
        let id = shop.deploy_as(&shop.team.key).await;
        assert!(shop.held().await.is_some());
        assert!(start(&shop.cx, &id, true).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn starting_now_needs_the_right_to_change_the_times() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.set(Some(shop.now_quiet())).await;
        let id = shop.deploy_as(&shop.team.owner).await;
        let now = |deploy_id: &str| StartNow {
            service_id: shop.app.clone(),
            deploy_id: deploy_id.to_owned(),
        };
        let error = shop.act_as(&shop.team.owner, now("dep_other")).await.err().unwrap();
        assert!(matches!(error, Error::Conflict { .. }));

        let role = roles::ActiveModel {
            id: Set("role_deployer".to_owned()),
            team_id: Set(Some(shop.team.id.clone())),
            name: Set("Deployer".to_owned()),
            permissions: Set(Json(json!(["services.read", "deploys.*"]))),
            ..Default::default()
        };
        let tx = shop.cx.db.begin_write().await.unwrap();
        roles::Entity::insert(role).exec_without_returning(&*tx).await.unwrap();
        members::Entity::update_many()
            .col_expr(
                members::Column::RoleId,
                podnest_db::sea_orm::sea_query::Expr::value("role_deployer"),
            )
            .filter(members::Column::UserId.eq(&shop.team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let error = shop.act_as(&shop.team.member, now(&id)).await.err().unwrap();
        assert!(
            matches!(error, Error::Forbidden { permission } if permission == "services.update")
        );

        shop.act(now(&id)).await;
        assert_eq!((shop.held().await, shop.due().await), (None, vec![START.to_owned()]));
        // New times do not take it back.
        shop.set(Some(shop.now_quiet())).await;
        assert_eq!(shop.due().await, [START]);
        assert!(start(&shop.cx, &id, true).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn going_back_never_waits_and_a_waiting_deploy_can_be_stopped() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let old = shop.deploy_as(&shop.team.owner).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        deploys::ActiveModel {
            id: Set(old.clone()),
            state: Set(DeployState::Ready),
            image: Set(Some("shop:1".to_owned())),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        shop.set(Some(shop.now_quiet())).await;
        let new = shop.deploy_as(&shop.team.owner).await;

        shop.act(Rollback { deploy_id: old.clone() }).await;
        let job = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(switch_group(&shop.app)))
            .one(shop.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        assert!(job.run_at <= shop.cx.clock.now_ms());

        shop.act(CancelDeploy { id: new.clone() }).await;
        assert_eq!(shop.held().await, None);
        assert_eq!(shop.row(&new).await.state, DeployState::Canceled);
        assert!(start(&shop.cx, &new, false).await.unwrap(), "deploy() sees that it is over");
        assert_eq!(shop.row(&new).await.state, DeployState::Canceled);
    })
    .await;
}

#[tokio::test]
async fn an_upload_waits_too_and_one_after_a_lost_server_does_not() {
    both(|db| async move {
        let shop = Shop::with(db, SourceKind::Upload).await;
        shop.set(Some(shop.now_quiet())).await;
        let mut upload = UploadDeploy::new(&shop.app);
        upload.deploy.actor_id = Some(shop.team.owner.id.clone());
        let id = shop.act(upload).await.id;
        assert_eq!(shop.held().await.unwrap().deploy_id, id);
        assert!(start(&shop.cx, &id, true).await.unwrap());

        let mut again = CreateDeploy::new(&shop.app, None);
        again.at_any_time = true;
        shop.act_as(&Actor::system("restore-server"), again).await.unwrap();
        assert_eq!((shop.held().await, shop.due().await), (None, vec!["deploy".to_owned()]));
    })
    .await;
}

#[tokio::test]
async fn a_planned_deploy_starts_at_its_time_in_the_name_of_who_planned_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let now = shop.team.clock.now_ms();
        for at in [now, now - HOUR, now + 61 * 24 * HOUR] {
            let error = shop.act_as(&shop.team.member, shop.plan(at, None)).await.err().unwrap();
            assert!(matches!(error, Error::Invalid { field, .. } if field == "at"));
        }
        let error = shop.act_as(&shop.team.member, shop.plan(now + HOUR, Some("--upload"))).await;
        assert!(matches!(error, Err(Error::Invalid { field, .. }) if field == "commit_sha"));

        let member = &shop.team.member;
        shop.act_as(member, shop.plan(now + HOUR, None)).await.unwrap();
        // Another one replaces it.
        shop.act_as(member, shop.plan(now + 2 * HOUR, Some("abcdef1234"))).await.unwrap();
        let first = shop.planned().await.unwrap();
        shop.pass(HOUR);
        assert_eq!(shop.due().await, Vec::<String>::new());
        shop.pass(HOUR);
        assert_eq!(shop.due().await, [RUN_PLAN]);

        run_plan(&shop.cx, &shop.app, "pln_other").await.unwrap();
        assert_eq!(shop.deploys().await.len(), 0);
        run_plan(&shop.cx, &shop.app, &first.id).await.unwrap();
        // Again after a crash.
        run_plan(&shop.cx, &shop.app, &first.id).await.unwrap();
        let rows = shop.deploys().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].trigger, DeployTrigger::Schedule);
        assert_eq!(rows[0].actor_id.as_ref(), Some(&member.id));
        assert_eq!(rows[0].commit_sha.as_deref(), Some("abcdef1234"));
        assert!(shop.planned().await.is_none());
        assert_eq!(shop.due().await, ["deploy"]);
    })
    .await;
}

#[tokio::test]
async fn a_plan_that_cannot_start_says_why() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let now = shop.team.clock.now_ms();
        shop.act_as(&shop.team.member, shop.plan(now + HOUR, None)).await.unwrap();
        let plan = shop.planned().await.unwrap();
        shop.pass(HOUR);
        shop.leave(&shop.team.member).await;
        run_plan(&shop.cx, &shop.app, &plan.id).await.unwrap();
        let error = shop.planned().await.unwrap().error.unwrap();
        assert!(error.contains("may not deploy this app any more"), "{error}");
        assert_eq!((shop.deploys().await.len(), shop.due().await.len()), (0, 0));

        // Podnest was off for too long.
        let at = shop.team.clock.now_ms() + HOUR;
        shop.act(PlanDeploy::new(&shop.app, at, None, &shop.team.owner)).await;
        let plan = shop.planned().await.unwrap();
        assert_eq!(plan.error, None);
        shop.pass(3 * HOUR);
        run_plan(&shop.cx, &shop.app, &plan.id).await.unwrap();
        assert!(shop.planned().await.unwrap().error.unwrap().contains("was off"));
        assert_eq!(shop.deploys().await.len(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_plan_respects_quiet_times_and_can_be_undone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let now = shop.team.clock.now_ms();
        shop.set(Some(shop.now_quiet())).await;
        let error = shop.act_as(&shop.team.member, shop.plan(now + HOUR, None)).await;
        assert!(matches!(error, Err(Error::Invalid { field, .. }) if field == "at"));

        let done = run(&shop.cx, &shop.team.member, shop.plan(now + 5 * HOUR, None)).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = done else { panic!() };
        undo(&shop.cx, &shop.team.member, &audit_event_id).await.unwrap();
        assert!(shop.planned().await.is_none());

        shop.act_as(&shop.team.member, shop.plan(now + 5 * HOUR, None)).await.unwrap();
        let none = UnplanDeploy { service_id: shop.app.clone() };
        let done = run(&shop.cx, &shop.team.owner, none).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = done else { panic!() };
        shop.pass(5 * HOUR - MINUTE);
        assert_eq!(shop.due().await, Vec::<String>::new());
        undo(&shop.cx, &shop.team.owner, &audit_event_id).await.unwrap();
        let plan = shop.planned().await.unwrap();
        assert_eq!(plan.at, now + 5 * HOUR);
        assert_eq!(plan.deploy.actor_id.as_ref(), Some(&shop.team.member.id));
        shop.pass(MINUTE);
        assert_eq!(shop.due().await, [RUN_PLAN]);
    })
    .await;
}

#[tokio::test]
async fn a_deploy_without_the_build_cache_stays_one() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.set(Some(shop.now_quiet())).await;
        let mut fresh = CreateDeploy::new(&shop.app, None);
        fresh.no_cache = true;
        let id = shop.act(fresh).await.id;
        let without =
            async || is_without_cache(shop.cx.db.read(), &shop.row(&id).await).await.unwrap();
        assert!(without().await);
        shop.act(StartNow { service_id: shop.app.clone(), deploy_id: id.clone() }).await;
        assert!(shop.held().await.is_none() && without().await);
        let usual = shop.deploy_as(&shop.team.owner).await;
        let usual = shop.row(&usual).await;
        assert!(!is_without_cache(shop.cx.db.read(), &usual).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_deploy_that_waits_does_not_keep_the_app_from_moving() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let deploying = async || is_deploying(shop.cx.db.read(), &shop.app).await.unwrap();
        assert!(!deploying().await);
        shop.set(Some(shop.now_quiet())).await;
        let id = shop.deploy_as(&shop.team.owner).await;
        assert!(!deploying().await);

        let tx = shop.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("two".into()),
            name: Set("Two".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("192.0.2.7".into())),
            status: Set(ONLINE.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        MoveService::new(&shop.app, "two").preview(&tx).await.unwrap();
        // What `engine` does at the end of a move.
        take_along(&tx, &shop.app, "two").await.unwrap();
        tx.commit().await.unwrap();
        let job = held_job(shop.cx.db.read(), &shop.app).await.unwrap().unwrap();
        assert_eq!(job.server_id, "two");

        // From here on it is one like all others.
        shop.act(StartNow { service_id: shop.app.clone(), deploy_id: id }).await;
        assert!(deploying().await);
        let tx = shop.cx.db.begin_write().await.unwrap();
        let error = MoveService::new(&shop.app, "two").preview(&tx).await.err().unwrap();
        assert!(error.public_message().contains("running deploy"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_deploy_that_a_restart_interrupted_does_not_wait_for_its_time() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.set(Some(shop.now_quiet())).await;
        shop.deploy_as(&shop.team.owner).await;
        shop.pass(3 * HOUR);
        let clock = &*shop.cx.clock;
        let taken = queue::claim(&shop.cx.db, clock, "engine", LOCAL_SERVER, JobKind::Deploy, 1);
        assert!(taken.await.unwrap().is_some());
        shop.pass(HOUR);
        queue::recover(&shop.cx.db, clock, LOCAL_SERVER).await.unwrap();
        assert_eq!(shop.due().await, [START]);
        assert_eq!(shop.held().await, None);
        assert!(is_deploying(shop.cx.db.read(), &shop.app).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn what_cannot_go_on_meanwhile_says_that_a_deploy_waits() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let found = Found::find_active(shop.cx.db.read(), &shop.app).await.unwrap();
        let project = found.place.environment.project_id.clone();
        let staging = shop.act(CreateEnvironment::new(project, "staging")).await.id;
        shop.set(Some(shop.now_quiet())).await;
        let id = shop.deploy_as(&shop.team.owner).await;
        let change =
            || ChangeEnvironment { service_id: shop.app.clone(), environment_id: staging.clone() };
        let error = shop.act_as(&shop.team.owner, change()).await.err().unwrap();
        let error = error.public_message();
        assert!(error.contains("waits for its time") && error.contains("Stop it"), "{error}");
        shop.act(StartNow { service_id: shop.app.clone(), deploy_id: id }).await;
        let error = shop.act_as(&shop.team.owner, change()).await.err().unwrap();
        assert!(error.public_message().contains("until its deploy is over"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_deploy_that_waits_has_all_changes_and_keeps_what_it_began_with() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let live = shop.deploy_as(&shop.team.owner).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let row = deploys::ActiveModel {
            id: Set(live.clone()),
            state: Set(DeployState::Ready),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        let mut service =
            Found::find_active(&*tx, &shop.app).await.unwrap().service.into_active_model();
        service.live_deploy_id = Set(Some(live));
        service.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.set(Some(shop.now_quiet())).await;
        let id = shop.deploy_as(&shop.team.owner).await;

        let mut change = ChangeService::new(&shop.app);
        change.settings.insert("memory_mb".to_owned(), json!(256));
        shop.act(change).await;
        let pending = async || {
            let found = Found::find_active(shop.cx.db.read(), &shop.app).await.unwrap();
            pending_changes::find(&shop.cx, shop.cx.db.read(), &found).await.unwrap()
        };
        let waits = pending().await;
        assert!(!waits.changes.is_empty() && waits.on_its_way, "{waits:?}");
        shop.pass(3 * HOUR);
        assert!(start(&shop.cx, &id, true).await.unwrap());
        let started = pending().await;
        assert!(!started.changes.is_empty() && started.on_its_way, "{started:?}");
    })
    .await;
}

#[tokio::test]
async fn a_plan_at_an_impossible_time_is_refused() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.set(Some(shop.now_quiet())).await;
        for at in [i64::MIN, -1, i64::MAX] {
            let error = shop.act_as(&shop.team.owner, shop.plan(at, None)).await.err().unwrap();
            assert!(matches!(error, Error::Invalid { field, .. } if field == "at"), "{at}");
        }
    })
    .await;
}
