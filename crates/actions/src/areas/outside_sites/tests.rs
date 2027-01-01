use podnest_db::{
    entities::{environments, jobs},
    kinds::ServiceKind,
    sea_orm::sea_query::Expr,
    testing::both,
};

use super::*;
use crate::{
    Actor, Outcome,
    areas::{domains::CreateDomain, projects::CreateProject, services::CreateService},
    run,
    testing::Team,
    undo,
};

fn site(host: &str, address: &str) -> OutsideSite {
    OutsideSite {
        name: "Home".into(),
        host: host.into(),
        scheme: Scheme::Http,
        address: address.parse().unwrap(),
        port: 8123,
        gate: true,
    }
}

async fn create(cx: &Cx, who: &Actor, site: OutsideSite) -> Result<(String, String)> {
    match run(cx, who, CreateOutsideSite::new(site)).await? {
        Outcome::Done { value, audit_event_id, .. } => Ok((value.id, audit_event_id)),
        _ => panic!("it waits for approval"),
    }
}

#[test]
fn no_site_leads_to_the_server_to_podnest_or_to_the_keys_of_a_cloud() {
    for address in [
        "127.0.0.1",
        "127.8.8.8",
        "0.0.0.0",
        "169.254.169.254",
        "169.254.0.1",
        "100.100.100.200",
        "168.63.129.16",
        "192.0.0.192",
        "224.0.0.1",
        "255.255.255.255",
        // The tunnel and the networks of apps, builds and databases.
        "10.210.0.2",
        "10.211.0.2",
        "10.211.127.194",
        "10.211.255.254",
    ] {
        assert!(refused(address.parse().unwrap(), 8123).is_some(), "{address}");
    }
    for address in ["192.168.1.20", "10.0.0.5", "172.20.0.9", "10.212.0.1", "100.64.0.7", "1.1.1.1"]
    {
        assert_eq!(refused(address.parse().unwrap(), 8123), None, "{address}");
    }
    for port in [0, 2375, 2376, 2377] {
        assert!(refused(Ipv4Addr::new(192, 168, 1, 20), port).is_some(), "{port}");
    }
}

#[tokio::test]
async fn only_an_owner_of_the_install_makes_one() {
    both(|db| async move {
        let (cx, first) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let wanted = || site("home.shop.com", "192.168.1.20");
        for who in [&first.admin, &first.member, &other.owner, &other.key] {
            let error = create(&cx, who, wanted()).await.unwrap_err();
            assert!(["forbidden", "not_found"].contains(&error.code()), "{error:?}");
        }
        let (id, _) = create(&cx, &first.owner, wanted()).await.unwrap();
        assert!(is_one(&id) && !is_one("svc_1"));
        for who in [&first.admin, &other.owner] {
            let change =
                ChangeOutsideSite { id: id.clone(), gate: Some(false), ..Default::default() };
            assert!(run(&cx, who, change).await.is_err());
            assert!(run(&cx, who, DeleteOutsideSite { id: id.clone() }).await.is_err());
        }
        assert_eq!(read(cx.db.read(), &id).await.unwrap(), Some(wanted()));
    })
    .await;
}

#[tokio::test]
async fn a_change_cannot_lead_to_a_forbidden_place_either() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        for address in ["127.0.0.1", "169.254.169.254", "10.211.0.2"] {
            let error = create(&cx, &team.owner, site("a.shop.com", address)).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{address}");
        }
        let (id, _) = create(&cx, &team.owner, site("a.shop.com", "10.0.0.5")).await.unwrap();
        for address in ["127.0.0.1", "169.254.169.254", "10.211.0.2"] {
            let address = Some(address.parse().unwrap());
            let change = ChangeOutsideSite { id: id.clone(), address, ..Default::default() };
            assert!(run(&cx, &team.owner, change).await.is_err());
        }
        let port = ChangeOutsideSite { id: id.clone(), port: Some(2375), ..Default::default() };
        assert!(run(&cx, &team.owner, port).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn every_step_can_be_undone_and_engine_hears_of_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (id, made) = create(&cx, &team.owner, site("a.shop.com", "10.0.0.5")).await.unwrap();
        let now = async || read(cx.db.read(), &id).await.unwrap();
        let active = State { active: true, problem: None, checked_at: 1 };
        let tx = cx.db.begin_write().await.unwrap();
        save_state(&tx, &id, &active).await.unwrap();
        save_state(&tx, "out_gone", &active).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(state(cx.db.read(), "out_gone").await.unwrap(), State::default());

        let change = ChangeOutsideSite { id: id.clone(), gate: Some(false), ..Default::default() };
        let Outcome::Done { audit_event_id, .. } = run(&cx, &team.owner, change).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        assert!(!now().await.unwrap().gate);
        // A newer change is in the way.
        assert!(undo(&cx, &team.owner, &made).await.is_err());
        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert!(now().await.unwrap().gate);

        let delete = DeleteOutsideSite { id: id.clone() };
        let Outcome::Done { audit_event_id, .. } = run(&cx, &team.owner, delete).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        assert_eq!(now().await, None);
        assert_eq!(state(cx.db.read(), &id).await.unwrap(), State::default());
        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert_eq!(now().await, Some(site("a.shop.com", "10.0.0.5")));
        let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        assert_eq!(jobs.iter().filter(|job| job.payload.0["handler"] == APPLY).count(), 5);
    })
    .await;
}

#[tokio::test]
async fn a_name_belongs_to_one_place_only() {
    both(|db| async move {
        let (cx, first) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let app = async |team: &Team| {
            let project = CreateProject::new(&team.id, "Shop");
            let Outcome::Done { value, .. } = run(&cx, &team.owner, project).await.unwrap() else {
                panic!("it waits for approval")
            };
            let environment = environments::Entity::find()
                .filter(environments::Column::ProjectId.eq(value.id))
                .one(cx.db.read())
                .await
                .unwrap()
                .unwrap();
            let service = CreateService::new(environment.id, ServiceKind::App, "web");
            let Outcome::Done { value, .. } = run(&cx, &team.owner, service).await.unwrap() else {
                panic!("it waits for approval")
            };
            value.id
        };
        let (ours, theirs) = (app(&first).await, app(&other).await);
        let refused = async |team: &Team, service: &str, host: &str| {
            run(&cx, &team.owner, CreateDomain::new(service, host)).await.is_err()
        };
        create(&cx, &first.owner, site("a.shop.com", "10.0.0.5")).await.unwrap();
        assert!(create(&cx, &first.owner, site("A.shop.com.", "10.0.0.6")).await.is_err());
        assert!(refused(&first, &ours, "a.shop.com").await);
        assert!(refused(&other, &theirs, "a.shop.com").await);
        // Its visitors would get the certificate of the other team.
        assert!(refused(&other, &theirs, "*.shop.com").await);
        assert!(!refused(&first, &ours, "*.shop.com").await);

        // One that only waits does not hold the name, unless it is of the same team.
        assert!(!refused(&other, &theirs, "b.shop.com").await);
        create(&cx, &first.owner, site("b.shop.com", "10.0.0.5")).await.unwrap();
        assert!(!refused(&first, &ours, "c.shop.com").await);
        assert!(create(&cx, &first.owner, site("c.shop.com", "10.0.0.5")).await.is_err());

        assert!(!refused(&other, &theirs, "*.team.com").await);
        let tx = cx.db.begin_write().await.unwrap();
        domains::Entity::update_many()
            .col_expr(domains::Column::Status, Expr::value(ACTIVE))
            .filter(domains::Column::Host.eq("*.team.com"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(create(&cx, &first.owner, site("x.team.com", "10.0.0.5")).await.is_err());

        system::remember_dashboard(&cx.db, "deploy.shop.com").await.unwrap();
        assert!(create(&cx, &first.owner, site("deploy.shop.com", "10.0.0.5")).await.is_err());
    })
    .await;
}
