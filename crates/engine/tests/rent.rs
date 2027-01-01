//! Renting servers from a cloud, against a stand-in that counts what it sold.

use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use podnest_actions::{
    Actor, Cx, Feature, Features, Outcome,
    areas::{
        connections::{ChangeConnection, CreateConnection},
        servers::{
            Credentials, UpdateServer,
            cloud::{Order, RentServer, SaveOrder, Step, Wanted},
        },
    },
    run,
    testing::Team,
    undo,
};
use podnest_core::{Config, Error, Result, Secret, new_id};
use podnest_db::{
    Db,
    entities::{audit_events, connections, servers},
    kinds::ConnectionKind,
    sea_orm::{ConnectionTrait, EntityTrait},
    testing::both,
};
use podnest_engine::{host::LocalHost, routes::Caddy, servers::Servers};
use podnest_integrations::{
    Field, Label, Provider,
    clouds::{
        Choice, CloudOptions, CloudProvider, CloudServer, CloudSize, CloudState, NewServer, Offer,
    },
};
use tokio::time::timeout;

/// What each stand-in cloud did, by the token of its connection.
static CLOUDS: LazyLock<Mutex<HashMap<String, Arc<Cloud>>>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct Cloud {
    sold: AtomicU32,
    looks: AtomicU32,
    price: Mutex<Option<String>>,
    /// The order arrives, but its answer never does.
    hangs: AtomicBool,
    /// The order arrives, and the answer is an error.
    fails: AtomicBool,
    /// It can't delete servers, like Hostinger.
    keeps: AtomicBool,
    unreachable: AtomicBool,
    gone: AtomicBool,
    names: Mutex<Vec<String>>,
    /// This database can't save anything for a second after the order.
    breaks: Mutex<Option<Db>>,
}

async fn rename(db: &Db, from: &str, to: &str) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(&format!("ALTER TABLE {from} RENAME TO {to}")).await.unwrap();
    tx.commit().await.unwrap();
}

struct Account(Arc<Cloud>);

inventory::submit! {
    Provider::<dyn CloudProvider> {
        id: "stand-in",
        name: "Stand-in",
        label: Label::Experimental,
        fields: &[Field::secret("token", "Token", "Only for tests.")],
        open: |settings| {
            let cloud = CLOUDS.lock().unwrap()[settings["token"].expose()].clone();
            Ok(Box::new(Account(cloud)))
        },
    }
}

fn yes(flag: &AtomicBool) -> bool {
    flag.load(Ordering::SeqCst)
}

fn answer(state: CloudState, ipv4: Option<&str>) -> CloudServer {
    let ipv4 = ipv4.map(str::to_owned);
    CloudServer { id: "42".into(), name: "x".into(), state, ipv4, ipv6: None }
}

#[async_trait]
impl CloudProvider for Account {
    async fn options(&self) -> Result<CloudOptions> {
        if yes(&self.0.unreachable) {
            return Err(Error::conflict("Stand-in can't be reached."));
        }
        let monthly_price = self.0.price.lock().unwrap().clone();
        Ok(CloudOptions {
            locations: vec![Choice { id: "fsn1".into(), name: "Falkenstein".into() }],
            sizes: vec![CloudSize {
                id: "cx23".into(),
                name: "CX23".into(),
                cpus: 2,
                memory_mb: 4096,
                disk_gb: 40,
                arm: false,
                offers: vec![Offer { location: "fsn1".into(), monthly_price }],
            }],
            images: vec![Choice { id: "ubuntu-24.04".into(), name: "Ubuntu 24.04".into() }],
        })
    }

    async fn create(&self, server: &NewServer) -> Result<CloudServer> {
        self.0.sold.fetch_add(1, Ordering::SeqCst);
        self.0.names.lock().unwrap().push(server.name.clone());
        assert!(server.ssh_public_key.starts_with("ssh-ed25519 "));
        if yes(&self.0.hangs) {
            std::future::pending::<()>().await;
        }
        if yes(&self.0.fails) {
            return Err(Error::conflict("Stand-in gave no answer."));
        }
        let breaks = self.0.breaks.lock().unwrap().take();
        if let Some(db) = breaks {
            rename(&db, "audit_events", "audit_events_away").await;
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                rename(&db, "audit_events_away", "audit_events").await;
            });
        }
        Ok(answer(CloudState::Starting, None))
    }

    async fn state(&self, id: &str) -> Result<CloudServer> {
        assert_eq!(id, "42");
        if yes(&self.0.gone) {
            return Err(Error::not_found("server"));
        }
        // It is ready at the second look.
        Ok(match self.0.looks.fetch_add(1, Ordering::SeqCst) {
            0 => answer(CloudState::Starting, None),
            _ => answer(CloudState::Running, Some("203.0.113.7")),
        })
    }

    async fn remove(&self, _: &str) -> Result<()> {
        if yes(&self.0.keeps) {
            return Err(Error::conflict("Stand-in deletes it when the month ends."));
        }
        self.0.gone.store(true, Ordering::SeqCst);
        Ok(())
    }
}

struct Install {
    cx: Cx,
    team: Team,
    cloud: Arc<Cloud>,
    servers: Servers,
    id: String,
}

fn done<T>(result: Result<Outcome<T>>) -> T {
    match result.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

impl Install {
    /// A person has agreed to a price of 3.79 EUR. Nothing is ordered yet.
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let cloud = Arc::new(Cloud::default());
        *cloud.price.lock().unwrap() = Some("3.79 EUR".into());
        let token = new_id("token");
        CLOUDS.lock().unwrap().insert(token.clone(), cloud.clone());
        let settings = [("token".to_owned(), Some(Secret::from(token)))].into();
        let connect = CreateConnection::new(
            team.id.clone(),
            ConnectionKind::Cloud,
            "stand-in".into(),
            "Our cloud".into(),
            settings,
        );
        let connection = done(run(&cx, &team.owner, connect).await);
        let what = Wanted {
            connection_id: connection.id,
            location: "fsn1".into(),
            size: "cx23".into(),
            image: "ubuntu-24.04".into(),
            monthly_price: Some("3.79 EUR".into()),
            order_key: new_id("order"),
        };
        let rent = RentServer::new(Some(team.id.clone()), "Paris", what);
        let id = done(run(&cx, &team.owner, rent.unwrap()).await).id;
        let servers = Self::engine(&cx);
        Self { cx, team, cloud, servers, id }
    }

    fn engine(cx: &Cx) -> Servers {
        let config = Config { data_dir: "/nowhere".into(), ..Config::default() };
        let local = Arc::new(LocalHost::new("/nowhere".into(), &config));
        Servers::new(cx.clone(), config, local, Caddy::new("/nowhere".into()))
    }

    async fn row(&self) -> Option<servers::Model> {
        servers::Entity::find_by_id(&self.id).one(self.cx.db.read()).await.unwrap()
    }

    async fn order(&self) -> Order {
        let row = self.row().await.unwrap();
        Credentials::open(&self.cx.secrets, &row).unwrap().rented.unwrap().order
    }

    fn sold(&self) -> u32 {
        self.cloud.sold.load(Ordering::SeqCst)
    }

    async fn problem(&self) -> String {
        self.servers.check(&self.id).await.unwrap_err().public_message()
    }
}

#[tokio::test]
async fn a_server_is_ordered_once_and_gets_its_address() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.servers.rent(&install.id).await.unwrap();
        assert_eq!(install.row().await.unwrap().host.as_deref(), Some("203.0.113.7"));
        assert_eq!(install.order().await, Order::Placed("42".into()));
        // The job runs again, for example after a restart.
        install.servers.rent(&install.id).await.unwrap();
        assert_eq!(install.sold(), 1);
    })
    .await;
}

/// The rule that matters most: nobody pays twice.
#[tokio::test]
async fn an_order_without_an_answer_is_never_sent_again() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.cloud.hangs.store(true, Ordering::SeqCst);
        // Podnest is stopped while the order is on its way.
        let cut = timeout(Duration::from_secs(1), install.servers.check(&install.id)).await;
        assert!(cut.is_err());
        assert_eq!((install.sold(), install.order().await), (1, Order::Sent));

        install.cloud.hangs.store(false, Ordering::SeqCst);
        let after_restart = Install::engine(&install.cx);
        for servers in [&install.servers, &after_restart, &after_restart] {
            let problem = servers.check(&install.id).await.unwrap_err().public_message();
            let name = install.cloud.names.lock().unwrap()[0].clone();
            assert!(problem.contains(&name) && problem.contains("Our cloud"), "{problem}");
        }
        assert_eq!(install.sold(), 1);
    })
    .await;
}

#[tokio::test]
async fn an_order_that_failed_is_never_sent_again() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.cloud.fails.store(true, Ordering::SeqCst);
        let problem = install.problem().await;
        assert!(problem.contains("Stand-in gave no answer."), "{problem}");
        assert!(problem.contains("will not order it again"), "{problem}");
        install.cloud.fails.store(false, Ordering::SeqCst);
        install.problem().await;
        assert_eq!(install.sold(), 1);
    })
    .await;
}

#[tokio::test]
async fn two_checks_at_once_buy_one_server() {
    both(|db| async move {
        let install = Install::new(db).await;
        let other = Install::engine(&install.cx);
        let both = tokio::join!(install.servers.rent(&install.id), other.rent(&install.id));
        assert!(both.0.is_ok() || both.1.is_ok());
        assert_eq!(install.sold(), 1);
    })
    .await;
}

#[tokio::test]
async fn another_price_than_the_agreed_one_buys_nothing() {
    both(|db| async move {
        let install = Install::new(db).await;
        *install.cloud.price.lock().unwrap() = Some("4.99 EUR".into());
        let problem = install.problem().await;
        assert!(problem.contains("3.79 EUR") && problem.contains("4.99 EUR"), "{problem}");
        assert!(problem.contains("Nothing was ordered"), "{problem}");
        // Also not later, when nobody thinks of it any more.
        *install.cloud.price.lock().unwrap() = Some("3.79 EUR".into());
        assert!(install.problem().await.contains("Nothing was ordered"));
        assert_eq!((install.sold(), install.order().await), (0, Order::Dropped));
    })
    .await;
}

/// A person agreed, and then an update left the ordering out.
#[tokio::test]
async fn an_order_that_was_not_sent_yet_is_dropped_by_a_version_without_orders() {
    both(|db| async move {
        let mut install = Install::new(db).await;
        install.cx.features = Features::without(&[Feature::RentServer]);
        install.servers = Install::engine(&install.cx);
        let problem = install.problem().await;
        assert!(problem.contains("Nothing was ordered"), "{problem}");
        assert!(problem.contains("is planned"), "{problem}");
        assert_eq!((install.sold(), install.order().await), (0, Order::Dropped));
    })
    .await;
}

/// It is paid for, so Podnest must go on with it.
#[tokio::test]
async fn an_order_that_was_sent_goes_on_in_a_version_without_orders() {
    both(|db| async move {
        let mut install = Install::new(db).await;
        install.cloud.hangs.store(true, Ordering::SeqCst);
        let cut = timeout(Duration::from_secs(1), install.servers.check(&install.id)).await;
        assert!(cut.is_err());
        install.cx.features = Features::without(&[Feature::RentServer]);
        install.servers = Install::engine(&install.cx);
        // Nobody knows whether it was bought, and the person is told.
        assert!(install.problem().await.contains("Our cloud"));
        assert_eq!(install.order().await, Order::Sent);

        let save = |step| SaveOrder { id: install.id.clone(), step };
        let engine = Actor::system("engine");
        done(run(&install.cx, &engine, save(Step::Place("42".into()))).await);
        install.servers.rent(&install.id).await.unwrap();
        assert_eq!(install.row().await.unwrap().host.as_deref(), Some("203.0.113.7"));
        install.servers.remove_from_cloud(&install.id).await.unwrap();
        assert!(install.row().await.is_none());
        assert_eq!(install.sold(), 1);
    })
    .await;
}

#[tokio::test]
async fn an_unreachable_cloud_buys_nothing() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.cloud.unreachable.store(true, Ordering::SeqCst);
        let problem = install.problem().await;
        assert!(problem.contains("Nothing was ordered"), "{problem}");
        assert!(problem.contains("can't be reached"), "{problem}");
        assert_eq!(install.sold(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_typed_address_ends_the_order() {
    both(|db| async move {
        let install = Install::new(db).await;
        let host = Some("127.0.0.1".to_owned());
        let edit =
            UpdateServer { id: install.id.clone(), host, port: Some(1), ..Default::default() };
        done(run(&install.cx, &install.team.owner, edit).await);
        install.servers.rent(&install.id).await.unwrap();
        assert_eq!(install.sold(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_server_is_given_back() {
    both(|db| async move {
        let install = Install::new(db).await;
        // Not ordered yet, so there is nothing to give back.
        assert!(install.servers.remove_from_cloud(&install.id).await.is_err());
        install.servers.rent(&install.id).await.unwrap();

        // It stays in the list until the cloud really deleted it, because it still costs money.
        install.cloud.keeps.store(true, Ordering::SeqCst);
        let error = install.servers.remove_from_cloud(&install.id).await.unwrap_err();
        assert!(error.public_message().contains("when the month ends"), "{error}");
        assert!(install.row().await.is_some());

        install.cloud.keeps.store(false, Ordering::SeqCst);
        install.servers.remove_from_cloud(&install.id).await.unwrap();
        assert!(install.row().await.is_none());
        assert!(install.cloud.gone.load(Ordering::SeqCst));
    })
    .await;
}

/// The person has long stopped waiting for it, or the database is a copy from before the order.
#[tokio::test]
async fn an_order_that_waited_too_long_is_not_sent() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.team.clock.advance(Duration::from_secs(16 * 60));
        let problem = install.problem().await;
        assert!(problem.contains("Nothing was ordered"), "{problem}");
        assert_eq!((install.sold(), install.order().await), (0, Order::Dropped));
    })
    .await;
}

/// Its address may belong to a stranger by then.
#[tokio::test]
async fn giving_a_server_back_is_not_undone() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.servers.rent(&install.id).await.unwrap();
        install.servers.remove_from_cloud(&install.id).await.unwrap();
        let events = audit_events::Entity::find().all(install.cx.db.read()).await.unwrap();
        for event in events {
            undo(&install.cx, &install.team.owner, &event.id).await.ok();
        }
        assert!(install.row().await.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_server_of_another_account_is_not_forgotten() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.servers.rent(&install.id).await.unwrap();
        // The token now leads to another account. Clouds answer there that the server is gone.
        let other = Arc::new(Cloud::default());
        other.gone.store(true, Ordering::SeqCst);
        let token = new_id("token");
        CLOUDS.lock().unwrap().insert(token.clone(), other);
        let row = connections::Entity::find().one(install.cx.db.read()).await.unwrap().unwrap();
        let change = ChangeConnection {
            id: row.id,
            name: None,
            settings: [("token".to_owned(), Some(Secret::from(token)))].into(),
        };
        done(run(&install.cx, &install.team.owner, change).await);
        let error = install.servers.remove_from_cloud(&install.id).await.unwrap_err();
        assert!(error.public_message().contains("Look in your account"), "{error}");
        assert!(install.row().await.is_some());
    })
    .await;
}

/// Without its ID, Podnest could never give the server back.
#[tokio::test]
async fn the_id_of_a_bought_server_is_saved_after_a_short_failure() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        *install.cloud.breaks.lock().unwrap() = Some(db);
        install.servers.rent(&install.id).await.unwrap();
        assert_eq!((install.sold(), install.order().await), (1, Order::Placed("42".into())));
    })
    .await;
}
