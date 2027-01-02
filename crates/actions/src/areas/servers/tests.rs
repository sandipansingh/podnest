//! Adding, changing and removing servers.

use crate::{
    Action, Actor, ActorKind, Cx, LOCAL_SERVER, Outcome,
    areas::servers::{
        AddServer, ChangeServerKey, CheckServer, Credentials, DeleteServer, KeyStep, OFFLINE,
        ONLINE, RestoreServer, SaveHostKey, SaveKeyStep, ServerRef, Tried, TrustNewKey,
        UpdateServer, WAITING, check_place, fingerprint,
    },
    preview, run,
    testing::Team,
    undo,
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::{audit_events, jobs, servers},
    kinds::{JobKind, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryFilter,
    },
    testing::both,
};

const HOST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
const OTHER_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFAYLUcNqSMBnXFei+Kktn7GzJptfZCnjplp3J3goZn4";

fn new(team: Option<&str>, host: &str) -> AddServer {
    AddServer::new(team.map(str::to_owned), "Second", host, 22, "root", None).unwrap()
}

/// The result and the ID of its record.
fn done<T>(result: Result<Outcome<T>>) -> (T, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn add(cx: &Cx, by: &Actor, team: Option<&str>, host: &str) -> String {
    let (ServerRef { id }, _) = done(run(cx, by, new(team, host)).await);
    id
}

async fn row(cx: &Cx, id: &str) -> servers::Model {
    servers::Entity::find_by_id(id).one(cx.db.read()).await.unwrap().unwrap()
}

async fn set_status(cx: &Cx, id: &str, status: &str) {
    let tx = cx.db.begin_write().await.unwrap();
    let mut server = row(cx, id).await.into_active_model();
    server.status = Set(status.into());
    server.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// The person confirms the key by its fingerprint.
fn trust(id: &str, key: &str) -> TrustNewKey {
    TrustNewKey { id: id.into(), fingerprint: fingerprint(key).unwrap() }
}

fn edit(id: &str) -> UpdateServer {
    UpdateServer { id: id.into(), ..Default::default() }
}

#[tokio::test]
async fn a_new_server_gets_its_own_key() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = add(&cx, &team.owner, None, "203.0.113.7").await;
        let server = row(&cx, &id).await;
        assert_eq!(
            (server.status.as_str(), server.port, server.team_id.as_deref()),
            (WAITING, Some(22), None)
        );
        let credentials = Credentials::open(&cx.secrets, &server).unwrap();
        assert!(
            credentials.public_key.starts_with("ssh-ed25519 AAAA")
                && credentials.public_key.ends_with(" podnest")
        );
        assert!(credentials.private_key.expose().contains("OPENSSH PRIVATE KEY"));
        assert_eq!(credentials.host_key, None);
        // The same key signs in whether Podnest made it or a person pasted it.
        let pasted = Credentials::from_private_key(&credentials.private_key).unwrap();
        assert_eq!(pasted.public_key, credentials.public_key);

        let other = add(&cx, &team.owner, None, "203.0.113.8").await;
        let other = Credentials::open(&cx.secrets, &row(&cx, &other).await).unwrap();
        assert_ne!(other.public_key, credentials.public_key);
        // Nothing private reaches the audit log.
        for event in audit_events::Entity::find().all(cx.db.read()).await.unwrap() {
            assert!(!format!("{event:?}").contains("PRIVATE KEY"));
        }
    })
    .await;
}

#[tokio::test]
async fn wrong_input_is_explained() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        for host in
            ["", "a b", "root@x.com", "http://x.com", "-oProxyCommand=x", "x.com:22", "a..b"]
        {
            let result = run(&cx, &team.owner, new(None, host)).await;
            assert!(
                matches!(result, Err(Error::Invalid { field, .. }) if field == "host"),
                "{host}"
            );
        }
        for user in ["", "a b", "-x", "a;id", "$(id)"] {
            let mut action = new(None, "x.com");
            action.username = user.into();
            let result = run(&cx, &team.owner, action).await;
            assert!(
                matches!(result, Err(Error::Invalid { field, .. }) if field == "username"),
                "{user}"
            );
        }
        for port in [0, -1, 65536] {
            let mut action = new(None, "x.com");
            action.port = port;
            assert_eq!(run(&cx, &team.owner, action).await.unwrap_err().code(), "invalid");
        }
        let wrong_key =
            AddServer::new(None, "x", "x.com", 22, "root", Some(Secret::from("hunter2")));
        let error = wrong_key.err().unwrap();
        assert!(error.code() == "invalid" && !error.to_string().contains("hunter2"));
        for host in ["x.com", "10.0.0.5", "2001:db8::1", "my-server"] {
            preview(&cx, &team.owner, new(None, host)).await.unwrap();
        }

        add(&cx, &team.owner, None, "x.com").await;
        assert_eq!(run(&cx, &team.owner, new(None, "X.com")).await.unwrap_err().code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn only_the_first_team_manages_shared_servers() {
    both(|db| async move {
        let (cx, first) = Team::new(db).await;
        let second = Team::add(&cx, "second").await;
        let shared = add(&cx, &first.owner, None, "a.com").await;
        let own = add(&cx, &second.owner, Some(&second.id), "b.com").await;

        for actor in [&second.owner, &first.admin, &first.member] {
            assert!(run(&cx, actor, new(None, "c.com")).await.is_err());
            for id in [shared.as_str(), LOCAL_SERVER] {
                let rename = UpdateServer { name: Some("mine".into()), ..edit(id) };
                assert!(run(&cx, actor, rename).await.is_err());
                assert!(run(&cx, actor, CheckServer { id: id.into() }).await.is_err());
                assert!(run(&cx, actor, DeleteServer { id: id.into() }).await.is_err());
                assert!(run(&cx, actor, trust(id, HOST_KEY)).await.is_err());
            }
        }
        assert!(run(&cx, &first.owner, DeleteServer { id: own.clone() }).await.is_err());
        done(run(&cx, &second.owner, DeleteServer { id: own }).await);
        done(run(&cx, &first.owner, DeleteServer { id: shared }).await);
    })
    .await;
}

#[tokio::test]
async fn another_address_is_another_machine() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = add(&cx, &team.owner, None, "a.com").await;
        let engine = Actor::system("engine");
        let save = |key: &str| SaveHostKey { id: id.clone(), host_key: key.into() };
        assert_eq!(run(&cx, &engine, save("nonsense")).await.unwrap_err().code(), "invalid");
        done(run(&cx, &engine, save(HOST_KEY)).await);
        let host_key =
            async || Credentials::open(&cx.secrets, &row(&cx, &id).await).unwrap().host_key;
        assert_eq!(host_key().await.as_deref(), Some(HOST_KEY));
        // Only a person may accept another key.
        assert_eq!(run(&cx, &engine, save(OTHER_KEY)).await.unwrap_err().code(), "conflict");
        assert_eq!(host_key().await.as_deref(), Some(HOST_KEY));

        set_status(&cx, &id, ONLINE).await;
        let rename =
            UpdateServer { name: Some("New".into()), builds_at_once: Some(3), ..edit(&id) };
        done(run(&cx, &team.owner, rename).await);
        assert_eq!(
            (row(&cx, &id).await.status.as_str(), host_key().await.is_some()),
            (ONLINE, true)
        );

        let (_, event) = done(
            run(&cx, &team.owner, UpdateServer { host: Some("b.com".into()), ..edit(&id) }).await,
        );
        assert_eq!((row(&cx, &id).await.status.as_str(), host_key().await), (WAITING, None));
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(row(&cx, &id).await.host.as_deref(), Some("a.com"));

        done(run(&cx, &engine, save(HOST_KEY)).await);
        set_status(&cx, &id, OFFLINE).await;
        let typo = TrustNewKey { id: id.clone(), fingerprint: "SHA256:abc".into() };
        assert_eq!(run(&cx, &team.owner, typo).await.unwrap_err().code(), "invalid");
        let other = OTHER_KEY;
        let change = preview(&cx, &team.owner, trust(&id, other)).await.unwrap();
        assert_eq!(change.after["fingerprint"], fingerprint(other).unwrap());
        done(run(&cx, &team.owner, trust(&id, other)).await);
        assert_eq!((row(&cx, &id).await.status.as_str(), host_key().await), (WAITING, None));
        // Any other key than the confirmed one is still refused.
        assert_eq!(run(&cx, &engine, save(HOST_KEY)).await.unwrap_err().code(), "conflict");
        done(run(&cx, &engine, save(other)).await);
        assert_eq!(host_key().await.as_deref(), Some(other));
    })
    .await;
}

#[tokio::test]
async fn the_local_server_stays() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let local = || LOCAL_SERVER.to_owned();
        let error = run(&cx, &team.owner, DeleteServer { id: local() }).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        let moved = UpdateServer { host: Some("a.com".into()), ..edit(LOCAL_SERVER) };
        assert_eq!(run(&cx, &team.owner, moved).await.unwrap_err().code(), "invalid");
        assert_eq!(
            run(&cx, &team.owner, trust(LOCAL_SERVER, HOST_KEY)).await.unwrap_err().code(),
            "conflict"
        );
        for roles in [vec![], vec!["cook".to_owned()]] {
            let wrong = UpdateServer { roles: Some(roles), ..edit(LOCAL_SERVER) };
            assert_eq!(run(&cx, &team.owner, wrong).await.unwrap_err().code(), "invalid");
        }
        for count in [0, 101] {
            let wrong = UpdateServer { builds_at_once: Some(count), ..edit(LOCAL_SERVER) };
            assert_eq!(run(&cx, &team.owner, wrong).await.unwrap_err().code(), "invalid");
        }
        for limit in [0, 255, 1_048_577] {
            let wrong = UpdateServer { build_memory_mb: Some(Some(limit)), ..edit(LOCAL_SERVER) };
            assert_eq!(run(&cx, &team.owner, wrong).await.unwrap_err().code(), "invalid");
            let wrong = UpdateServer { build_minutes: Some(Some(limit)), ..edit(LOCAL_SERVER) };
            assert_eq!(run(&cx, &team.owner, wrong).await.is_ok(), limit == 255);
        }
        let limits = async || {
            let row = row(&cx, LOCAL_SERVER).await;
            (row.build_memory_mb, row.build_minutes)
        };
        let more = UpdateServer {
            build_memory_mb: Some(Some(3000)),
            build_minutes: Some(None),
            ..edit(LOCAL_SERVER)
        };
        let (_, event) = done(run(&cx, &team.owner, more).await);
        assert_eq!(limits().await, (Some(3000), None));
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(limits().await, (None, Some(255)));
        let fine = UpdateServer { roles: Some(vec!["run".into()]), ..edit(LOCAL_SERVER) };
        done(run(&cx, &team.owner, fine).await);
        assert_eq!(row(&cx, LOCAL_SERVER).await.roles.0, serde_json::json!(["run"]));
    })
    .await;
}

#[tokio::test]
async fn a_build_server_gets_no_new_services() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = add(&cx, &team.owner, Some(&team.id), "a.com").await;
        let place = async |team: &str| check_place(Some(row(&cx, &id).await), team).map(|it| it.id);
        assert_eq!(place(&team.id).await.unwrap(), id);
        assert_eq!(place("team_other").await.unwrap_err().code(), "not_found");
        let builds = UpdateServer { roles: Some(vec!["build".into()]), ..edit(&id) };
        done(run(&cx, &team.owner, builds).await);
        let error = place(&team.id).await.unwrap_err().to_string();
        assert!(error.contains("only builds apps"), "{error}");
        assert_eq!(check_place(None, &team.id).unwrap_err().code(), "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_server_with_services_is_not_deleted() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = add(&cx, &team.owner, None, "a.com").await;
        let tx = cx.db.begin_write().await.unwrap();
        tx.execute_unprepared(&format!(
            "INSERT INTO projects (id, team_id, name, slug) VALUES ('prj_1', '{}', 'p', 'p');
             INSERT INTO environments (id, project_id, name, kind) VALUES ('env_1', 'prj_1', 'e', 'production');
             INSERT INTO services (id, environment_id, server_id, kind, name, slug) VALUES ('svc_1', 'env_1', '{id}', 'app', 's', 's');",
            team.id
        ))
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let error = run(&cx, &team.owner, DeleteServer { id: id.clone() }).await.unwrap_err();
        assert!(error.code() == "conflict" && error.public_message().contains("1 service"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_deleted_server_comes_back_with_its_key() {
    both(|db| async move {
        // The bin finds what can come back by this name.
        assert_eq!(RestoreServer::NAME, "servers.restore");
        let (cx, team) = Team::new(db).await;
        let id = add(&cx, &team.owner, None, "a.com").await;
        let before = Credentials::open(&cx.secrets, &row(&cx, &id).await).unwrap().public_key;
        let (_, event) = done(run(&cx, &team.owner, DeleteServer { id: id.clone() }).await);
        assert!(servers::Entity::find_by_id(&id).one(cx.db.read()).await.unwrap().is_none());
        undo(&cx, &team.owner, &event).await.unwrap();
        let after = Credentials::open(&cx.secrets, &row(&cx, &id).await).unwrap().public_key;
        assert_eq!(before, after);
    })
    .await;
}

#[tokio::test]
async fn a_check_is_one_job_even_when_asked_twice() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = add(&cx, &team.owner, None, "a.com").await;
        for _ in 0..2 {
            done(run(&cx, &team.owner, CheckServer { id: id.clone() }).await);
        }
        let waiting = jobs::Entity::find()
            .filter(jobs::Column::ServerId.eq(&id))
            .filter(jobs::Column::Kind.eq(JobKind::Check))
            .filter(jobs::Column::State.eq(JobState::Waiting));
        assert_eq!(waiting.count(cx.db.read()).await.unwrap(), 1);
    })
    .await;
}

/// An AI that was tricked must not bring a stranger's machine in.
#[tokio::test]
async fn an_ai_needs_a_persons_yes_for_every_change() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = add(&cx, &team.owner, None, "a.com").await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let waits = |outcome: Outcome<ServerRef>| {
            assert!(matches!(outcome, Outcome::Waiting { .. }), "it was done without a person");
        };
        waits(run(&cx, &ai, new(Some(&team.id), "b.com")).await.unwrap());
        waits(run(&cx, &ai, UpdateServer { name: Some("x".into()), ..edit(&id) }).await.unwrap());
        waits(run(&cx, &ai, trust(&id, OTHER_KEY)).await.unwrap());
        waits(run(&cx, &ai, CheckServer { id: id.clone() }).await.unwrap());
        waits(run(&cx, &ai, DeleteServer { id }).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_change_of_the_key_waits_for_the_check_and_shows_no_secret() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = add(&cx, &team.owner, None, "a.com").await;
        let change = |key| ChangeServerKey::new(&id, key, true).unwrap();
        let early = run(&cx, &team.owner, change(None)).await.unwrap_err();
        assert!(early.public_message().contains("Check it first"), "{early}");

        let host_key = Credentials::generate().unwrap().public_key;
        done(run(&cx, &team.owner, SaveHostKey { id: id.clone(), host_key }).await);
        set_status(&cx, &id, ONLINE).await;
        let open = async || Credentials::open(&cx.secrets, &row(&cx, &id).await).unwrap();
        let first = open().await;
        let same = run(&cx, &team.owner, change(Some(first.private_key.clone()))).await;
        assert!(same.unwrap_err().public_message().contains("already uses"));
        assert!(run(&cx, &team.member, change(None)).await.is_err());

        let shown = preview(&cx, &team.owner, change(None)).await.unwrap();
        assert!(shown.after["key"].as_str().unwrap().starts_with("SHA256:"), "{shown:?}");
        assert!(!format!("{shown:?}").contains("PRIVATE"), "{shown:?}");
        done(run(&cx, &team.owner, change(None)).await);
        let now = open().await;
        assert_eq!(now.public_key, first.public_key, "it was not tried yet");
        let next = now.next.unwrap().public_key;

        // A key that nobody waits for any more.
        let step = |step, public_key: &String| SaveKeyStep {
            id: id.clone(),
            step,
            public_key: public_key.clone(),
            tried: Some(Tried {
                host: "a.com".into(),
                port: 22,
                username: "root".into(),
                host_key: first.host_key.clone().unwrap(),
            }),
        };
        let engine = Actor::system("engine");
        run(&cx, &engine, step(KeyStep::Use, &first.public_key)).await.unwrap_err();
        // It signed in at another address than the one that is there now.
        let mut elsewhere = step(KeyStep::Use, &next);
        elsewhere.tried.as_mut().unwrap().host = "b.com".into();
        run(&cx, &engine, elsewhere).await.unwrap_err();
        done(run(&cx, &engine, step(KeyStep::Use, &next)).await);
        let now = open().await;
        assert_eq!(now.public_key, next);
        // Its private half is needed to see that it no longer opens the server.
        assert_eq!(now.retired.len(), 1);
        assert_eq!(now.retired[0].public_key, first.public_key);
        assert_eq!(now.retired[0].private_key.expose(), first.private_key.expose());
        assert_eq!(now.host_key, first.host_key);
        done(run(&cx, &engine, step(KeyStep::Removed, &first.public_key)).await);
        assert!(open().await.retired.is_empty());
    })
    .await;
}

fn through(via_id: &str, host: &str) -> AddServer {
    AddServer { via_id: Some(via_id.into()), ..new(None, host) }
}

#[tokio::test]
async fn a_server_is_reached_through_another_one_of_its_team() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let door = add(&cx, &team.owner, None, "203.0.113.7").await;
        let theirs = add(&cx, &other.owner, Some(&other.id), "203.0.113.8").await;
        let refused = async |action| match run(&cx, &team.owner, action).await {
            Err(Error::Invalid { field, message }) if field == "via_id" => message,
            other => panic!("{:?}", other.map(drop)),
        };
        // A stranger's server, one that does not exist, and the one Podnest runs on.
        assert_eq!(
            refused(through(&theirs, "10.0.0.2")).await,
            refused(through("srv_no", "10.0.0.2")).await
        );
        assert!(refused(through(LOCAL_SERVER, "10.0.0.2")).await.contains("anyway"));

        // There, this is the server in between itself.
        for own in ["127.0.0.1", "127.9.9.9", "::1", "::ffff:127.0.0.1", "0.0.0.0", "LocalHost"] {
            let error = run(&cx, &team.owner, through(&door, own)).await.map(drop).unwrap_err();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "host"), "{own}");
        }

        let (ServerRef { id: behind }, _) =
            done(run(&cx, &team.owner, through(&door, "10.0.0.2")).await);
        assert_eq!(row(&cx, &behind).await.via_id.as_deref(), Some(&*door));
        assert!(refused(through(&behind, "10.0.0.3")).await.contains("directly"));
        // The same address is another machine elsewhere, but not behind the same server.
        assert!(run(&cx, &team.owner, through(&door, "10.0.0.2")).await.is_err());
        let direct = add(&cx, &team.owner, None, "10.0.0.2").await;

        let own = UpdateServer { host: Some("localhost".into()), ..edit(&behind) };
        assert!(run(&cx, &team.owner, own).await.is_err());

        let change = async |id: &str, via_id: &str| {
            run(&cx, &team.owner, UpdateServer { via_id: Some(via_id.into()), ..edit(id) }).await
        };
        for (id, via_id) in [(&door, &door), (&door, &direct), (&direct, &door), (&direct, &theirs)]
        {
            assert!(change(id, via_id).await.is_err(), "{id} through {via_id}");
        }
        let why = run(&cx, &team.owner, DeleteServer { id: door.clone() }).await.map(drop);
        assert!(why.unwrap_err().public_message().contains("Second through this server"));

        // The way changes, but it must still be the same machine.
        let host_key = Credentials::generate().unwrap().public_key;
        done(
            run(&cx, &team.owner, SaveHostKey { id: behind.clone(), host_key: host_key.clone() })
                .await,
        );
        set_status(&cx, &behind, ONLINE).await;
        done(run(&cx, &team.owner, DeleteServer { id: direct }).await);
        let (_, event) = done(change(&behind, "").await);
        let now = row(&cx, &behind).await;
        assert_eq!((now.via_id.as_deref(), &*now.status), (None, WAITING));
        assert_eq!(Credentials::open(&cx.secrets, &now).unwrap().host_key, Some(host_key));
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(row(&cx, &behind).await.via_id.as_deref(), Some(&*door));

        // It comes back the way it was, but not once that way is gone.
        let (_, event) = done(run(&cx, &team.owner, DeleteServer { id: behind.clone() }).await);
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(row(&cx, &behind).await.via_id.as_deref(), Some(&*door));
        let (_, event) = done(run(&cx, &team.owner, DeleteServer { id: behind }).await);
        done(run(&cx, &team.owner, DeleteServer { id: door }).await);
        assert!(undo(&cx, &team.owner, &event).await.is_err());
    })
    .await;
}
