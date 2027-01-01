//! Each feature that a release can leave out: it starts nothing new, and every way out still works.

use podnest_actions::{
    Actor, ActorKind, Cx, Feature, Features, LOCAL_SERVER, Outcome, Ref, approve,
    areas::{
        connections::CreateConnection,
        moves::{Left, MoveService, save_left},
        projects::CreateProject,
        server_safety::{
            self, ChangeServerSafety, LookAtServer, NamedPort, Protocol, Report, Step,
        },
        servers::{
            Credentials, ONLINE,
            cloud::{RemoveFromCloud, RentServer, SaveOrder, Step as OrderStep, Wanted},
        },
        services::CreateService,
        spread::{Spread, copies_of},
        volumes::CreateVolume,
    },
    preview, run,
    testing::Team,
    undo,
};
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    Db,
    entities::{environments, jobs, servers},
    kinds::{ConnectionKind, ServerKind, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
    testing::both,
};

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
}

fn done<T>(result: Result<Outcome<T>>) -> (T, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// The text a person sees when something is left out.
fn planned<T>(result: Result<T>) -> String {
    let error = result.err().expect("it works, although it is left out");
    assert_eq!(error.code(), "planned", "{error}");
    error.public_message()
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await).0.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let shop = Self { cx, team, environment };
        for id in ["srv_b", "srv_c"] {
            let tx = shop.cx.db.begin_write().await.unwrap();
            servers::Entity::insert(servers::ActiveModel {
                id: Set(id.into()),
                name: Set(id.into()),
                kind: Set(ServerKind::Ssh),
                host: Set(Some(format!("{id}.example.com"))),
                status: Set(ONLINE.into()),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        shop
    }

    /// The same install after an update to a version that leaves these out.
    fn without(&self, off: &[Feature]) -> Cx {
        Cx { features: Features::without(off), ..self.cx.clone() }
    }

    async fn app(&self, name: &str) -> String {
        let new = CreateService::new(&self.environment, ServiceKind::App, name);
        done(run(&self.cx, &self.team.owner, new).await).0.id
    }

    async fn jobs(&self) -> u64 {
        jobs::Entity::find().count(self.cx.db.read()).await.unwrap()
    }

    async fn found(&self, report: &Report) {
        let tx = self.cx.db.begin_write().await.unwrap();
        server_safety::save(&tx, "srv_b", report).await.unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn a_move_is_refused_but_the_way_back_is_open() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let (app, other) = (shop.app("Web").await, shop.app("Files").await);
        done(run(&shop.cx, owner, CreateVolume::new(&other, "data", "/data")).await);
        let to = |id: &str| MoveService::new(id, "srv_b");

        // Each of the two can be left out alone.
        let no_data = shop.without(&[Feature::MoveData]);
        let text = planned(run(&no_data, owner, to(&other)).await);
        assert!(text.contains("keeps data") && text.contains("is planned"), "{text}");
        preview(&no_data, owner, to(&app)).await.unwrap();
        let no_apps = shop.without(&[Feature::MoveApp]);
        planned(run(&no_apps, owner, to(&app)).await);
        // Nor does a plan show what would happen.
        planned(preview(&no_apps, owner, to(&app)).await);
        preview(&no_apps, owner, to(&other)).await.unwrap();
        assert_eq!(shop.jobs().await, 0);

        // It has just left that server, where its earlier versions still are.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let left = Left { server_id: "srv_b".into(), until_ms: i64::MAX, ..Left::default() };
        save_left(&tx, &app, &[left]).await.unwrap();
        tx.commit().await.unwrap();
        done(run(&no_apps, owner, to(&app)).await);
        assert_eq!(shop.jobs().await, 1);
    })
    .await;
}

#[tokio::test]
async fn whoever_may_not_do_it_is_told_that_first() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let off = shop.without(&[Feature::MoveApp]);
        let result = run(&off, &shop.team.member, MoveService::new(&app, "srv_b")).await;
        assert!(matches!(result, Err(Error::Forbidden { .. })));
    })
    .await;
}

#[tokio::test]
async fn an_app_on_several_servers_gets_no_more_but_can_lose_them() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let app = shop.app("Web").await;
        let to = |servers: &[&str]| Spread::new(&app, servers.iter().copied());
        let off = shop.without(&[Feature::SeveralServers]);
        planned(run(&off, owner, to(&["srv_b"])).await);

        let (Ref { .. }, event) = done(run(&shop.cx, owner, to(&["srv_b"])).await);
        planned(run(&off, owner, to(&["srv_b", "srv_c"])).await);
        // The same servers again, and fewer, are fine. So is taking the change back.
        preview(&off, owner, to(&["srv_b"])).await.unwrap();
        preview(&off, owner, to(&[])).await.unwrap();
        assert!(matches!(undo(&off, owner, &event).await.unwrap(), Outcome::Done { .. }));
        assert!(copies_of(shop.cx.db.read(), &app).await.unwrap().is_empty());
    })
    .await;
}

fn bare() -> Report {
    Report { can_change: true, can_update: true, ..Report::default() }
}

/// One with everything that Podnest can switch on.
fn protected() -> Report {
    let mut report = bare();
    report.firewall.on = true;
    report.ssh.managed = true;
    report.ssh.passwords = Some(false);
    report.guard.on = true;
    report.crowdsec.on = true;
    report.updates.automatic = true;
    report
}

#[tokio::test]
async fn nothing_new_protects_a_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        shop.found(&bare()).await;
        let step = |step: Step| ChangeServerSafety { server_id: "srv_b".into(), step };
        let firewall = || Step::Firewall { on: true, ports: Vec::new() };
        use Feature::{CrowdSec, ServerProtection, SystemUpdates};
        for (feature, steps) in [
            (
                ServerProtection,
                vec![firewall(), Step::Passwords { on: false }, Step::Guard { on: true }],
            ),
            (CrowdSec, vec![Step::CrowdSec { on: true }]),
            (
                SystemUpdates,
                vec![Step::AutomaticUpdates { on: true }, Step::InstallUpdates { docker: false }],
            ),
        ] {
            for one in steps {
                planned(run(&shop.without(&[feature]), owner, step(one.clone())).await);
                // The others do not stop it.
                let rest: Vec<_> = Feature::ALL.into_iter().filter(|one| *one != feature).collect();
                if let Err(error) = preview(&shop.without(&rest), owner, step(one)).await {
                    assert_ne!(error.code(), "planned");
                }
            }
        }
        // A look is for what can be done after it.
        let look = || LookAtServer { server_id: "srv_b".into(), refresh: false };
        preview(&shop.without(&[ServerProtection, CrowdSec]), owner, look()).await.unwrap();
        let off = shop.without(&[ServerProtection, CrowdSec, SystemUpdates]);
        planned(run(&off, owner, look()).await);
        assert_eq!(shop.jobs().await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_protection_that_is_there_can_be_seen_changed_and_taken_away() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let off = shop.without(&Feature::ALL);
        shop.found(&protected()).await;
        let step = |step: Step| ChangeServerSafety { server_id: "srv_b".into(), step };
        let ports = vec![NamedPort { protocol: Protocol::Tcp, port: 5432 }];
        for one in [
            Step::Firewall { on: false, ports: Vec::new() },
            Step::Firewall { on: true, ports },
            Step::Passwords { on: true },
            Step::Guard { on: false },
            Step::CrowdSec { on: false },
            Step::AutomaticUpdates { on: false },
            Step::Unblock { address: "203.0.113.7".parse().unwrap() },
        ] {
            preview(&off, owner, step(one)).await.unwrap();
        }
        let look = LookAtServer { server_id: "srv_b".into(), refresh: false };
        done(run(&off, owner, look).await);

        let mut waits = bare();
        waits.pending = Some(server_safety::Pending {
            kind: server_safety::PendingKind::Firewall,
            since: 0,
            until: 0,
        });
        shop.found(&waits).await;
        preview(&off, owner, step(Step::Keep)).await.unwrap();
        done(run(&off, owner, step(Step::TakeBack)).await);
        // Undoing it would switch the protection on again.
        let (_, event) = {
            shop.found(&protected()).await;
            done(run(&off, owner, step(Step::Guard { on: false })).await)
        };
        shop.found(&bare()).await;
        planned(undo(&off, owner, &event).await);
    })
    .await;
}

#[tokio::test]
async fn no_server_is_ordered_but_one_can_be_given_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let connect = CreateConnection::new(
            shop.team.id.clone(),
            ConnectionKind::Cloud,
            "hetzner".into(),
            "Our cloud".into(),
            [("api_token".to_owned(), Some("secret-token".into()))].into(),
        );
        let connection = done(run(&shop.cx, owner, connect).await).0;
        let rent = || {
            let what = Wanted {
                connection_id: connection.id.clone(),
                location: "fsn1".into(),
                size: "cx23".into(),
                image: "ubuntu-24.04".into(),
                monthly_price: Some("3.79 EUR".into()),
                order_key: new_id("order"),
            };
            RentServer::new(Some(shop.team.id.clone()), "Paris", what).unwrap()
        };
        let off = shop.without(&[Feature::RentServer]);
        planned(run(&off, owner, rent()).await);

        let id = done(run(&shop.cx, owner, rent()).await).0.id;
        for step in [OrderStep::Send, OrderStep::Place("42".into())] {
            done(run(&off, &Actor::system("engine"), SaveOrder { id: id.clone(), step }).await);
        }
        let row = servers::Entity::find_by_id(&id).one(shop.cx.db.read()).await.unwrap().unwrap();
        assert!(Credentials::open(&shop.cx.secrets, &row).unwrap().rented.is_some());
        let tx = shop.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        done(run(&off, owner, RemoveFromCloud { id }).await);
    })
    .await;
}

/// The AI asked, then came the update, then a person says yes.
#[tokio::test]
async fn an_older_plan_is_checked_again() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app("Web").await;
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        let asked = run(&shop.cx, &ai, MoveService::new(&app, "srv_b")).await.unwrap();
        let Outcome::Waiting { plan_id, .. } = asked else { panic!("it was done at once") };
        planned(approve(&shop.without(&[Feature::MoveApp]), &shop.team.owner, &plan_id).await);
        assert_eq!(shop.jobs().await, 0);
        assert_ne!(app, LOCAL_SERVER);
    })
    .await;
}
