use podnest_db::{entities::jobs, testing::both};
use regex::Regex;

use super::*;
use crate::{
    Actor, Outcome,
    areas::outside_sites::{CreateOutsideSite, OutsideSite, Scheme},
    run,
    testing::Team,
    undo,
};

fn set(allow: &[&str], from: Option<&str>) -> SetDashboardAddresses {
    SetDashboardAddresses {
        allow: allow.iter().map(|one| one.to_string()).collect(),
        from: from.map(|from| from.parse().unwrap()),
    }
}

async fn change(cx: &Cx, actor: &Actor, new: SetDashboardAddresses) -> String {
    match run(cx, actor, new).await.unwrap() {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn nobody_locks_themselves_out_and_only_an_owner_of_the_install_decides() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let office = ["203.0.113.0/24", "198.51.100.7"];
        for actor in [&team.admin, &team.member, &other.owner] {
            assert!(run(&cx, actor, set(&office, Some("203.0.113.9"))).await.is_err());
        }
        let error = run(&cx, &team.owner, set(&office, Some("192.0.2.1"))).await.unwrap_err();
        assert!(error.to_string().contains("192.0.2.1"), "{error}");
        assert!(run(&cx, &team.owner, set(&["office"], Some("192.0.2.1"))).await.is_err());
        assert_eq!(rules(cx.db.read()).await.unwrap(), Rules::default());

        let first = change(&cx, &team.owner, set(&office, Some("203.0.113.9"))).await;
        let now = rules(cx.db.read()).await.unwrap();
        assert_eq!(now.allow_ips, office);
        assert!(now.open_paths.is_some());
        let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        assert!(jobs.iter().any(|job| job.payload.0 == json!({ "handler": "routes.apply" })));

        // Fewer addresses can be taken back. More cannot: whoever does it may be at the new one.
        let fewer = change(&cx, &team.owner, set(&office[..1], Some("203.0.113.9"))).await;
        undo(&cx, &team.owner, &fewer).await.unwrap();
        assert_eq!(read(cx.db.read()).await.unwrap(), office);
        let more = ["203.0.113.0/24", "198.51.100.7", "192.0.2.1"];
        let more = change(&cx, &team.owner, set(&more, Some("203.0.113.9"))).await;
        let everyone = change(&cx, &team.owner, set(&[], Some("192.0.2.1"))).await;
        for event in [more, everyone] {
            assert!(undo(&cx, &team.owner, &event).await.is_err());
        }
        assert!(undo(&cx, &team.owner, &first).await.is_err(), "a newer change is in the way");
        change(&cx, &team.owner, set(&office, Some("203.0.113.9"))).await;

        // The server's terminal opens it, whatever is saved.
        for nonsense in [Some(Json(json!("nonsense"))), None] {
            let tx = cx.db.begin_write().await.unwrap();
            let damaged = settings::ActiveModel { value: Set(nonsense), ..Default::default() };
            let rows = settings::Entity::update_many().set(damaged);
            rows.filter(settings::Column::Key.eq(KEY)).exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            let closed = rules(cx.db.read()).await.unwrap();
            assert_eq!(closed.block_ips, Rules::closed().block_ips, "nobody gets in");
        }
        let again = change(&cx, &team.owner, set(&office, Some("203.0.113.9"))).await;
        assert!(undo(&cx, &team.owner, &again).await.is_err(), "it would open to everyone");
        change(&cx, &Actor::system("terminal"), set(&[], None)).await;
        assert_eq!(rules(cx.db.read()).await.unwrap(), Rules::default());
    })
    .await;
}

#[tokio::test]
async fn the_sign_in_is_open_while_a_program_outside_has_a_login_gate() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        change(&cx, &team.owner, set(&["203.0.113.9"], Some("203.0.113.9"))).await;
        let paths = async || rules(cx.db.read()).await.unwrap().open_paths.unwrap();
        assert_eq!(paths().await, open_paths(false));
        for (gate, host) in [(false, "nas.shop.com"), (true, "home.shop.com")] {
            let site = OutsideSite {
                name: "Home".into(),
                host: host.into(),
                scheme: Scheme::Http,
                address: "192.168.1.20".parse().unwrap(),
                port: 8123,
                gate,
            };
            run(&cx, &team.owner, CreateOutsideSite::new(site)).await.unwrap();
            assert_eq!(paths().await, open_paths(gate));
        }
    })
    .await;
}

#[test]
fn a_range_covers_its_own_addresses() {
    let all = ["203.0.113.0/24", "198.51.100.7", "2001:db8::/32", "10.0.0.0/8"].map(String::from);
    for ip in ["203.0.113.255", "198.51.100.7", "2001:db8:1::5", "::ffff:10.9.9.9"] {
        assert!(covers(&all, ip.parse().unwrap()), "{ip}");
    }
    for ip in ["203.0.114.0", "198.51.100.8", "2001:db9::1", "11.0.0.1"] {
        assert!(!covers(&all, ip.parse().unwrap()), "{ip}");
    }
    assert!(covers(&["0.0.0.0/0".into()], "1.2.3.4".parse().unwrap()));
}

#[test]
fn only_what_everyone_needs_stays_open() {
    let open = |sign_in, path: &str| Regex::new(&open_paths(sign_in)).unwrap().is_match(path);
    for path in [
        "/api/v1/hooks/github",
        "/api/v1/hooks/git/con_1",
        "/api/v1/hooks/deploy/a-b_c",
        "/api/v1/hooks/build/dep_1/start",
        "/api/v1/gate/start?ticket=a%20b",
        "/api/v1/system/health",
        "/api/v1/status/page_1",
        "/status/page_1",
        "/assets/index-a1.js",
        "/api/v1/branding/logo?v=1",
    ] {
        assert!(open(false, path), "{path}");
    }
    for path in [
        "//",
        "/projects",
        "/api/v1/me",
        "/api/v1/projects",
        "/api/v1/system/version",
        "/api/v1/status-pages",
        "/api/v1/projects?x=/api/v1/hooks/github",
        "/api/v1/projects/%2e%2e/hooks/github",
        "/api/v1/hooks/..%2fprojects",
        "/api/v1/hooks/",
        "/api/v1/hooks/../projects",
        "/assets/../api/v1/projects",
        "/api/v1/sign-in-providers",
        "/api/v1/sso-connections",
    ] {
        assert!(!open(true, path) && !open(false, path), "{path}");
    }
    for path in [
        "/",
        "/sign-in?next=x",
        "/sign-in/forgot-password",
        "/api/v1/sign-in",
        "/api/v1/sign-in/passkey/start",
        "/api/v1/sso/sso_1/callback?code=x",
    ] {
        assert!(open(true, path) && !open(false, path), "{path}");
    }
}
