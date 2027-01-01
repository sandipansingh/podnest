use podnest_db::{
    entities::{connections, members},
    testing::both,
};

use super::*;
use crate::{
    Actor, ActorKind, Outcome,
    areas::teams::{members::ChangeMember, roles::CreateRole},
    preview, run,
    testing::Team,
    undo,
};

async fn connection(cx: &Cx, team_id: &str, provider: &str) -> String {
    let id = new_id("con");
    let tx = cx.db.begin_write().await.unwrap();
    connections::Entity::insert(connections::ActiveModel {
        id: Set(id.clone()),
        team_id: Set(team_id.to_owned()),
        kind: Set(ConnectionKind::Git),
        provider: Set(provider.into()),
        name: Set(provider.into()),
        settings_sealed: Set("x".to_owned().into()),
        status: Set("ok".into()),
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

fn setup(connection_id: &str) -> CiRunnerSetup {
    serde_json::from_value(json!({ "connection_id": connection_id, "repo": "acme/shop" })).unwrap()
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> String {
    result.unwrap_err().public_message()
}

#[tokio::test]
async fn a_runner_is_set_up_changed_and_deleted_and_all_of_it_can_be_undone() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let first = setup(&connection(&cx, &team.id, "github").await);
        assert_eq!((first.at_once, first.memory_mb, first.cpu_milli), (1, 2048, 2000));
        let create = ChangeCiRunner::create(first.clone());
        let id = create.id.clone();
        let change = preview(&cx, &team.owner, create.clone()).await.unwrap();
        assert!(change.warnings[0].contains("Everyone who can push to acme/shop"));
        run(&cx, &team.owner, create).await.unwrap();
        assert_eq!(all(cx.db.read()).await.unwrap(), [(id.clone(), first.clone())]);

        let more = CiRunnerSetup { at_once: 3, ..first.clone() };
        let changed = run(&cx, &team.owner, ChangeCiRunner::update(&id, more.clone())).await;
        let Outcome::Done { audit_event_id, .. } = changed.unwrap() else { panic!("it waits") };
        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert_eq!(read(cx.db.read(), &id).await.unwrap(), Some(first.clone()));

        let deleted = run(&cx, &team.owner, ChangeCiRunner::delete(&id)).await.unwrap();
        assert_eq!(read(cx.db.read(), &id).await.unwrap(), None);
        let Outcome::Done { audit_event_id, .. } = deleted else { panic!("it waits") };
        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert_eq!(read(cx.db.read(), &id).await.unwrap(), Some(first.clone()));

        for missing in [ChangeCiRunner::delete("cir_x"), ChangeCiRunner::update("cir_x", more)] {
            let error = run(&cx, &team.owner, missing).await.unwrap_err();
            assert_eq!(error.code(), "not_found");
        }
    })
    .await;
}

#[tokio::test]
async fn only_the_first_teams_owner_may_and_an_ai_has_to_wait() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let first = setup(&connection(&cx, &team.id, "github").await);
        for person in [&team.admin, &team.member, &other.owner] {
            let error = run(&cx, person, ChangeCiRunner::create(first.clone())).await.unwrap_err();
            assert!(["forbidden", "not_found"].contains(&error.code()), "{error}");
        }
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let outcome = run(&cx, &ai, ChangeCiRunner::create(first)).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
        assert_eq!(all(cx.db.read()).await.unwrap(), []);
    })
    .await;
}

#[tokio::test]
async fn what_cannot_work_is_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let good = setup(&connection(&cx, &team.id, "github").await);
        let try_with = async |change: &dyn Fn(&mut CiRunnerSetup)| {
            let mut setup = good.clone();
            change(&mut setup);
            refused(run(&cx, &team.owner, ChangeCiRunner::create(setup)).await)
        };
        for repo in ["shop", "acme/", "/shop", "acme/shop/x", "acme/..", "acme/a b", ""] {
            assert!(try_with(&|s| s.repo = repo.into()).await.contains("full name"), "{repo}");
        }
        for label in ["", "a b", "a,b", &"x".repeat(51)] {
            assert!(try_with(&|s| s.label = label.into()).await.contains("up to 50"), "{label}");
        }
        assert!(try_with(&|s| s.label = "Self-Hosted".into()).await.contains("Every runner"));
        for change in [
            (|s| s.at_once = 0) as fn(&mut CiRunnerSetup),
            |s| s.at_once = 11,
            |s| s.memory_mb = 100,
            |s| s.cpu_milli = 0,
        ] {
            assert!(try_with(&change).await.contains("Choose a number"));
        }
        assert!(try_with(&|s| s.server_id = "srv_x".into()).await.contains("server"));
        let gitlab = connection(&cx, &team.id, "gitlab").await;
        assert!(try_with(&|s| s.connection_id = gitlab.clone()).await.contains("GitHub"));
        let foreign = connection(&cx, &other.id, "github").await;
        assert!(try_with(&|s| s.connection_id = foreign.clone()).await.contains("connection"));

        run(&cx, &team.owner, ChangeCiRunner::create(good.clone())).await.unwrap();
        assert!(try_with(&|s| s.repo = "Acme/Shop".into()).await.contains("already has"));
        for label in ["b", "c", "d", "e"] {
            let next = CiRunnerSetup { label: label.into(), ..good.clone() };
            run(&cx, &team.owner, ChangeCiRunner::create(next)).await.unwrap();
        }
        assert!(try_with(&|s| s.label = "f".into()).await.contains("at most 5"));
    })
    .await;
}

#[tokio::test]
async fn using_a_connection_needs_the_right_to_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let first = setup(&connection(&cx, &team.id, "github").await);
        let create = ChangeCiRunner::create(first.clone());
        let id = create.id.clone();
        run(&cx, &team.owner, create.clone()).await.unwrap();

        let member = members::Entity::find().filter(members::Column::UserId.eq(&team.member.id));
        let member = member.one(cx.db.read()).await.unwrap().unwrap();
        let give = async |permissions: &[&str]| {
            let permissions = permissions.iter().map(ToString::to_string).collect();
            let role = CreateRole::new(&team.id, new_id("name"), permissions);
            let role = run(&cx, &team.owner, role).await.unwrap();
            let Outcome::Done { value, .. } = role else { panic!("it waits") };
            let role_id = Some(value.id);
            let change = ChangeMember { role_id, ..ChangeMember::new(&member.id) };
            run(&cx, &team.owner, change).await.unwrap();
        };
        let more = CiRunnerSetup { at_once: 3, ..first.clone() };
        let other_repo = CiRunnerSetup { repo: "acme/secret".into(), ..first.clone() };
        let new = CiRunnerSetup { label: "second".into(), ..first };
        give(&[PERMISSION]).await;
        for refused in
            [ChangeCiRunner::update(&id, other_repo), ChangeCiRunner::create(new.clone())]
        {
            let error = run(&cx, &team.member, refused).await.unwrap_err();
            assert_eq!(error.code(), "forbidden", "{error}");
        }
        // What already runs may be changed without it.
        run(&cx, &team.member, ChangeCiRunner::update(&id, more)).await.unwrap();
        give(&[PERMISSION, "connections.read"]).await;
        run(&cx, &team.member, ChangeCiRunner::create(new)).await.unwrap();
        run(&cx, &team.member, ChangeCiRunner::delete(&id)).await.unwrap();
    })
    .await;
}
