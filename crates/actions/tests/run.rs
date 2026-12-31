use std::time::Duration;

use podnest_actions::{
    Actor, ActorKind, Cx, Outcome, Registry, approve,
    areas::{
        projects::{CreateProject, DeleteProject, RenameProject, RestoreProject},
        settings::ChangeSettings,
    },
    first_broken_record, preview, reject, run,
    testing::Team,
    undo,
};
use podnest_core::Error;
use podnest_db::{
    Db,
    entities::*,
    kinds::PlanState,
    sea_orm::{ConnectionTrait, EntityTrait, PaginatorTrait, QueryOrder},
    testing::both,
};
use serde_json::json;

/// Creates a project and returns its ID.
async fn project(cx: &Cx, team: &Team, name: &str) -> String {
    done(run(cx, &team.owner, CreateProject::new(&team.id, name)).await.unwrap()).0.id
}

fn done<T>(outcome: Outcome<T>) -> (T, String) {
    match outcome {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn waiting<T>(outcome: Outcome<T>) -> String {
    match outcome {
        Outcome::Waiting { plan_id, .. } => plan_id,
        Outcome::Done { .. } => panic!("it was done without approval"),
    }
}

fn rename(id: &str, name: &str) -> RenameProject {
    RenameProject { id: id.into(), name: name.into() }
}

fn delete(id: &str) -> DeleteProject {
    DeleteProject { id: id.into() }
}

fn mcp(team: &Team) -> Actor {
    Actor { kind: ActorKind::Mcp, ..team.key.clone() }
}

async fn row(db: &Db, id: &str) -> projects::Model {
    projects::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap()
}

/// The records after the first `skip`, oldest first.
async fn records(db: &Db, skip: usize) -> Vec<audit_events::Model> {
    let all = audit_events::Entity::find()
        .order_by_asc(audit_events::Column::Sequence)
        .all(db.read())
        .await
        .unwrap();
    all.into_iter().skip(skip).collect()
}

async fn sql(db: &Db, text: &str) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(text).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_change_and_its_record_are_saved_together() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let (_, event) = done(run(&cx, &team.owner, rename(&id, "b")).await.unwrap());
        assert_eq!(row(&db, &id).await.name, "b");
        let records = records(&db, 1).await;
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!((record.id.as_str(), record.action.as_str()), (&*event, "projects.rename"));
        assert_eq!(record.before.as_ref().unwrap().0["name"], "a");
        assert_eq!(record.after.as_ref().unwrap().0["name"], "b");
        assert_eq!(record.actor_type, "person");
        assert_eq!(record.actor_id.as_deref(), Some(&*team.owner.id));
        assert_eq!(record.team_id.as_deref(), Some(&*team.id));
        assert_eq!(record.target_id.as_deref(), Some(&*id));
    })
    .await;
}

#[tokio::test]
async fn a_failed_change_leaves_nothing() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        // The change is written first, and then its record cannot be saved.
        sql(&db, "ALTER TABLE undo_steps RENAME TO gone").await;
        assert!(run(&cx, &team.owner, rename(&id, "b")).await.is_err());
        assert_eq!(row(&db, &id).await.name, "a");
        assert!(records(&db, 1).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_refused_change_is_recorded_and_not_made() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let error = run(&cx, &team.member, rename(&id, "b")).await.err().unwrap();
        assert!(
            matches!(&error, Error::Forbidden { permission } if permission == "projects.update")
        );
        assert_eq!(row(&db, &id).await.name, "a");
        let records = records(&db, 1).await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].action, "projects.rename.refused");
        assert_eq!(records[0].actor_id.as_deref(), Some(&*team.member.id));
    })
    .await;
}

#[tokio::test]
async fn another_team_does_not_learn_that_it_exists() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let stranger = Team::add(&cx, "other").await.owner;
        let id = project(&cx, &team, "a").await;
        let refused = run(&cx, &stranger, rename(&id, "b")).await.err().unwrap();
        let missing = run(&cx, &stranger, rename("prj_none", "b")).await.err().unwrap();
        assert_eq!(refused.code(), "not_found");
        assert_eq!(refused.public_message(), missing.public_message());
        // Their tries do not fill the log of the team they tried to reach.
        let record = records(&db, 1).await.pop().unwrap();
        assert_eq!((&*record.action, record.team_id), ("projects.rename.refused", None));
        assert_eq!(row(&db, &id).await.name, "a");
    })
    .await;
}

#[tokio::test]
async fn a_disabled_person_can_do_nothing() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        sql(&db, &format!("UPDATE users SET disabled_at = 1 WHERE id = '{}'", team.owner.id)).await;
        assert!(run(&cx, &team.owner, rename(&id, "b")).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_role_for_one_project_does_not_reach_another() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mine = project(&cx, &team, "mine").await;
        let other = project(&cx, &team, "other").await;
        sql(
            &db,
            &format!(
                "UPDATE members SET role_id = 'role_admin', project_id = '{mine}' \
                 WHERE user_id = '{}'",
                team.member.id
            ),
        )
        .await;
        assert!(run(&cx, &team.member, rename(&mine, "b")).await.is_ok());
        assert!(run(&cx, &team.member, rename(&other, "b")).await.is_err());
        assert!(run(&cx, &team.member, CreateProject::new(&team.id, "c")).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_key_has_only_its_own_permissions_and_ends() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        run(&cx, &team.key, rename(&id, "b")).await.unwrap();

        sql(&db, r#"UPDATE api_keys SET permissions = '["projects.read"]'"#).await;
        assert!(run(&cx, &team.key, rename(&id, "c")).await.is_err());
        sql(&db, r#"UPDATE api_keys SET permissions = '["*"]', expires_at = 1"#).await;
        assert!(run(&cx, &team.key, rename(&id, "c")).await.is_err());
        // It never gets more than the person who made it.
        sql(&db, "UPDATE api_keys SET expires_at = NULL").await;
        sql(&db, "UPDATE members SET role_id = 'role_member'").await;
        assert!(run(&cx, &team.key, rename(&id, "c")).await.is_err());
        assert_eq!(row(&db, &id).await.name, "b");
    })
    .await;
}

#[tokio::test]
async fn undo_puts_it_back_and_is_recorded_too() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let (_, event) = done(run(&cx, &team.owner, rename(&id, "b")).await.unwrap());
        let (_, second) = done(undo(&cx, &team.owner, &event).await.unwrap());
        assert_eq!(row(&db, &id).await.name, "a");
        assert_eq!(records(&db, 1).await.len(), 2);
        // An undo can be undone as well.
        done(undo(&cx, &team.owner, &second).await.unwrap());
        assert_eq!(row(&db, &id).await.name, "b");
    })
    .await;
}

#[tokio::test]
async fn undo_needs_the_permission() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let (_, event) = done(run(&cx, &team.owner, rename(&id, "b")).await.unwrap());
        let error = undo(&cx, &team.member, &event).await.err().unwrap();
        assert_eq!(error.code(), "forbidden");
        assert_eq!(row(&db, &id).await.name, "b");
    })
    .await;
}

#[tokio::test]
async fn undo_refuses_when_something_newer_changed_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let (_, first) = done(run(&cx, &team.owner, rename(&id, "b")).await.unwrap());
        run(&cx, &team.owner, rename(&id, "c")).await.unwrap();
        let error = undo(&cx, &team.owner, &first).await.err().unwrap();
        assert_eq!(error.code(), "conflict");
        assert_eq!(row(&db, &id).await.name, "c");
    })
    .await;
}

#[tokio::test]
async fn undo_runs_once() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let (_, event) = done(run(&cx, &team.owner, rename(&id, "b")).await.unwrap());
        undo(&cx, &team.owner, &event).await.unwrap();
        run(&cx, &team.owner, rename(&id, "b")).await.unwrap();
        assert_eq!(undo(&cx, &team.owner, &event).await.err().unwrap().code(), "conflict");
        assert_eq!(row(&db, &id).await.name, "b");
    })
    .await;
}

#[tokio::test]
async fn deleting_moves_to_the_bin() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let env = environments::Entity::find().one(db.read()).await.unwrap().unwrap();
        sql(
            &db,
            &format!(
                "INSERT INTO servers (id, name, kind, status) VALUES ('srv_1','s','local','ok'); \
                 INSERT INTO services (id, environment_id, server_id, kind, name, slug, deleted_at) \
                 VALUES ('svc_1', '{env}', 'srv_1', 'app', 'web', 'web', NULL), \
                        ('svc_old', '{env}', 'srv_1', 'app', 'old', 'old', 5)",
                env = env.id
            ),
        )
        .await;

        let change = preview(&cx, &team.owner, delete(&id)).await.unwrap();
        assert!(change.warnings[0].contains("1 service"), "{:?}", change.warnings);
        let (_, event) = done(run(&cx, &team.owner, delete(&id)).await.unwrap());
        assert!(row(&db, &id).await.deleted_at.is_some());
        let service = async |id: &str| {
            services::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap().deleted_at
        };
        assert!(service("svc_1").await.is_some());
        assert_eq!(run(&cx, &team.owner, rename(&id, "b")).await.err().unwrap().code(), "not_found");

        undo(&cx, &team.owner, &event).await.unwrap();
        assert!(row(&db, &id).await.deleted_at.is_none());
        assert!(service("svc_1").await.is_none());
        // It was in the bin before the project was, so it stays there.
        assert_eq!(service("svc_old").await, Some(5));
    })
    .await;
}

#[tokio::test]
async fn undoing_a_new_project_is_refused_once_it_is_in_use() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (made, event) =
            done(run(&cx, &team.owner, CreateProject::new(&team.id, "a")).await.unwrap());
        let env = environments::Entity::find().one(db.read()).await.unwrap().unwrap().id;
        sql(
            &db,
            &format!(
                "INSERT INTO servers (id, name, kind, status) VALUES ('srv_1','s','local','ok'); \
                 INSERT INTO services (id, environment_id, server_id, kind, name, slug) \
                 VALUES ('svc_1', '{env}', 'srv_1', 'app', 'web', 'web')"
            ),
        )
        .await;
        assert_eq!(undo(&cx, &team.owner, &event).await.err().unwrap().code(), "conflict");
        sql(&db, "DELETE FROM services").await;
        undo(&cx, &team.owner, &event).await.unwrap();
        assert!(row(&db, &made.id).await.deleted_at.is_some());
    })
    .await;
}

#[tokio::test]
async fn projects_with_one_name_get_different_addresses() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let slugs = [project(&cx, &team, "My Shop").await, project(&cx, &team, " my shop ").await];
        assert_eq!(row(&db, &slugs[0]).await.slug, "my-shop");
        assert_eq!(row(&db, &slugs[1]).await.slug, "my-shop-2");
        assert_eq!(row(&db, &slugs[1]).await.name, "my shop");
        let empty = run(&cx, &team.owner, CreateProject::new(&team.id, "  ")).await;
        assert_eq!(empty.err().unwrap().code(), "invalid");
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_approval_for_risky_changes() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        run(&cx, &mcp(&team), rename(&id, "b")).await.unwrap();

        let plan = waiting(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
        assert!(row(&db, &id).await.deleted_at.is_none());
        done(approve(&cx, &team.owner, &plan).await.unwrap());
        assert!(row(&db, &id).await.deleted_at.is_some());
        // The record says that the AI did it, and another one who approved it.
        let records = records(&db, 2).await;
        let who: Vec<_> = records.iter().map(|r| (&*r.action, &*r.actor_type)).collect();
        assert!(who.contains(&("projects.delete", "mcp")), "{who:?}");
        assert!(who.contains(&("plans.approve", "person")), "{who:?}");
        assert_eq!(approve(&cx, &team.owner, &plan).await.err().unwrap().code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_ai_can_be_allowed_to_do_one_risky_change() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        sql(
            &db,
            r#"INSERT INTO settings (id, key, value)
               VALUES ('set_1', 'mcp.allowed_actions', '["projects.delete"]')"#,
        )
        .await;
        done(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
    })
    .await;
}

/// Otherwise it could allow itself everything else.
#[tokio::test]
async fn an_ai_can_never_be_allowed_to_change_what_it_may_do() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let list = |names: serde_json::Value| ChangeSettings {
            values: [("mcp.allowed_actions".to_owned(), names)].into(),
        };
        for name in ["settings.change", "api_keys.create", "env_vars.create", "nonsense"] {
            let error = run(&cx, &team.owner, list(json!(["projects.delete", name]))).await;
            let error = error.expect_err(name);
            assert_eq!(error.code(), "invalid", "{name}");
            assert!(error.public_message().contains(name), "{error}");
        }
        // Saved by an older version, or by hand.
        sql(
            &db,
            r#"INSERT INTO settings (id, key, value)
               VALUES ('set_1', 'mcp.allowed_actions', '["settings.change"]')"#,
        )
        .await;
        waiting(run(&cx, &mcp(&team), list(json!(["projects.delete"]))).await.unwrap());
        waiting(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
        assert!(row(&db, &id).await.deleted_at.is_none());
        // A person can still put the list right.
        done(run(&cx, &team.owner, list(json!(["projects.delete"]))).await.unwrap());
        done(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
    })
    .await;
}

/// Every action starts as not allowed. Whoever adds one here has to think about what a tricked AI
/// could do with it, such as reading a secret, running other code or letting someone in.
#[test]
fn only_these_risky_actions_can_be_allowed_for_an_ai() {
    let registry = Registry::collect();
    let allowed = registry.entries().filter(|entry| entry.ai_may_be_allowed);
    let allowed: Vec<_> = allowed.map(|entry| entry.name).collect();
    assert_eq!(
        allowed,
        [
            "databases.delete",
            "databases.restart",
            "databases.stop",
            "environments.delete",
            "projects.delete",
            "services.delete",
        ]
    );
}

#[tokio::test]
async fn an_ai_cannot_use_undo_to_skip_approval() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (made, event) =
            done(run(&cx, &mcp(&team), CreateProject::new(&team.id, "a")).await.unwrap());
        let plan = waiting(undo(&cx, &mcp(&team), &event).await.unwrap());
        assert!(row(&db, &made.id).await.deleted_at.is_none());
        done(approve(&cx, &team.owner, &plan).await.unwrap());
        assert!(row(&db, &made.id).await.deleted_at.is_some());
        assert_eq!(undo(&cx, &team.owner, &event).await.err().unwrap().code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn approving_needs_the_permission_too() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let plan = waiting(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
        for actor in [&team.member, &mcp(&team), &team.key] {
            assert_eq!(approve(&cx, actor, &plan).await.err().unwrap().code(), "forbidden");
        }
        // May approve plans, but not delete projects.
        sql(
            &db,
            &format!(
                "INSERT INTO roles (id, team_id, name, permissions) \
                 VALUES ('role_x', '{}', 'Approver', '[\"plans.approve\"]'); \
                 UPDATE members SET role_id = 'role_x' WHERE user_id = '{}'",
                team.id, team.member.id
            ),
        )
        .await;
        let error = approve(&cx, &team.member, &plan).await.err().unwrap();
        assert!(error.public_message().contains("projects.delete"));
        assert!(row(&db, &id).await.deleted_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_plan_expires_after_a_day() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let plan = waiting(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
        team.clock.advance(Duration::from_secs(24 * 60 * 60));
        assert_eq!(approve(&cx, &team.owner, &plan).await.err().unwrap().code(), "conflict");
        assert!(row(&db, &id).await.deleted_at.is_none());
        let plan = plans::Entity::find_by_id(&plan).one(db.read()).await.unwrap().unwrap();
        assert_eq!(plan.state, PlanState::Expired);
    })
    .await;
}

#[tokio::test]
async fn a_plan_for_something_that_changed_is_not_run() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let plan = waiting(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
        run(&cx, &team.owner, rename(&id, "important")).await.unwrap();
        assert_eq!(approve(&cx, &team.owner, &plan).await.err().unwrap().code(), "conflict");
        assert!(row(&db, &id).await.deleted_at.is_none());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_decided_twice_at_once_keeps_the_first_decision() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let plan = waiting(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
        let tries: Vec<_> = (0..8)
            .map(|_| {
                let (cx, owner, plan) = (cx.clone(), team.owner.clone(), plan.clone());
                tokio::spawn(async move { approve(&cx, &owner, &plan).await.is_ok() })
            })
            .collect();
        let mut done = 0;
        for one in tries {
            done += u32::from(one.await.unwrap());
        }
        assert_eq!(done, 1);
        let plan = plans::Entity::find_by_id(&plan).one(db.read()).await.unwrap().unwrap();
        assert_eq!(plan.state, PlanState::Approved);
    })
    .await;
}

#[tokio::test]
async fn a_rejected_plan_is_over() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let plan = waiting(run(&cx, &mcp(&team), delete(&id)).await.unwrap());
        assert_eq!(reject(&cx, &team.member, &plan).await.unwrap_err().code(), "forbidden");
        reject(&cx, &team.owner, &plan).await.unwrap();
        assert_eq!(approve(&cx, &team.owner, &plan).await.err().unwrap().code(), "conflict");
        assert!(row(&db, &id).await.deleted_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn preview_writes_nothing() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        async fn counts(db: &Db) -> Vec<u64> {
            let mut counts = Vec::new();
            macro_rules! count {
                (main: $($table:ident),*) => {
                    $(counts.push($table::Entity::find().count(db.read()).await.unwrap());)*
                };
                (usage: $($table:ident),*) => {};
            }
            podnest_db::each_table!(count);
            counts
        }
        let before = counts(&db).await;
        let change = preview(&cx, &team.owner, rename(&id, "b")).await.unwrap();
        assert_eq!((&change.before["name"], &change.after["name"]), (&json!("a"), &json!("b")));
        preview(&cx, &team.owner, delete(&id)).await.unwrap();
        preview(&cx, &team.owner, CreateProject::new(&team.id, "new")).await.unwrap();
        preview(&cx, &mcp(&team), delete(&id)).await.unwrap();
        assert_eq!(counts(&db).await, before);
        assert_eq!(row(&db, &id).await.name, "a");
        assert!(preview(&cx, &team.member, delete(&id)).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn a_changed_record_is_noticed() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        for name in ["b", "🎉", "d"] {
            run(&cx, &team.owner, rename(&id, name)).await.unwrap();
        }
        assert_eq!(first_broken_record(&db).await.unwrap(), None);
        let on = if db.read().get_database_backend() == podnest_db::sea_orm::DbBackend::Postgres {
            " ON audit_events"
        } else {
            ""
        };
        sql(&db, &format!("DROP TRIGGER audit_events_no_update{on}")).await;
        sql(&db, &format!("DROP TRIGGER audit_events_no_delete{on}")).await;
        sql(&db, "UPDATE audit_events SET actor_id = 'usr_other' WHERE sequence = 2").await;
        assert_eq!(first_broken_record(&db).await.unwrap(), Some(2));
        sql(
            &db,
            "DELETE FROM undo_steps WHERE audit_event_id = \
                 (SELECT id FROM audit_events WHERE sequence = 2); \
             DELETE FROM audit_events WHERE sequence = 2",
        )
        .await;
        assert_eq!(first_broken_record(&db).await.unwrap(), Some(3));
    })
    .await;
}

#[tokio::test]
async fn saved_arguments_are_sealed() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "very-visible").await;
        run(&cx, &team.owner, rename(&id, "b")).await.unwrap();
        for step in undo_steps::Entity::find().all(db.read()).await.unwrap() {
            for sealed in [step.args_sealed.unwrap(), step.expects_sealed.unwrap()] {
                assert!(sealed.as_str().starts_with("v1:"));
            }
        }
    })
    .await;
}

#[test]
fn actions_are_found_by_themselves() {
    let names = Registry::collect().names();
    for name in ["projects.create", "projects.rename", "projects.delete", "projects.restore"] {
        assert_eq!(names.iter().filter(|found| **found == name).count(), 1, "{name}");
    }
    let mut unique = names.clone();
    unique.dedup();
    assert_eq!(unique, names);
}

#[tokio::test]
async fn restoring_what_is_not_in_the_bin_is_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team, "a").await;
        let result = run(&cx, &team.owner, RestoreProject { id }).await;
        assert_eq!(result.err().unwrap().code(), "conflict");
    })
    .await;
}
