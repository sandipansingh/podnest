use podnest_db::{
    Db,
    entities::{environments, jobs, services},
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use serde_json::json;

use super::*;
use crate::{LOCAL_SERVER, Outcome, areas::projects::CreateProject, run, testing::Team, undo};

async fn service(cx: &Cx, team: &Team, kind: ServiceKind) -> String {
    let project = CreateProject::new(&team.id, "Shop");
    let Outcome::Done { value: project, .. } = run(cx, &team.owner, project).await.unwrap() else {
        panic!("it waits for approval");
    };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let id = podnest_core::new_id("svc");
    let tx = cx.db.begin_write().await.unwrap();
    services::Entity::insert(services::ActiveModel {
        id: Set(id.clone()),
        environment_id: Set(environment.id),
        server_id: Set(LOCAL_SERVER.to_owned()),
        kind: Set(kind),
        name: Set("Shop".to_owned()),
        slug: Set(id.clone()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn on(db: &Db, id: &str) -> bool {
    let on = is_on(db.read(), id).await.unwrap();
    assert_eq!(all_on(db.read()).await.unwrap().contains(id), on);
    on
}

fn set(service_id: &str, on: bool) -> SetRequestLogs {
    SetRequestLogs { service_id: service_id.to_owned(), on }
}

async fn applies(db: &Db, id: &str) -> usize {
    let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
    let ours = |job: &&jobs::Model| {
        job.payload.0 == json!({ "handler": "routes.apply", "service_id": id })
    };
    jobs.iter().filter(ours).count()
}

#[tokio::test]
async fn it_is_off_until_an_admin_switches_it_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::App).await;
        assert!(!on(&db, &id).await);
        assert!(run(&cx, &team.member, set(&id, true)).await.is_err());
        // Nothing to do, so Caddy is left alone.
        run(&cx, &team.admin, set(&id, false)).await.unwrap();
        assert_eq!(applies(&db, &id).await, 0);

        let Outcome::Done { audit_event_id, .. } =
            run(&cx, &team.admin, set(&id, true)).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        assert!(on(&db, &id).await);
        assert_eq!(applies(&db, &id).await, 1);
        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert!(!on(&db, &id).await);
        assert_eq!(applies(&db, &id).await, 2);
    })
    .await;
}

fn skip(service_id: &str, paths: &[&str], addresses: &[&str]) -> SetVisitorSkips {
    let skips = Skips {
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        addresses: addresses.iter().map(|address| address.parse().unwrap()).collect(),
    };
    SetVisitorSkips { service_id: service_id.to_owned(), skips }
}

#[tokio::test]
async fn nothing_is_left_out_until_someone_says_so_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::App).await;
        assert_eq!(skips_of(db.read(), &id).await.unwrap(), Skips::default());
        let own =
            || skip(&id, &[" /admin/* ", "", "/admin/*"], &["203.0.113.7", "::ffff:203.0.113.7"]);
        assert!(run(&cx, &team.member, own()).await.is_err());
        let Outcome::Done { audit_event_id, value } = run(&cx, &team.admin, own()).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        assert_eq!(value, skip(&id, &["/admin/*"], &["203.0.113.7"]).skips);
        assert_eq!(skips_of(db.read(), &id).await.unwrap(), value);
        // The log is another switch, and Caddy has nothing to do with this.
        assert!(!on(&db, &id).await);
        assert_eq!(applies(&db, &id).await, 0);
        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert!(all_with_skips(db.read()).await.unwrap().is_empty());

        for wrong in ["admin", "/a*b", "/a**", "/a?b=1"] {
            assert!(run(&cx, &team.admin, skip(&id, &[wrong], &[])).await.is_err(), "{wrong}");
        }
        let many: Vec<String> = (0..51).map(|n| format!("/{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(run(&cx, &team.admin, skip(&id, &many, &[])).await.is_err());
        run(&cx, &team.admin, skip(&id, &many[1..], &[])).await.unwrap();
    })
    .await;
}

#[test]
fn a_list_has_an_end() {
    let refused = |paths: Vec<String>, addresses: Vec<std::net::IpAddr>| {
        Skips { paths, addresses }.checked().is_err()
    };
    let paths = |count: u32| (0..count).map(|n| format!("/{n}")).collect::<Vec<_>>();
    let addresses = |count: u32| {
        (0..count).map(|n| std::net::Ipv4Addr::from_bits(n).into()).collect::<Vec<_>>()
    };
    assert!(!refused(paths(50), addresses(50)));
    for count in [51, 1000, 80_000] {
        assert!(refused(paths(count), Vec::new()));
        assert!(refused(Vec::new(), addresses(count)));
    }
    // Repeats count once, but nobody needs so many lines.
    assert!(!refused(vec!["/a".to_owned(); 1000], Vec::new()));
    assert!(refused(vec!["/a".to_owned(); 1001], Vec::new()));
    assert!(refused(vec![String::new(); 1001], Vec::new()));
}

#[test]
fn a_path_with_a_star_and_a_cut_address_fit() {
    let skips = skip("", &["/health", "/admin/*", "/draft*"], &["203.0.113.7", "2001:db8:1:2::9"]);
    let skips = skips.skips;
    for path in ["/health", "/admin", "/admin/", "/admin/x/y", "/draft", "/drafts/1"] {
        assert!(skips.skip(path, "198.51.100.0"), "{path}");
    }
    for path in ["/", "/health/x", "/administrator", "/shop/admin/x"] {
        assert!(!skips.skip(path, "198.51.100.0"), "{path}");
    }
    for (client, own) in [
        ("203.0.113.0", true),
        ("203.0.114.0", false),
        ("2001:db8:1::", true),
        ("2001:db8:2::", false),
        ("", false),
    ] {
        assert_eq!(skips.skip("/", client), own, "{client}");
    }
}

#[tokio::test]
async fn a_database_has_no_request_log() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::Database).await;
        assert!(run(&cx, &team.owner, set(&id, true)).await.is_err());
        assert!(run(&cx, &team.owner, skip(&id, &["/a"], &[])).await.is_err());
    })
    .await;
}
