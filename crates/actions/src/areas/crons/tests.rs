//! Making, changing, running and deleting scheduled jobs.

use podnest_core::{Error, Result};
use podnest_db::{
    Db,
    entities::{cron_runs, crons, deploys, environments, jobs, limits, members, roles, services},
    kinds::{
        CronReason, CronState, DeployState, DeployTrigger, JobKind, JobState, ScopeType,
        ServiceKind,
    },
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use serde_json::json;

use super::{
    ChangeCron, ChangeServerCron, CreateCron, CreateServerCron, CronSpec, DeleteCron,
    DeleteServerCron, MOST_CONTAINERS, RUN, RunCron, RunServerCron, STOPPED, StopCron,
    StopServerCron, hold_own_container,
};
use crate::{
    Action, Actor, ActorKind, Cx, LOCAL_SERVER, Outcome, Risk,
    areas::{
        projects::CreateProject,
        services::{CreateService, DeleteService, Found},
        teams::limits::{Amounts, CreateLimit},
    },
    preview, run,
    testing::Team,
    undo,
};

const MINUTE: i64 = 60_000;

fn done<T>(result: Result<Outcome<T>>) -> (T, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn field<T>(result: Result<Outcome<T>>) -> String {
    match result {
        Err(Error::Invalid { field, .. }) => field.to_string(),
        Err(error) => panic!("another error: {error}"),
        Ok(_) => panic!("it was allowed"),
    }
}

async fn shop(db: Db) -> (Cx, Team, String) {
    let (cx, team) = Team::new(db).await;
    let (project, _) = done(run(&cx, &team.owner, CreateProject::new(&team.id, "My Shop")).await);
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let new = CreateService::new(&environment.id, ServiceKind::App, "shop");
    let (service, _) = done(run(&cx, &team.owner, new).await);
    (cx, team, service.id)
}

fn hourly() -> CronSpec {
    CronSpec::new("Send mails", "0 * * * *", "npm run mails")
}

async fn find(cx: &Cx, id: &str) -> Option<crons::Model> {
    crons::Entity::find_by_id(id).one(cx.db.read()).await.unwrap()
}

async fn runs(cx: &Cx) -> Vec<cron_runs::Model> {
    cron_runs::Entity::find().all(cx.db.read()).await.unwrap()
}

#[tokio::test]
async fn a_run_in_its_own_container_counts_in_the_limits() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let limit = CreateLimit::new(ScopeType::Team, &team.id, Amounts::memory(1024));
        done(run(&cx, &team.owner, limit).await);
        let found = Found::find_active(cx.db.read(), &service).await.unwrap();
        let (cron, _) = done(run(&cx, &team.owner, CreateCron::new(&service, hourly())).await);
        // The app itself may use 512 MB.
        let add = async |memory_mb: Option<i64>, state| {
            let tx = cx.db.begin_write().await.unwrap();
            let run = cron_runs::ActiveModel {
                id: Set(podnest_core::new_id("run")),
                cron_id: Set(cron.id.clone()),
                reason: Set(CronReason::Schedule),
                state: Set(state),
                due_at: Set(1),
                memory_mb: Set(memory_mb),
                ..Default::default()
            };
            cron_runs::Entity::insert(run).exec_without_returning(&*tx).await.unwrap();
            let held = hold_own_container(&tx, &found).await;
            if held.is_ok() {
                tx.commit().await.unwrap();
            }
            held.map_err(|error| error.public_message())
        };
        // One that is over, and one in the container of the app, take nothing more.
        add(Some(512), CronState::Done).await.unwrap();
        add(None, CronState::Running).await.unwrap();
        add(Some(512), CronState::Running).await.unwrap();
        let why = add(Some(1), CronState::Running).await.unwrap_err();
        assert!(why.contains("1024 MB of memory"), "{why}");

        // And without any limit, one team cannot take all places of a server.
        let tx = cx.db.begin_write().await.unwrap();
        limits::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        for _ in 1..MOST_CONTAINERS {
            add(Some(1), CronState::Running).await.unwrap();
        }
        let why = add(Some(1), CronState::Running).await.unwrap_err();
        assert!(why.contains("10 jobs and commands of this team"), "{why}");
    })
    .await;
}

#[tokio::test]
async fn a_new_job_knows_when_it_is_due() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let (made, event) = done(run(&cx, &team.admin, CreateCron::new(&service, hourly())).await);
        let cron = find(&cx, &made.id).await.unwrap();
        let hour = 60 * MINUTE;
        assert_eq!(cron.next_at, Some((cx.clock.now_ms() / hour + 1) * hour));
        assert_eq!((cron.run_if_missed, cron.overlap, cron.enabled), (false, false, true));
        assert_eq!((cron.limit_minutes, cron.time_zone.as_str()), (60, "UTC"));

        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(find(&cx, &made.id).await, None);
    })
    .await;
}

#[tokio::test]
async fn wrong_input_is_refused() {
    both(|db| async move {
        let (cx, team, service) = shop(db.clone()).await;
        let base = hourly();
        for (spec, wrong) in [
            (CronSpec { name: " ".into(), ..base.clone() }, "name"),
            (CronSpec { schedule: "every day".into(), ..base.clone() }, "schedule"),
            (CronSpec { time_zone: "Mars".into(), ..base.clone() }, "time_zone"),
            (CronSpec { command: " \n".into(), ..base.clone() }, "command"),
            (CronSpec { command: "a\0b".into(), ..base.clone() }, "command"),
            (CronSpec { command: "x".repeat(20_000), ..base.clone() }, "command"),
            (CronSpec { limit_minutes: 0, ..base.clone() }, "limit_minutes"),
            (CronSpec { limit_minutes: 1441, ..base.clone() }, "limit_minutes"),
            (CronSpec { part: Some("web".into()), ..base.clone() }, "part"),
            (CronSpec { user: Some("-u root".into()), ..base.clone() }, "user"),
            (CronSpec { no_shell: true, command: "/app 'a".into(), ..base.clone() }, "command"),
            (CronSpec { no_shell: true, command: "'' a".into(), ..base.clone() }, "command"),
        ] {
            let result = run(&cx, &team.owner, CreateCron::new(&service, spec)).await;
            assert_eq!(field(result), wrong);
        }

        // In a Compose project, somebody has to say where it runs.
        let tx = db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&service).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.kind = Set(ServiceKind::Compose);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let result = run(&cx, &team.owner, CreateCron::new(&service, base.clone())).await;
        assert_eq!(field(result), "part");
        let spec = CronSpec { part: Some("web".into()), ..base };
        done(run(&cx, &team.owner, CreateCron::new(&service, spec)).await);
    })
    .await;
}

#[tokio::test]
async fn a_change_can_be_undone_and_moves_the_next_run() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let (made, _) = done(run(&cx, &team.owner, CreateCron::new(&service, hourly())).await);
        let before = find(&cx, &made.id).await.unwrap();

        let mut change = ChangeCron::new(&made.id);
        change.name = Some("Mails".into());
        done(run(&cx, &team.owner, change).await);
        let renamed = find(&cx, &made.id).await.unwrap();
        assert_eq!((renamed.name.as_str(), renamed.next_at), ("Mails", before.next_at));

        let mut change = ChangeCron::new(&made.id);
        change.enabled = Some(false);
        change.command = Some("true".into());
        let (_, event) = done(run(&cx, &team.owner, change).await);
        let off = find(&cx, &made.id).await.unwrap();
        assert_eq!((off.enabled, off.next_at, off.command.as_str()), (false, None, "true"));

        // What was due while it was off was not missed.
        team.clock.advance(std::time::Duration::from_secs(5 * 3600));
        undo(&cx, &team.owner, &event).await.unwrap();
        let on = find(&cx, &made.id).await.unwrap();
        assert_eq!((on.enabled, on.command.as_str()), (true, "npm run mails"));
        assert!(on.next_at.unwrap() > cx.clock.now_ms());
    })
    .await;
}

#[tokio::test]
async fn another_user_can_be_chosen_and_undone_but_not_while_it_runs() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let (made, _) = done(run(&cx, &team.owner, CreateCron::new(&service, hourly())).await);
        let change = async |user: &str| {
            let mut change = ChangeCron::new(&made.id);
            change.user = Some(user.to_owned());
            run(&cx, &team.owner, change).await
        };
        let user = async || find(&cx, &made.id).await.unwrap().run_as;
        let (_, event) = done(change(" www-data ").await);
        assert_eq!(user().await.as_deref(), Some("www-data"));
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(user().await, None);

        // Nobody else could find the processes of a run, so it could not be stopped.
        done(change("33").await);
        let (started, _) = done(run(&cx, &team.owner, RunCron::new(&made.id)).await);
        let refused = change("").await;
        assert!(matches!(refused, Err(Error::Conflict { .. })), "{refused:?}");
        done(change("33").await);
        done(run(&cx, &team.owner, StopCron::new(started.id)).await);
        done(change("").await);
        assert_eq!(user().await, None);

        let on_server = CronSpec { user: Some("33".into()), ..hourly() };
        let on_server = CreateServerCron::new(LOCAL_SERVER, on_server);
        assert_eq!(field(run(&cx, &team.owner, on_server).await), "user");
        let on_server = CronSpec { no_shell: true, ..hourly() };
        let on_server = CreateServerCron::new(LOCAL_SERVER, on_server);
        assert_eq!(field(run(&cx, &team.owner, on_server).await), "no_shell");

        let on_server = CronSpec { own_copy: true, ..hourly() };
        let on_server = CreateServerCron::new(LOCAL_SERVER, on_server);
        assert_eq!(field(run(&cx, &team.owner, on_server).await), "own_copy");

        let mut apart = ChangeCron::new(&made.id);
        (apart.no_shell, apart.own_copy) = (Some(true), Some(true));
        let (_, event) = done(run(&cx, &team.owner, apart).await);
        let now = async || find(&cx, &made.id).await.map(|row| (row.no_shell, row.own_copy));
        assert_eq!(now().await, Some((true, true)));
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(now().await, Some((false, false)));
    })
    .await;
}

#[tokio::test]
async fn a_person_can_start_it_but_not_twice_at_once() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let (made, _) = done(run(&cx, &team.owner, CreateCron::new(&service, hourly())).await);
        let (started, _) = done(run(&cx, &team.admin, RunCron::new(&made.id)).await);
        let all = runs(&cx).await;
        let [first] = &*all else { panic!("{all:?}") };
        assert_eq!(first.id, started.id);
        assert_eq!((first.reason, first.state), (CronReason::Manual, CronState::Waiting));
        let job = jobs::Entity::find_by_id(first.job_id.clone().unwrap()).one(cx.db.read()).await;
        let job = job.unwrap().unwrap();
        assert_eq!((job.kind, job.server_id.as_str()), (JobKind::Cron, LOCAL_SERVER));
        assert_eq!(job.payload.0, json!({ "handler": RUN, "run_id": first.id }));

        let again = run(&cx, &team.admin, RunCron::new(&made.id)).await;
        assert!(matches!(again, Err(Error::Conflict { .. })), "{again:?}");

        let mut change = ChangeCron::new(&made.id);
        change.overlap = Some(true);
        done(run(&cx, &team.owner, change).await);
        done(run(&cx, &team.admin, RunCron::new(&made.id)).await);
        done(run(&cx, &team.admin, RunCron::new(&made.id)).await);
        done(run(&cx, &team.admin, RunCron::new(&made.id)).await);
        // One job must not take the places of all others.
        let fifth = run(&cx, &team.admin, RunCron::new(&made.id)).await;
        assert!(matches!(fifth, Err(Error::Conflict { .. })), "{fifth:?}");
        assert_eq!(runs(&cx).await.len(), 4);
    })
    .await;
}

#[tokio::test]
async fn deleting_it_stops_its_runs_and_can_be_undone() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let (made, _) = done(run(&cx, &team.owner, CreateCron::new(&service, hourly())).await);
        done(run(&cx, &team.owner, RunCron::new(&made.id)).await);
        let before = find(&cx, &made.id).await;
        let (_, event) = done(run(&cx, &team.owner, DeleteCron::new(&made.id)).await);
        assert_eq!(find(&cx, &made.id).await, None);
        assert!(runs(&cx).await.is_empty());
        let all = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        assert!(all.iter().all(|job| job.state == JobState::Canceled), "{all:?}");

        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(find(&cx, &made.id).await, before);
    })
    .await;
}

#[tokio::test]
async fn a_run_can_be_stopped() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let (made, _) = done(run(&cx, &team.owner, CreateCron::new(&service, hourly())).await);
        let start = async || done(run(&cx, &team.owner, RunCron::new(&made.id)).await).0.id;
        let read = async |id: &str| {
            cron_runs::Entity::find_by_id(id).one(cx.db.read()).await.unwrap().unwrap()
        };
        let stop = async |who, id: &str| run(&cx, who, StopCron::new(id)).await.map(drop);

        // It has not begun, so it never does.
        let waits = start().await;
        assert_eq!(stop(&team.member, &waits).await.unwrap_err().code(), "forbidden");
        stop(&team.admin, &waits).await.unwrap();
        let row = read(&waits).await;
        assert_eq!((row.state, row.message.as_deref()), (CronState::Stopped, Some(STOPPED)));
        assert!(row.finished_at.is_some());
        let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        assert!(jobs.iter().all(|job| job.state == JobState::Canceled), "{jobs:?}");
        assert!(stop(&team.admin, &waits).await.unwrap_err().to_string().contains("over already"));

        // The history says which one, because several can go on at once.
        let runs = start().await;
        let change = preview(&cx, &team.admin, StopCron::new(&runs)).await.unwrap();
        assert_eq!([&change.before["run"], &change.after["run"]], [&*runs, &*runs]);

        // `engine` ends the command of one that runs. Until then no other may start beside it.
        let tx = cx.db.begin_write().await.unwrap();
        let mut row = read(&runs).await.into_active_model();
        row.state = Set(CronState::Running);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        stop(&team.admin, &runs).await.unwrap();
        let row = read(&runs).await;
        assert_eq!((row.state, row.finished_at), (CronState::Stopping, None));
        assert_eq!(stop(&team.admin, &runs).await.unwrap_err().code(), "conflict");
        let again = run(&cx, &team.owner, RunCron::new(&made.id)).await;
        assert!(matches!(again, Err(Error::Conflict { .. })), "{again:?}");

        // The weaker permission does not reach a run on a server, nor the other way round.
        let wrong = run(&cx, &team.owner, StopServerCron::new(&runs)).await;
        assert!(matches!(wrong, Err(Error::NotFound { .. })), "{wrong:?}");
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_the_first_team_runs_commands_on_a_server() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let new = || CreateServerCron::new(LOCAL_SERVER, hourly());
        for who in [&team.admin, &team.member] {
            let refused = run(&cx, who, new()).await;
            assert!(matches!(refused, Err(Error::Forbidden { .. })), "{refused:?}");
        }
        let refused = run(&cx, &other.owner, new()).await;
        assert!(matches!(refused, Err(Error::NotFound { .. })), "{refused:?}");

        let shown = preview(&cx, &team.owner, new()).await.unwrap();
        assert!(shown.warnings[1].contains("full rights"), "{shown:?}");
        let id = &done(run(&cx, &team.owner, new()).await).0.id;
        let shown = preview(&cx, &team.owner, RunServerCron::new(id)).await.unwrap();
        assert!(shown.warnings[0].contains("as root"), "{shown:?}");
        // An Admin may do this in services. Those actions must not reach a job on a server.
        for refused in [
            run(&cx, &team.admin, RunCron::new(id)).await,
            run(&cx, &team.admin, ChangeCron::new(id)).await,
            run(&cx, &team.admin, DeleteCron::new(id)).await,
        ] {
            assert!(matches!(refused, Err(Error::NotFound { .. })), "{refused:?}");
        }
        for refused in [
            run(&cx, &team.admin, RunServerCron::new(id)).await,
            run(&cx, &team.admin, ChangeServerCron::new(id)).await,
            run(&cx, &team.admin, DeleteServerCron::new(id)).await,
        ] {
            assert!(matches!(refused, Err(Error::Forbidden { .. })), "{refused:?}");
        }
        // A role that an Owner made for looking after the other servers may only stop it here.
        let tx = cx.db.begin_write().await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set("role_servers".into()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Servers".into()),
            permissions: Set(Json(json!(["servers.*"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, Expr::value("role_servers"))
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let more = ChangeServerCron { command: Some("reboot".into()), ..ChangeServerCron::new(id) };
        for refused in [
            run(&cx, &team.member, new()).await,
            run(&cx, &team.member, more).await,
            run(&cx, &team.member, RunServerCron::new(id)).await,
        ] {
            assert!(matches!(refused, Err(Error::Forbidden { .. })), "{refused:?}");
        }
        let stop = ChangeServerCron { enabled: Some(false), ..ChangeServerCron::new(id) };
        done(run(&cx, &team.member, stop).await);
        assert!(runs(&cx).await.is_empty());

        done(run(&cx, &team.owner, RunServerCron::new(id)).await);
        let all = runs(&cx).await;
        let [started] = &*all else { panic!("{all:?}") };
        let refused = run(&cx, &team.admin, StopCron::new(&started.id)).await;
        assert!(matches!(refused, Err(Error::NotFound { .. })), "{refused:?}");
        let refused = run(&cx, &team.admin, StopServerCron::new(&started.id)).await;
        assert!(matches!(refused, Err(Error::Forbidden { .. })), "{refused:?}");
        // Who may switch it off may also stop it.
        done(run(&cx, &team.member, StopServerCron::new(&started.id)).await);
        done(run(&cx, &team.owner, DeleteServerCron::new(id)).await);
        assert_eq!(find(&cx, id).await, None);
    })
    .await;
}

#[tokio::test]
async fn members_and_other_teams_cannot_change_a_job() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let other = Team::add(&cx, "other").await;
        let refused = run(&cx, &team.member, CreateCron::new(&service, hourly())).await;
        assert!(matches!(refused, Err(Error::Forbidden { .. })));
        let (made, _) = done(run(&cx, &team.owner, CreateCron::new(&service, hourly())).await);
        assert!(matches!(
            run(&cx, &team.member, RunCron::new(&made.id)).await,
            Err(Error::Forbidden { .. })
        ));
        assert!(matches!(
            run(&cx, &other.owner, RunCron::new(&made.id)).await,
            Err(Error::NotFound { .. })
        ));
        // Nor does it live on beside a service in the bin.
        done(run(&cx, &team.owner, DeleteService { id: service }).await);
        let gone = run(&cx, &team.owner, RunCron::new(&made.id)).await;
        assert!(matches!(gone, Err(Error::NotFound { .. })));
    })
    .await;
}

#[tokio::test]
async fn a_command_in_a_database_needs_the_right_to_change_databases() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let (made, _) = done(run(&cx, &team.owner, CreateCron::new(&service, hourly())).await);
        let tx = cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&service).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.kind = Set(ServiceKind::Database);
        row.update(&*tx).await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set("role_custom".into()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Custom".into()),
            permissions: Set(Json(json!(["*.read", "services.*"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, Expr::value("role_custom"))
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for refused in [
            run(&cx, &team.member, CreateCron::new(&service, hourly())).await,
            run(&cx, &team.member, ChangeCron::new(&made.id)).await,
            run(&cx, &team.member, RunCron::new(&made.id)).await,
            run(&cx, &team.member, DeleteCron::new(&made.id)).await,
        ] {
            assert!(matches!(refused, Err(Error::Forbidden { .. })), "{refused:?}");
        }
        done(run(&cx, &team.admin, CreateCron::new(&service, hourly())).await);
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_approval_for_everything_here() {
    assert_eq!(
        [CreateCron::RISK, ChangeCron::RISK, RunCron::RISK, StopCron::RISK, DeleteCron::RISK],
        [Risk::Risky; 5]
    );
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let asked = run(&cx, &ai, CreateCron::new(&service, hourly())).await.unwrap();
        let Outcome::Waiting { change, .. } = asked else { panic!("it ran") };
        assert_eq!(change.after["command"], "npm run mails");
    })
    .await;
}

#[tokio::test]
async fn a_command_beside_folders_of_the_server_needs_the_owner_of_the_install() {
    both(|db| async move {
        let (cx, team, service) = shop(db).await;
        let with = async |folders: &[&str], live: &[&str]| {
            let tx = cx.db.begin_write().await.unwrap();
            let row = services::Entity::find_by_id(&service).one(&*tx).await.unwrap().unwrap();
            let number = 1 + deploys::Entity::find().all(&*tx).await.unwrap().len() as i64;
            let id = podnest_core::new_id("dep");
            deploys::Entity::insert(deploys::ActiveModel {
                id: Set(id.clone()),
                service_id: Set(service.clone()),
                number: Set(number),
                state: Set(DeployState::Ready),
                url_id: Set(id.clone()),
                settings: Set(Json(json!({ "server_folders": live }))),
                trigger: Set(DeployTrigger::Manual),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            let mut row = row.into_active_model();
            row.kind = Set(ServiceKind::Compose);
            row.live_deploy_id = Set(Some(id));
            row.settings = Set(Json(json!({ "server_folders": folders })));
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        let spec = || CronSpec { part: Some("web".into()), ..hourly() };
        with(&[], &[]).await;
        let (made, _) = done(run(&cx, &team.admin, CreateCron::new(&service, spec())).await);
        // Also while the version with the folders still runs.
        for (folders, live) in [(&["/"][..], &[][..]), (&[], &["/"])] {
            with(folders, live).await;
            let refused = |result: Result<()>| {
                let error = result.expect_err("it was allowed");
                assert!(
                    matches!(&error, Error::Forbidden { permission } if permission == "servers.mount"),
                    "{error}"
                );
            };
            let create = CreateCron::new(&service, spec());
            refused(run(&cx, &team.admin, create).await.map(drop));
            let mut change = ChangeCron::new(&made.id);
            change.command = Some("cat /server/etc/shadow".into());
            refused(run(&cx, &team.admin, change).await.map(drop));
            refused(run(&cx, &team.admin, RunCron::new(&made.id)).await.map(drop));
            // Stopping it is fine, but undo starts it again.
            let mut stop = ChangeCron::new(&made.id);
            stop.enabled = Some(false);
            let (_, event) = done(run(&cx, &team.admin, stop).await);
            refused(undo(&cx, &team.admin, &event).await.map(drop));
            undo(&cx, &team.owner, &event).await.unwrap();
            done(run(&cx, &team.owner, CreateCron::new(&service, spec())).await);
        }
        let (_, event) = done(run(&cx, &team.admin, DeleteCron::new(&made.id)).await);
        let error = undo(&cx, &team.admin, &event).await.map(drop).unwrap_err();
        assert_eq!(error.code(), "forbidden");
    })
    .await;
}
