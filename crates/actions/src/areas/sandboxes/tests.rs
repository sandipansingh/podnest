use podnest_core::{Error, Result};
use podnest_db::{
    entities::{audit_events, jobs, sandbox_runs, servers},
    kinds::{SandboxRunKind, SandboxState, ServerKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::json;

use super::{
    ChangeSandboxRules, CreateSandbox, RunInSandbox, SandboxRules, SandboxSpec, StopSandbox, Work,
    find,
};
use crate::{Action, Actor, Cx, Outcome, Risk, run, testing::Team, undo};

fn done<T>(result: Result<Outcome<T>>) -> (T, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn code<T>(result: Result<Outcome<T>>) -> String {
    match result {
        Err(Error::Invalid { field, .. }) => field.to_string(),
        Err(error) => error.code().to_owned(),
        Ok(_) => panic!("it was allowed"),
    }
}

async fn turn_on(cx: &Cx, owner: &Actor, edit: impl FnOnce(&mut SandboxRules)) -> String {
    let mut rules = SandboxRules { enabled: true, ..Default::default() };
    edit(&mut rules);
    done(run(cx, owner, ChangeSandboxRules { rules }).await).1
}

fn command(text: &str) -> Work {
    Work::Command { command: text.to_owned(), seconds: 30 }
}

#[tokio::test]
async fn they_are_off_until_the_owner_of_the_install_turns_them_on() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let new = || CreateSandbox::new(&team.id, SandboxSpec::default());
        assert_eq!(code(run(&cx, &team.owner, new()).await), "conflict");
        let on =
            || ChangeSandboxRules { rules: SandboxRules { enabled: true, ..Default::default() } };
        for who in [&team.admin, &team.member, &other.owner] {
            assert!(run(&cx, who, on()).await.is_err());
        }
        let event = turn_on(&cx, &team.owner, |_| {}).await;
        let (made, _) = done(run(&cx, &team.owner, new()).await);
        // Undo turns them off again, and that ends all of them.
        undo(&cx, &team.owner, &event).await.unwrap();
        let row = find(cx.db.read(), &made.id).await.unwrap();
        assert_eq!(row.state, SandboxState::Ending);
        assert_eq!(code(run(&cx, &team.owner, new()).await), "conflict");
    })
    .await;
}

#[tokio::test]
async fn the_number_of_sandboxes_is_limited() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let third = Team::add(&cx, "third").await;
        turn_on(&cx, &team.owner, |rules| (rules.per_team, rules.at_once) = (2, 3)).await;
        let new = |team: &Team| CreateSandbox::new(&team.id, SandboxSpec::default());
        done(run(&cx, &team.owner, new(&team)).await);
        let (second, _) = done(run(&cx, &team.owner, new(&team)).await);
        assert_eq!(code(run(&cx, &team.owner, new(&team)).await), "conflict");
        done(run(&cx, &other.owner, new(&other)).await);
        assert_eq!(code(run(&cx, &third.owner, new(&third)).await), "conflict");
        // A stopped one keeps its place until engine has removed the container.
        done(run(&cx, &team.owner, StopSandbox { id: second.id }).await);
        assert_eq!(code(run(&cx, &team.owner, new(&team)).await), "conflict");
    })
    .await;
}

#[tokio::test]
async fn only_the_own_team_with_the_permission_gets_in() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        turn_on(&cx, &team.owner, |_| {}).await;
        let new = || CreateSandbox::new(&team.id, SandboxSpec::default());
        assert_eq!(code(run(&cx, &team.member, new()).await), "forbidden");
        assert_eq!(code(run(&cx, &other.owner, new()).await), "not_found");
        let (made, _) = done(run(&cx, &team.owner, new()).await);
        let ls = || RunInSandbox::new(&made.id, command("ls"));
        assert_eq!(code(run(&cx, &team.member, ls()).await), "forbidden");
        assert_eq!(code(run(&cx, &other.owner, ls()).await), "not_found");
        let stop = || StopSandbox { id: made.id.clone() };
        assert_eq!(code(run(&cx, &team.member, stop()).await), "forbidden");
        assert_eq!(code(run(&cx, &other.owner, stop()).await), "not_found");
        done(run(&cx, &team.owner, ls()).await);
        done(run(&cx, &team.owner, stop()).await);
        assert_eq!(code(run(&cx, &team.owner, ls()).await), "conflict");
        assert_eq!(code(run(&cx, &team.owner, stop()).await), "conflict");
    })
    .await;
}

#[test]
fn an_ai_needs_a_person_only_for_internet() {
    let new = |internet| {
        CreateSandbox::new("team", SandboxSpec { internet, ..Default::default() }).risk()
    };
    assert_eq!((new(false), new(true)), (Risk::Safe, Risk::Risky));
    assert_eq!(RunInSandbox::new("sbx", command("ls")).risk(), Risk::Safe);
}

#[tokio::test]
async fn wrong_wishes_are_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        for (field, edit) in [
            ("images", (|r| r.images.clear()) as fn(&mut SandboxRules)),
            ("images", |r| r.images = vec!["a b".into()]),
            ("per_team", |r| r.per_team = 0),
            ("at_once", |r| r.at_once = 51),
            ("server_id", |r| r.server_id = "srv_none".into()),
        ] {
            let mut rules = SandboxRules::default();
            edit(&mut rules);
            let result = run(&cx, &team.owner, ChangeSandboxRules { rules }).await;
            assert_eq!(code(result), field);
        }
        turn_on(&cx, &team.owner, |_| {}).await;
        for (field, edit) in [
            ("image", (|s| s.image = Some("evil:1".into())) as fn(&mut SandboxSpec)),
            ("memory_mb", |s| s.memory_mb = 4096),
            ("minutes", |s| s.minutes = 61),
            ("minutes", |s| s.minutes = 0),
        ] {
            let mut spec = SandboxSpec::default();
            edit(&mut spec);
            let result = run(&cx, &team.owner, CreateSandbox::new(&team.id, spec)).await;
            assert_eq!(code(result), field);
        }
        let new = CreateSandbox::new(&team.id, SandboxSpec::default());
        let (made, _) = done(run(&cx, &team.owner, new).await);
        for (field, work) in [
            ("command", command(" ")),
            ("command", command("a\0")),
            ("command", command(&"a".repeat(10_001))),
            ("seconds", Work::Command { command: "ls".into(), seconds: 601 }),
            ("path", Work::Read { path: String::new() }),
            ("path", Work::Read { path: "/tmp/".into() }),
            ("path", Work::Read { path: "a\0".into() }),
            ("content", Work::Write { path: "a".into(), content: "?".into() }),
            ("content", Work::write("a", &vec![0; 1024 * 1024 + 1])),
        ] {
            let result = run(&cx, &team.owner, RunInSandbox::new(&made.id, work)).await;
            assert_eq!(code(result), field);
        }
        // Not without end: each can hold a file.
        for _ in 0..10 {
            done(run(&cx, &team.owner, RunInSandbox::new(&made.id, command("ls"))).await);
        }
        let more = RunInSandbox::new(&made.id, command("ls"));
        assert_eq!(code(run(&cx, &team.owner, more).await), "conflict");
    })
    .await;
}

#[tokio::test]
async fn they_never_run_on_the_server_of_another_team() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let give = async |server: &str, team: &Team| {
            let tx = cx.db.begin_write().await.unwrap();
            let row = servers::ActiveModel {
                id: Set(server.to_owned()),
                team_id: Set(Some(team.id.clone())),
                ..Default::default()
            };
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        let tx = cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("srv_two".into()),
            team_id: Set(Some(other.id.clone())),
            name: Set("two".into()),
            kind: Set(ServerKind::Ssh),
            roles: Set(Json(json!([]))),
            builds_at_once: Set(1),
            status: Set("ready".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let rules =
            || SandboxRules { enabled: true, server_id: "srv_two".into(), ..Default::default() };
        let change = || ChangeSandboxRules { rules: rules() };
        assert_eq!(code(run(&cx, &team.owner, change()).await), "server_id");
        give("srv_two", &team).await;
        done(run(&cx, &team.owner, change()).await);
        let new = || CreateSandbox::new(&team.id, SandboxSpec::default());
        done(run(&cx, &team.owner, new()).await);
        // It changed hands after it was chosen.
        give("srv_two", &other).await;
        assert_eq!(code(run(&cx, &team.owner, new()).await), "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_file_is_kept_out_of_the_audit_log_and_the_job() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        turn_on(&cx, &team.owner, |_| {}).await;
        let new = CreateSandbox::new(&team.id, SandboxSpec::default());
        let (made, _) = done(run(&cx, &team.owner, new).await);
        let write = RunInSandbox::new(&made.id, Work::write("a.txt", b"my words"));
        let content = match &write.work {
            Work::Write { content, .. } => content.clone(),
            _ => unreachable!(),
        };
        let (made, event) = done(run(&cx, &team.owner, write).await);
        let row = sandbox_runs::Entity::find_by_id(&made.id).one(cx.db.read()).await.unwrap();
        let row = row.unwrap();
        assert_eq!((row.kind, &*row.what), (SandboxRunKind::Write, "/workspace/a.txt"));
        assert_eq!(row.input.as_ref(), Some(&content));
        let event = audit_events::Entity::find_by_id(&event).one(cx.db.read()).await.unwrap();
        assert!(!format!("{event:?}").contains(&content));
        let holding = jobs::Entity::find().filter(jobs::Column::Payload.contains(&content));
        assert_eq!(holding.count(cx.db.read()).await.unwrap(), 0);
        assert_eq!(json!(row.kind), "write");
    })
    .await;
}
