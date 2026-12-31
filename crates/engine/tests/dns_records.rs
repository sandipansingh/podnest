//! The DNS records that Podnest makes for people's domains, with stand-ins for the DNS and for a DNS
//! provider. They need Docker.

mod world;

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use podnest_actions::{
    areas::{
        connections::{CreateConnection, DeleteConnection},
        domains::{
            ACTIVE, CreateDomain, CreateRecords, DeleteDomain, Records, RemoveRecords, proof_value,
            records,
        },
    },
    testing::Team,
};
use podnest_core::{Error, Result, Secret, new_id};
use podnest_db::{entities::domains, kinds::ConnectionKind, sea_orm::EntityTrait};
use podnest_engine::domains::{Dns, Outside, look, look_after_records};
use podnest_integrations::{
    Field, Label, Provider,
    dns::{DnsProvider, Record, RecordKind, Zone},
};
use world::{Names, World, run};

const SERVER: &str = "203.0.113.7";
const RECORD: &str = "A shop.test 203.0.113.7";

/// What each stand-in for a DNS provider holds, by its token.
static ACCOUNTS: LazyLock<Mutex<HashMap<String, Account>>> = LazyLock::new(Mutex::default);

#[derive(Clone)]
struct Account {
    zone: &'static str,
    names: Names,
    /// Like `A shop.test 203.0.113.7`.
    held: Arc<Mutex<Vec<String>>>,
    /// Says no to every change.
    refuses: Arc<Mutex<bool>>,
}

impl Account {
    fn held(&self) -> Vec<String> {
        self.held.lock().unwrap().clone()
    }

    /// The person writes it at the provider.
    fn by_hand(&self, record: &str) {
        self.held.lock().unwrap().push(record.to_owned());
        self.publish();
    }

    fn publish(&self) {
        let held = self.held();
        let leads: Vec<&str> =
            held.iter().filter_map(|text| text.strip_prefix("A shop.test ")).collect();
        self.names.leads("shop.test", &leads);
        for text in &held {
            if let Some(value) = text.strip_prefix("TXT _podnest.shop.test ") {
                self.names.only_text("_podnest.shop.test", value);
            }
        }
    }

    fn check(&self) -> Result<()> {
        if *self.refuses.lock().unwrap() {
            return Err(Error::conflict("The stand-in says no."));
        }
        Ok(())
    }
}

fn text(record: &Record) -> String {
    format!("{} {} {}", record.kind.as_str(), record.name, record.value)
}

inventory::submit! {
    Provider::<dyn DnsProvider> {
        id: "records-stand-in",
        name: "Stand-in",
        label: Label::Experimental,
        fields: &[Field::secret("token", "Token", "Any text.")],
        open: |settings| {
            let accounts = ACCOUNTS.lock().unwrap();
            let account = accounts.get(settings["token"].expose());
            Ok(Box::new(account.cloned().ok_or_else(|| Error::invalid("token", "It is wrong."))?))
        },
    }
}

#[async_trait]
impl DnsProvider for Account {
    async fn zones(&self) -> Result<Vec<Zone>> {
        Ok(vec![Zone { id: "z1".into(), name: self.zone.into() }])
    }

    async fn found_at(&self, _: &Zone, name: &str) -> Result<Vec<String>> {
        let leads = |text: &String| {
            !text.starts_with("TXT ") && text.split(' ').nth(1).is_some_and(|there| there == name)
        };
        Ok(self.held().into_iter().filter(leads).collect())
    }

    /// Replaces what is there, as the real ones do.
    async fn put(&self, _: &Zone, record: &Record) -> Result<()> {
        self.check()?;
        let mut held = self.held.lock().unwrap();
        if record.kind != RecordKind::Txt {
            let same = format!("{} {} ", record.kind.as_str(), record.name);
            held.retain(|text| !text.starts_with(&same));
        }
        held.push(text(record));
        drop(held);
        self.publish();
        Ok(())
    }

    async fn remove(&self, _: &Zone, record: &Record) -> Result<()> {
        self.check()?;
        self.held.lock().unwrap().retain(|there| *there != text(record));
        self.publish();
        Ok(())
    }
}

struct Install {
    world: World,
    names: Names,
    service: String,
}

impl Install {
    /// An app at `SERVER`, whose team wants `shop.test` for it.
    async fn new() -> Self {
        let mut world = World::new().await;
        let (names, address) = Names::start().await;
        names.leads("deploy.test", &[SERVER]);
        world.config.dashboard_domain = Some("deploy.test".into());
        world.see(Outside { dns: Dns::only(address), ..Outside::default() });
        world.engine.apply_routes("srv_local").await.unwrap();
        let service = world.app("shop").await.id;
        Self { world, names, service }
    }

    async fn add_domain(&self) -> String {
        self.world.act(CreateDomain::new(&self.service, "shop.test")).await.id
    }

    async fn connect(&self, zone: &'static str) -> (String, Account) {
        self.connect_for(&self.world.team, zone).await
    }

    async fn connect_for(&self, team: &Team, zone: &'static str) -> (String, Account) {
        let token = new_id("token");
        let account = Account {
            zone,
            names: self.names.clone(),
            held: Arc::default(),
            refuses: Arc::default(),
        };
        ACCOUNTS.lock().unwrap().insert(token.clone(), account.clone());
        let settings = BTreeMap::from([("token".to_owned(), Some(Secret::from(token)))]);
        let new = CreateConnection::new(
            team.id.clone(),
            ConnectionKind::Dns,
            "records-stand-in".to_owned(),
            "Our DNS".to_owned(),
            settings,
        );
        let made = podnest_actions::run(&self.world.cx, &team.owner, new).await.unwrap();
        let podnest_actions::Outcome::Done { value, .. } = made else { panic!("it waits") };
        (value.id, account)
    }

    /// What engine does every few seconds.
    async fn look(&self) {
        self.world.finish().await;
        look(&self.world.engine, Some(&self.service)).await.unwrap();
        look_after_records(&self.world.engine, None).await.unwrap();
    }

    async fn known(&self, id: &str) -> Option<Records> {
        records(self.world.cx.db.read(), [id]).await.unwrap().remove(id)
    }

    async fn status(&self, id: &str) -> String {
        let row = domains::Entity::find_by_id(id).one(self.world.cx.db.read()).await.unwrap();
        row.unwrap().status
    }
}

#[test]
fn a_record_is_made_when_it_is_chosen_and_goes_with_the_domain() {
    run(async {
        let install = Install::new().await;
        let id = install.add_domain().await;
        install.look().await;
        assert_eq!(install.known(&id).await, None, "nobody connected a DNS account");

        install.connect("other.test").await;
        let (_, account) = install.connect("shop.test").await;
        install.look().await;
        assert_eq!(install.known(&id).await.unwrap().account.unwrap().zone, "shop.test");
        assert!(account.held().is_empty(), "nobody chose it");

        install.world.act(CreateRecords { id: id.clone() }).await;
        install.look().await;
        assert_eq!(account.held(), [RECORD]);
        let known = install.known(&id).await.unwrap();
        assert_eq!((known.made[0].record.as_str(), known.wanted.len()), (RECORD, 0));
        install.look().await;
        assert_eq!(install.status(&id).await, ACTIVE);

        // What the person adds later stays.
        account.by_hand("A shop.test 198.51.100.1");
        install.world.act(DeleteDomain { id: id.clone() }).await;
        install.look().await;
        assert_eq!(account.held(), ["A shop.test 198.51.100.1"]);
        assert_eq!(install.known(&id).await, None);
    });
}

#[test]
fn a_record_that_is_already_there_is_never_touched() {
    run(async {
        let install = Install::new().await;
        let (_, account) = install.connect("shop.test").await;
        let id = install.add_domain().await;
        account.by_hand("A shop.test 198.51.100.1");
        install.look().await;
        install.world.act(CreateRecords { id: id.clone() }).await;
        install.look().await;
        let problem = install.known(&id).await.unwrap().problem.unwrap();
        assert!(problem.contains("198.51.100.1") && problem.contains(RECORD), "{problem}");
        assert_eq!(account.held(), ["A shop.test 198.51.100.1"]);

        // It is not made later, when nobody expects it any more.
        account.held.lock().unwrap().clear();
        install.world.team.clock.advance(Duration::from_secs(24 * 60 * 60));
        install.look().await;
        assert!(account.held().is_empty());

        // The right one was written by hand in between, so it is not Podnest's.
        install.world.act(CreateRecords { id: id.clone() }).await;
        account.held.lock().unwrap().push(RECORD.to_owned());
        install.look().await;
        let known = install.known(&id).await.unwrap();
        assert!(known.made.is_empty() && known.wanted.is_empty() && known.problem.is_none());
        install.world.act(DeleteDomain { id }).await;
        install.look().await;
        assert_eq!(account.held(), [RECORD]);
    });
}

#[test]
fn a_removal_that_fails_is_tried_again() {
    run(async {
        let install = Install::new().await;
        let (connection, account) = install.connect("test").await;
        let id = install.add_domain().await;
        install.look().await;
        install.world.act(CreateRecords { id: id.clone() }).await;
        *account.refuses.lock().unwrap() = true;
        install.look().await;
        let known = install.known(&id).await.unwrap();
        assert!(known.problem.unwrap().contains("says no"));
        assert!(known.made.is_empty(), "nothing was made, so nothing is Podnest's");

        *account.refuses.lock().unwrap() = false;
        install.world.act(CreateRecords { id: id.clone() }).await;
        install.look().await;
        assert_eq!(account.held(), [RECORD]);
        install.world.act(RemoveRecords { id: id.clone() }).await;
        install.look().await;
        assert!(account.held().is_empty());
        assert!(install.known(&id).await.unwrap().made.is_empty());

        install.world.act(CreateRecords { id: id.clone() }).await;
        install.look().await;
        *account.refuses.lock().unwrap() = true;
        install.world.act(DeleteDomain { id: id.clone() }).await;
        install.look().await;
        assert_eq!(account.held(), [RECORD]);
        *account.refuses.lock().unwrap() = false;
        install.look().await;
        assert_eq!(account.held(), [RECORD], "it is too early");
        install.world.team.clock.advance(Duration::from_secs(60));
        install.look().await;
        assert!(account.held().is_empty());
        assert_eq!(install.known(&id).await, None);

        // Without the account nobody can remove it. Podnest does not try for ever.
        let id = install.add_domain().await;
        install.look().await;
        install.world.act(CreateRecords { id: id.clone() }).await;
        install.look().await;
        install.world.act(DeleteConnection { id: connection }).await;
        install.world.act(DeleteDomain { id: id.clone() }).await;
        install.look().await;
        assert_eq!(account.held(), [RECORD]);
        assert_eq!(install.known(&id).await, None);
    });
}

#[test]
fn with_several_teams_only_the_own_account_counts_and_shows_whose_the_name_is() {
    run(async {
        let install = Install::new().await;
        let other = Team::add(&install.world.cx, "other").await;
        install.connect_for(&other, "shop.test").await;
        let id = install.add_domain().await;
        install.look().await;
        assert_eq!(install.known(&id).await, None, "it is the account of another team");

        let (_, account) = install.connect("shop.test").await;
        install.look().await;
        install.world.act(CreateRecords { id: id.clone() }).await;
        install.look().await;
        let proof = format!("TXT _podnest.shop.test {}", proof_value(&install.world.team.id));
        assert_eq!(account.held(), [RECORD.to_owned(), proof]);
        install.look().await;
        assert_eq!(install.status(&id).await, ACTIVE);
        install.world.act(DeleteDomain { id }).await;
        install.look().await;
        assert!(account.held().is_empty());
    });
}
