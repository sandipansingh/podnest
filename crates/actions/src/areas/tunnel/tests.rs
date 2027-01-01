use super::{Login, OpenWhenAway, SwitchTunnelOff, SwitchTunnelOn, opens_when_away};
use crate::{Cx, LOCAL_SERVER, Outcome, preview, run, testing::Team, undo};
use podnest_db::{
    entities::{audit_events, jobs, settings, undo_steps},
    sea_orm::EntityTrait,
    testing::both,
};

/// `{"a":"account","t":"tunnel","s":"c2VjcmV0"}`
const TOKEN: &str = "eyJhIjoiYWNjb3VudCIsInQiOiJ0dW5uZWwiLCJzIjoiYzJWamNtVjAifQ==";

fn on(login: Login) -> SwitchTunnelOn {
    SwitchTunnelOn::new(LOCAL_SERVER, login)
}

fn off() -> SwitchTunnelOff {
    SwitchTunnelOff { server_id: LOCAL_SERVER.into() }
}

fn account(api_token: &str) -> Login {
    Login::Account { api_token: api_token.into() }
}

fn event<T>(outcome: Outcome<T>) -> String {
    match outcome {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// The secret the engine would use, or nothing if the tunnel should be off.
async fn wanted(cx: &Cx) -> Option<String> {
    let login = super::wanted(cx).await.unwrap()?;
    Some(match login {
        Login::Account { api_token } => api_token.expose().to_owned(),
        Login::Tunnel { token } => token.expose().to_owned(),
    })
}

#[tokio::test]
async fn the_tunnel_is_switched_on_changed_and_off() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        assert_eq!(wanted(&cx).await, None);
        run(&cx, &team.owner, on(account("hunter2"))).await.unwrap();
        assert_eq!(wanted(&cx).await.unwrap(), "hunter2");
        let pasted = format!("sudo cloudflared service install {TOKEN}");
        run(&cx, &team.owner, on(Login::Tunnel { token: pasted.into() })).await.unwrap();
        assert_eq!(wanted(&cx).await.unwrap(), TOKEN);
        run(&cx, &team.owner, off()).await.unwrap();
        assert_eq!(wanted(&cx).await, None);
        let error = run(&cx, &team.owner, off()).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn engine_gets_to_know_each_switch_at_once() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        run(&cx, &team.owner, on(account("hunter2"))).await.unwrap();
        run(&cx, &team.owner, off()).await.unwrap();
        let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        assert_eq!(jobs.len(), 2);
        for job in jobs {
            assert_eq!(job.payload.0, serde_json::json!({ "handler": "tunnel" }));
            assert_eq!((&*job.server_id, job.group_key.as_deref()), (LOCAL_SERVER, Some("tunnel")));
        }
    })
    .await;
}

#[tokio::test]
async fn each_switch_can_be_undone() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let first = event(run(&cx, &team.owner, on(account("one"))).await.unwrap());
        let second = event(run(&cx, &team.owner, on(account("two"))).await.unwrap());
        undo(&cx, &team.owner, &second).await.unwrap();
        assert_eq!(wanted(&cx).await.unwrap(), "one");
        let third = event(run(&cx, &team.owner, off()).await.unwrap());
        undo(&cx, &team.owner, &third).await.unwrap();
        assert_eq!(wanted(&cx).await.unwrap(), "one");
        undo(&cx, &team.owner, &first).await.unwrap();
        assert_eq!(wanted(&cx).await, None);
    })
    .await;
}

#[tokio::test]
async fn undo_does_not_put_an_old_token_over_a_newer_one() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        run(&cx, &team.owner, on(account("one"))).await.unwrap();
        let second = event(run(&cx, &team.owner, on(account("two"))).await.unwrap());
        let third = event(run(&cx, &team.owner, on(account("three"))).await.unwrap());
        let error = undo(&cx, &team.owner, &second).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        assert_eq!(wanted(&cx).await.unwrap(), "three");
        // From the newest to the oldest, all of them can go.
        undo(&cx, &team.owner, &third).await.unwrap();
        undo(&cx, &team.owner, &second).await.unwrap();
        assert_eq!(wanted(&cx).await.unwrap(), "one");
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_the_install_may_switch_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        for (person, code) in
            [(&team.admin, "forbidden"), (&team.member, "forbidden"), (&other.owner, "not_found")]
        {
            let error = run(&cx, person, on(account("hunter2"))).await.unwrap_err();
            assert_eq!(error.code(), code);
        }
        run(&cx, &team.owner, on(account("hunter2"))).await.unwrap();
        assert_eq!(run(&cx, &other.owner, off()).await.unwrap_err().code(), "not_found");
        assert!(wanted(&cx).await.is_some());
    })
    .await;
}

#[tokio::test]
async fn direct_visits_are_forbidden_until_the_owner_allows_them() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let allow = |allowed| OpenWhenAway { server_id: LOCAL_SERVER.into(), allowed };
        assert!(!opens_when_away(cx.db.read()).await.unwrap());
        // Switching the tunnel leaves the choice alone.
        run(&cx, &team.owner, on(account("one"))).await.unwrap();
        assert!(!opens_when_away(cx.db.read()).await.unwrap());
        let error = run(&cx, &team.admin, allow(true)).await.unwrap_err();
        assert_eq!(error.code(), "forbidden");

        let allowed = event(run(&cx, &team.owner, allow(true)).await.unwrap());
        assert!(opens_when_away(cx.db.read()).await.unwrap());
        assert_eq!(jobs::Entity::find().all(cx.db.read()).await.unwrap().len(), 2);
        undo(&cx, &team.owner, &allowed).await.unwrap();
        assert!(!opens_when_away(cx.db.read()).await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn wrong_input_is_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        for login in [account(" "), Login::Tunnel { token: "hunter2".into() }] {
            let error = run(&cx, &team.owner, on(login)).await.unwrap_err();
            assert_eq!(error.code(), "invalid");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
        let elsewhere = SwitchTunnelOn::new("srv_none", account("x"));
        assert_eq!(run(&cx, &team.owner, elsewhere).await.unwrap_err().code(), "not_found");
        assert_eq!(wanted(&cx).await, None);
    })
    .await;
}

#[tokio::test]
async fn no_token_is_readable_in_the_database() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let change = preview(&cx, &team.owner, on(account("hunter2"))).await.unwrap();
        assert!(!change.warnings.is_empty());
        run(&cx, &team.owner, on(account("hunter2"))).await.unwrap();
        // Its undo step holds the token too.
        run(&cx, &team.owner, off()).await.unwrap();
        run(&cx, &team.owner, on(account("hunter2"))).await.unwrap();
        let db = cx.db.read();
        let settings = settings::Entity::find().all(db).await.unwrap();
        let sealed = settings.iter().filter_map(|row| Some(row.value_sealed.as_ref()?.as_str()));
        let steps = undo_steps::Entity::find().all(db).await.unwrap();
        let steps = steps.iter().filter_map(|row| Some(row.args_sealed.as_ref()?.as_str()));
        let text = format!(
            "{change:?} {:?} {:?} {:?}",
            audit_events::Entity::find().all(db).await.unwrap(),
            (&settings, sealed.collect::<Vec<_>>()),
            steps.collect::<Vec<_>>(),
        );
        assert!(text.contains("tunnel.switch_on"));
        assert!(!text.contains("hunter2"), "{text}");
    })
    .await;
}
