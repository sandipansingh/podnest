//! Emptying the bin: only what is due goes, and nothing that was restored.

use std::time::Duration;

use podnest_actions::{
    Cx, Outcome,
    areas::{
        audit::{BinKind, KEPT_MS, PurgeItem, Removed, empty_bin, empty_now},
        deploys::CreateDeploy,
        environments::DeleteEnvironment,
        projects::{CreateProject, DeleteProject, RestoreProject},
        services::{DeleteService, RestoreService},
    },
    run,
    testing::Team,
    undo,
};
use podnest_db::{
    Db,
    entities::*,
    kinds::{DeployState, JobKind, JobState},
    queue,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder},
    testing::both,
};
use serde_json::json;

const KEPT: Duration = Duration::from_millis(KEPT_MS as u64);
const MOMENT: Duration = Duration::from_millis(1);

async fn sql(db: &Db, text: &str) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(text).await.unwrap();
    tx.commit().await.unwrap();
}

/// A project with one service, which has a volume, a deploy, settings and a limit.
async fn project(cx: &Cx, team: &Team, name: &str) -> String {
    let new = CreateProject::new(&team.id, name);
    let Outcome::Done { value, .. } = run(cx, &team.owner, new).await.unwrap() else { panic!() };
    let id = value.id;
    sql(
        &cx.db,
        &format!(
            "INSERT INTO services (id, environment_id, server_id, kind, name, slug) \
             SELECT 'svc_{name}', id, 'srv_local', 'app', 'web', '{name}' \
             FROM environments WHERE project_id = '{id}'; \
             INSERT INTO volumes (id, service_id, name, mount_path, kind) \
             VALUES ('vol_{name}', 'svc_{name}', 'data', '/data', 'volume'); \
             INSERT INTO deploys (id, service_id, number, state, url_id, trigger) \
             VALUES ('dep_{name}', 'svc_{name}', 1, 'ready', '{name}', 'manual'); \
             UPDATE services SET live_deploy_id = 'dep_{name}' WHERE id = 'svc_{name}'; \
             INSERT INTO env_vars (id, scope_type, scope_id, name, value_sealed) \
             VALUES ('var_{name}', 'service', 'svc_{name}', 'KEY', 'x'), \
                    ('var_p{name}', 'project', '{id}', 'KEY', 'x'); \
             INSERT INTO limits (id, scope_type, scope_id) \
             VALUES ('lim_{name}', 'project', '{id}')"
        ),
    )
    .await;
    id
}

async fn delete(cx: &Cx, team: &Team, id: &str) -> String {
    let delete = DeleteProject { id: id.to_owned() };
    match run(cx, &team.owner, delete).await.unwrap() {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits"),
    }
}

async fn jobs_of(db: &Db) -> Vec<jobs::Model> {
    let jobs = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Purge));
    jobs.order_by_asc(jobs::Column::Id).all(db.read()).await.unwrap()
}

async fn project_ids(db: &Db) -> Vec<String> {
    let rows = projects::Entity::find().order_by_asc(projects::Column::Id).all(db.read());
    rows.await.unwrap().into_iter().map(|row| row.id).collect()
}

#[tokio::test]
async fn what_was_deleted_7_days_ago_is_removed_with_everything_in_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let gone = project(&cx, &team, "gone").await;
        let kept = project(&cx, &team, "kept").await;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&gone))
            .one(db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let event = delete(&cx, &team, &gone).await;
        team.clock.advance(KEPT);
        let emptied = empty_now(&cx).await.unwrap();
        assert!(emptied.failed.is_empty(), "{:?}", emptied.failed);
        assert_eq!(emptied.removed.len(), 1);

        assert_eq!(project_ids(&db).await, std::slice::from_ref(&kept));
        for (left, what) in [
            (environments::Entity::find().count(db.read()).await.unwrap(), "environments"),
            (services::Entity::find().count(db.read()).await.unwrap(), "services"),
            (volumes::Entity::find().count(db.read()).await.unwrap(), "volumes"),
            (deploys::Entity::find().count(db.read()).await.unwrap(), "deploys"),
            (limits::Entity::find().count(db.read()).await.unwrap(), "limits"),
        ] {
            assert_eq!(left, 1, "{what}");
        }
        let vars = env_vars::Entity::find().all(db.read()).await.unwrap();
        assert!(vars.iter().all(|var| var.id.ends_with("kept")) && vars.len() == 2, "{vars:?}");

        // The engine cleans up in Docker with this, because the rows are gone.
        let jobs = jobs_of(&db).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!((jobs[0].kind, &*jobs[0].server_id), (JobKind::Purge, "srv_local"));
        assert_eq!(
            jobs[0].payload.0,
            json!({
                "handler": "bin.purge",
                "removed": {
                    "environments": [environment],
                    "services": ["svc_gone"],
                    "volumes": ["vol_gone"],
                },
            })
        );

        let last = audit_events::Entity::find().order_by_desc(audit_events::Column::Sequence);
        let last = last.one(db.read()).await.unwrap().unwrap();
        assert_eq!((&*last.action, &*last.actor_type), ("bin.purge", "system"));
        assert_eq!(last.target_id.as_deref(), Some(&*gone));
        assert_eq!(last.team_id.as_deref(), Some(&*team.id));
        assert_eq!(last.before.unwrap().0["name"], "gone");

        // Its history stays, and says why it cannot come back.
        for event in [&event, &last.id] {
            let error = undo(&cx, &team.owner, event).await.err().unwrap();
            assert_eq!(error.code(), "conflict");
            assert!(error.public_message().contains("removed for good"), "{error}");
        }
        assert!(empty_now(&cx).await.unwrap().removed.is_empty());
    })
    .await;
}

#[tokio::test]
async fn nothing_goes_before_its_7_days_are_over() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        delete(&cx, &team, &id).await;
        team.clock.advance(KEPT - MOMENT);
        assert!(empty_now(&cx).await.unwrap().removed.is_empty());
        // Nor when it is asked for directly.
        let row = projects::Entity::find_by_id(&id).one(db.read()).await.unwrap().unwrap();
        let purge = PurgeItem {
            kind: BinKind::Project,
            id: id.clone(),
            deleted_at: row.deleted_at.unwrap(),
        };
        assert_eq!(run(&cx, &team.owner, purge).await.err().unwrap().code(), "conflict");
        assert_eq!(project_ids(&db).await, std::slice::from_ref(&id));
        assert_eq!(volumes::Entity::find().count(db.read()).await.unwrap(), 1);
        assert!(jobs_of(&db).await.is_empty());
        team.clock.advance(MOMENT);
        assert_eq!(empty_now(&cx).await.unwrap().removed.len(), 1);
        assert!(project_ids(&db).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn what_was_restored_stays() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        delete(&cx, &team, &id).await;
        let row = projects::Entity::find_by_id(&id).one(db.read()).await.unwrap().unwrap();
        let first = row.deleted_at.unwrap();
        let purge = || PurgeItem { kind: BinKind::Project, id: id.clone(), deleted_at: first };
        team.clock.advance(KEPT);
        // It was found as due, and restored just before its turn.
        run(&cx, &team.owner, RestoreProject { id: id.clone() }).await.unwrap();
        assert_eq!(run(&cx, &team.owner, purge()).await.err().unwrap().code(), "conflict");
        assert!(empty_now(&cx).await.unwrap().removed.is_empty());
        // Deleted again: the 7 days start again.
        delete(&cx, &team, &id).await;
        assert_eq!(run(&cx, &team.owner, purge()).await.err().unwrap().code(), "conflict");
        assert!(empty_now(&cx).await.unwrap().removed.is_empty());
        assert_eq!(services::Entity::find().count(db.read()).await.unwrap(), 1);
    })
    .await;
}

#[tokio::test]
async fn nothing_goes_while_something_in_it_is_in_use_or_not_due() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let stuck = project(&cx, &team, "stuck").await;
        let fine = project(&cx, &team, "fine").await;
        delete(&cx, &team, &stuck).await;
        delete(&cx, &team, &fine).await;
        team.clock.advance(KEPT);
        let later = cx.clock.now_ms() - KEPT_MS + 1;
        for state in ["NULL".to_owned(), later.to_string()] {
            sql(&db, &format!("UPDATE volumes SET deleted_at = {state} WHERE id = 'vol_stuck'"))
                .await;
            let emptied = empty_now(&cx).await.unwrap();
            // One that cannot go does not hold up the others.
            assert_eq!(project_ids(&db).await, std::slice::from_ref(&stuck));
            assert_eq!(volumes::Entity::find().count(db.read()).await.unwrap(), 1);
            assert!(emptied.failed.iter().any(|(id, _)| *id == stuck), "{:?}", emptied.failed);
        }
    })
    .await;
}

#[tokio::test]
async fn a_single_service_or_volume_goes_alone() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        project(&cx, &team, "a").await;
        project(&cx, &team, "b").await;
        let at = cx.clock.now_ms();
        sql(
            &db,
            &format!(
                "UPDATE services SET deleted_at = {at} WHERE id = 'svc_a'; \
                 UPDATE volumes SET deleted_at = {at}"
            ),
        )
        .await;
        team.clock.advance(KEPT);
        let emptied = empty_now(&cx).await.unwrap();
        assert!(emptied.failed.is_empty(), "{:?}", emptied.failed);
        assert_eq!(emptied.removed.len(), 2);
        assert_eq!(project_ids(&db).await.len(), 2);
        assert_eq!(volumes::Entity::find().count(db.read()).await.unwrap(), 0);
        let services = services::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(services.iter().map(|row| &*row.id).collect::<Vec<_>>(), ["svc_b"]);
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let ids: Vec<_> = events
            .iter()
            .filter(|event| event.action == "bin.purge")
            .map(|event| event.target_id.as_deref().unwrap())
            .collect();
        assert_eq!(ids, ["svc_a", "vol_b"]);

        // Their environments are still there, so nothing asks to remove those.
        let removed: Vec<_> = jobs_of(&db)
            .await
            .into_iter()
            .map(|job| serde_json::from_value::<Removed>(job.payload.0["removed"].clone()).unwrap())
            .collect();
        assert!(removed.iter().all(|removed| removed.environments.is_empty()), "{removed:?}");
        let of = |removed: &Removed| (removed.services.clone(), removed.volumes.clone());
        let [service, volume] = &removed[..] else { panic!("{removed:?}") };
        let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        assert_eq!(of(service), (ids(&["svc_a"]), ids(&["vol_a"])));
        assert_eq!(of(volume), (ids(&[]), ids(&["vol_b"])));
    })
    .await;
}

/// In an older copy of the database, an app that was restored since is still in the bin.
#[tokio::test]
async fn after_a_gap_it_waits_a_day_before_it_removes_anything() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let hour = Duration::from_secs(60 * 60);
        let looks = async |hours: u32| {
            let mut removed = 0;
            for _ in 0..hours {
                removed += empty_bin(&cx).await.unwrap().removed.len();
                team.clock.advance(hour);
            }
            removed
        };
        // It never looked before, such as right after the update that brought this.
        let first = project(&cx, &team, "a").await;
        delete(&cx, &team, &first).await;
        team.clock.advance(KEPT);
        assert_eq!(looks(24).await, 0);
        assert_eq!(looks(1).await, 1);

        // As long as it looks every hour, it goes when it is due.
        let second = project(&cx, &team, "b").await;
        delete(&cx, &team, &second).await;
        assert_eq!(looks(7 * 24).await, 0);
        assert_eq!(looks(1).await, 1);

        // The copy is 3 days old, or the server was off for so long.
        let third = project(&cx, &team, "c").await;
        delete(&cx, &team, &third).await;
        assert_eq!(looks(5 * 24).await, 0);
        team.clock.advance(3 * 24 * hour);
        assert_eq!(looks(24).await, 0);
        // A second one in that day starts the day again.
        team.clock.advance(3 * hour);
        assert_eq!(looks(24).await, 0);
        assert_eq!(looks(1).await, 1);

        // The clock was wrong when it looked last.
        let fourth = project(&cx, &team, "d").await;
        delete(&cx, &team, &fourth).await;
        team.clock.advance(KEPT);
        let wrong = cx.clock.now_ms() + MOMENT.as_millis() as i64;
        let value = json!({ "looked_at": wrong, "wait_until": 0 });
        sql(&db, &format!("UPDATE settings SET value = '{value}' WHERE key = 'bin'")).await;
        assert_eq!(looks(24).await, 0);
        assert_eq!(looks(1).await, 1);
    })
    .await;
}

#[tokio::test]
async fn backups_stay_for_a_while() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let gone = project(&cx, &team, "a").await;
        project(&cx, &team, "b").await;
        sql(
            &db,
            &format!(
                "INSERT INTO backup_stores (id, team_id, kind, name, settings_sealed) \
                 VALUES ('sto', '{}', 'local', 'Here', 'x'); \
                 INSERT INTO backup_plans (id, service_id, store_id, schedule, time_zone) \
                 VALUES ('pln_a', 'svc_a', 'sto', '0 3 * * *', 'UTC'), \
                        ('pln_b', 'svc_b', 'sto', '0 3 * * *', 'UTC'); \
                 INSERT INTO backups (id, plan_id, service_id, store_id, state, reason) \
                 VALUES ('bak_a', 'pln_a', 'svc_a', 'sto', 'done', 'schedule'), \
                        ('bak_b', 'pln_b', 'svc_b', 'sto', 'done', 'schedule'), \
                        ('bak_hand', NULL, 'svc_a', 'sto', 'done', 'manual')",
                team.id
            ),
        )
        .await;
        delete(&cx, &team, &gone).await;
        team.clock.advance(KEPT);
        assert_eq!(empty_now(&cx).await.unwrap().removed.len(), 1);
        let rows = backups::Entity::find().order_by_asc(backups::Column::Id).all(db.read()).await;
        let ends: Vec<_> =
            rows.unwrap().into_iter().map(|row| (row.id, row.expires_at.is_some())).collect();
        // Nothing counts how many to keep any more, so what the plan made has an end now.
        let expected = [("bak_a", true), ("bak_b", false), ("bak_hand", false)];
        assert_eq!(ends, expected.map(|(id, end)| (id.to_owned(), end)));
    })
    .await;
}

#[tokio::test]
async fn settings_with_its_id_in_the_name_go_too() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let gone = project(&cx, &team, "gone").await;
        project(&cx, &team, "kept").await;
        // The areas save these: `<what>:<ID>`. In SQL, `_` would fit any letter.
        let names = |id: &str| {
            ["login_gate:svc_", "log_export:svc_", "deploy_keys:svc_", "domain_check:dom_"].map(|k| format!("{k}{id}"))
        };
        for id in ["gone", "kept"] {
            sql(
                &db,
                &format!(
                    "INSERT INTO domains (id, service_id, host, path, headers, access_rules, status) \
                     VALUES ('dom_{id}', 'svc_{id}', '{id}.test', '/', '{{}}', '{{}}', 'active')"
                ),
            )
            .await;
        }
        let mut kept = names("kept").to_vec();
        kept.extend(["login_gate:svcXgone", "login_gate:svc_gone2", "svc_gone"].map(String::from));
        for key in kept.iter().chain(&names("gone")) {
            sql(&db, &format!("INSERT INTO settings (id, key, value) VALUES ('{key}', '{key}', '1')")).await;
        }
        let before = settings::Entity::find().count(db.read()).await.unwrap();
        delete(&cx, &team, &gone).await;
        team.clock.advance(KEPT);
        assert_eq!(empty_now(&cx).await.unwrap().removed.len(), 1);
        let left = settings::Entity::find().all(db.read()).await.unwrap();
        let left: Vec<_> = left.into_iter().map(|row| row.key).collect();
        assert_eq!(left.len() as u64, before - 4, "{left:?}");
        assert!(kept.iter().all(|key| left.contains(key)), "{left:?}");
    })
    .await;
}

#[tokio::test]
async fn every_server_cleans_up_but_never_a_folder_of_its_owner() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        // The app may have been on any of them before.
        sql(
            &db,
            "INSERT INTO servers (id, name, kind, status) \
             VALUES ('srv_2', 'second', 'ssh', 'offline'); \
             INSERT INTO volumes (id, service_id, name, mount_path, kind) \
             VALUES ('vol_folder', 'svc_a', 'photos', '/photos', 'folder')",
        )
        .await;
        delete(&cx, &team, &id).await;
        team.clock.advance(KEPT);
        assert_eq!(empty_now(&cx).await.unwrap().removed.len(), 1);
        let jobs = jobs_of(&db).await;
        let mut servers: Vec<_> = jobs.iter().map(|job| &*job.server_id).collect();
        servers.sort_unstable();
        assert_eq!(servers, ["srv_2", "srv_local"]);
        for job in &jobs {
            let volumes = job.payload.0["removed"]["volumes"].as_array().unwrap();
            assert!(volumes.len() == 1 && volumes[0] == "vol_a", "{volumes:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn only_an_owner_or_podnest_itself_removes_something_for_good() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        delete(&cx, &team, &id).await;
        let deleted_at = cx.clock.now_ms();
        team.clock.advance(KEPT);
        let purge = || PurgeItem { kind: BinKind::Project, id: id.clone(), deleted_at };
        for actor in [&team.admin, &team.member] {
            assert_eq!(run(&cx, actor, purge()).await.err().unwrap().code(), "forbidden");
        }
        let stranger = Team::add(&cx, "other").await.owner;
        assert_eq!(run(&cx, &stranger, purge()).await.err().unwrap().code(), "not_found");
        assert_eq!(project_ids(&db).await, std::slice::from_ref(&id));
        run(&cx, &team.owner, purge()).await.unwrap();
        assert_eq!(project_ids(&db).await, Vec::<String>::new());
    })
    .await;
}

#[tokio::test]
async fn what_is_deleted_during_its_build_does_not_hold_up_other_apps() {
    for what in ["app", "environment", "project"] {
        both(|db| async move {
            let (cx, team) = Team::new(db.clone()).await;
            let gone = project(&cx, &team, "gone").await;
            project(&cx, &team, "next").await;
            let source = "INSERT INTO sources (id, service_id, kind, repo) VALUES \
                          ('src_1', 'svc_gone', 'image', 'nginx'), \
                          ('src_2', 'svc_next', 'image', 'nginx')";
            sql(&db, source).await;
            // Their values are not really sealed.
            sql(&db, "DELETE FROM env_vars").await;
            let deploy = async |app: &str| {
                let new = CreateDeploy::new(app, None);
                let done = run(&cx, &team.owner, new).await.unwrap();
                let Outcome::Done { value, .. } = done else { panic!("it waits") };
                value.id
            };
            let claim = async || {
                let clock = &*cx.clock;
                let kind = JobKind::Deploy;
                queue::claim(&db, clock, "worker", "srv_local", kind, 1).await.unwrap()
            };
            let build = deploy("svc_gone").await;
            let job = claim().await.unwrap();
            sql(&db, &format!("UPDATE deploys SET state = 'building' WHERE id = '{build}'")).await;
            let next = deploy("svc_next").await;
            assert!(claim().await.is_none(), "one is built at a time");

            let environment = environments::Entity::find()
                .filter(environments::Column::ProjectId.eq(&gone))
                .one(db.read())
                .await
                .unwrap()
                .unwrap();
            match what {
                "app" => {
                    run(&cx, &team.owner, DeleteService { id: "svc_gone".into() }).await.map(drop)
                }
                "environment" => {
                    sql(&db, "UPDATE environments SET kind = 'standard'").await;
                    run(&cx, &team.owner, DeleteEnvironment { id: environment.id }).await.map(drop)
                }
                _ => run(&cx, &team.owner, DeleteProject { id: gone }).await.map(drop),
            }
            .unwrap();
            let state = async |id: &str| {
                let row = deploys::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap();
                (row.state, row.reason)
            };
            let (now, reason) = state(&build).await;
            assert_eq!(now, DeployState::Canceled, "{what}");
            assert!(reason.unwrap().contains("deleted"), "{what}");
            let job = jobs::Entity::find_by_id(job.id).one(db.read()).await.unwrap().unwrap();
            assert_eq!(job.state, JobState::Canceled, "{what}");
            // The version that was live is there again when the app comes back.
            assert_eq!(state("dep_gone").await.0, DeployState::Ready, "{what}");
            assert_eq!(claim().await.unwrap().payload["deploy_id"], next, "{what}");

            if what == "app" {
                // Coming back stops nothing.
                sql(&db, "UPDATE deploys SET state = 'building' WHERE service_id = 'svc_next'")
                    .await;
                run(&cx, &team.owner, RestoreService { id: "svc_gone".into() }).await.unwrap();
                assert_eq!(state(&next).await.0, DeployState::Building);
            }
        })
        .await;
    }
}
