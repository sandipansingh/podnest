//! The certificates for all names below the apps domain, and below a domain of a person. Caddy can
//! also give certificates like Let's Encrypt does, so that is who gives them here. The DNS and the
//! DNS provider are stand-ins. They need Docker.

mod world;

use std::{
    collections::{BTreeMap, HashMap},
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::Command,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use podnest_actions::{
    areas::{
        base_domains::{Bases, Scope, SetBaseDomain},
        connections::{CreateConnection, DeleteConnection},
        domains::{
            CreateDomain, GetCertificate, StopCertificate, WILDCARD, Wildcard, checks, proof_value,
            wildcard,
        },
        projects::CreateProject,
    },
    testing::Team,
};
use podnest_core::{Error, Result, Secret, new_id};
use podnest_db::{
    entities::{domains, environments, servers, services, settings},
    kinds::{ConnectionKind, ServerKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_engine::{
    domain_alerts::check_own,
    domains::{
        Acme, Dns, Outside, look, look_after_records, look_after_stars, look_after_wildcard,
    },
};
use podnest_integrations::{
    Field, Label, Provider,
    dns::{DnsProvider, Record, RecordKind, Zone},
};
use serde_json::json;
use tokio::time::sleep;
use world::{Names, World, docker, run, runs};

/// What each stand-in for a DNS provider writes to, by its token.
static ACCOUNTS: LazyLock<Mutex<HashMap<String, Account>>> = LazyLock::new(Mutex::default);

#[derive(Clone)]
struct Account {
    names: Names,
    zone: &'static str,
    /// Says yes, but writes nothing.
    lazy: bool,
    /// Removes nothing, and says so.
    stuck: bool,
    asked: Arc<Mutex<Vec<String>>>,
}

inventory::submit! {
    Provider::<dyn DnsProvider> {
        id: "stand-in",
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

    async fn has(&self, _: &Zone, _: &Record) -> Result<bool> {
        unreachable!("only people's own domains need it")
    }

    async fn add(&self, _: &Zone, _: &Record) -> Result<()> {
        unreachable!("only people's own domains need it")
    }

    async fn found_at(&self, _: &Zone, _: &str) -> Result<Vec<String>> {
        unreachable!("only a domain of an app needs it")
    }

    async fn put(&self, _: &Zone, record: &Record) -> Result<()> {
        assert_eq!(record.kind, RecordKind::Txt);
        self.asked.lock().unwrap().push(record.value.clone());
        if !self.lazy {
            self.names.add_text(&record.name, &record.value);
        }
        Ok(())
    }

    async fn remove(&self, _: &Zone, record: &Record) -> Result<()> {
        if self.stuck {
            return Err(Error::conflict("Not now."));
        }
        self.names.remove_text(&record.name, &record.value);
        Ok(())
    }
}

/// Gives certificates to whoever can change the DNS.
struct Authority {
    container: String,
    dir: tempfile::TempDir,
    port: u16,
}

impl Authority {
    async fn start(dns: SocketAddr) -> Self {
        // Another test can take a free port before this one uses it.
        for _ in 0..4 {
            if let Ok(authority) = Self::try_start(dns).await {
                return authority;
            }
        }
        Self::try_start(dns).await.unwrap_or_else(|why| panic!("it did not start: {why}"))
    }

    /// Or what it said.
    async fn try_start(dns: SocketAddr) -> std::result::Result<Self, String> {
        let container = new_id("podnest-test-acme");
        let dir = tempfile::tempdir().unwrap();
        let free = || TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (port, plain) = (free(), free());
        let config = format!(
            "{{\n admin off\n skip_install_trust\n http_port {plain}\n https_port {port}\n}}\n\
             https://localhost:{port} {{\n bind 127.0.0.1\n tls internal\n acme_server {{\n \
             resolvers {dns}\n challenges dns-01\n lifetime 24h\n allow_wildcard_names\n }}\n}}\n"
        );
        std::fs::write(dir.path().join("Caddyfile"), config).unwrap();
        let file = format!("{}:/etc/caddy/Caddyfile:ro", dir.path().join("Caddyfile").display());
        docker(&[
            "run",
            "-d",
            "--name",
            &container,
            "--network",
            "host",
            "-v",
            &file,
            "caddy:2.11.9-alpine",
        ]);
        let authority = Self { container, dir, port };
        let from = format!("{}:/data/caddy/pki/authorities/local/root.crt", authority.container);
        let to = authority.root();
        for _ in 0..100 {
            // Whoever has its port could answer in its place, or never.
            if runs(&authority.container) == Some(false) {
                break;
            }
            let copied = Command::new("docker").args(["cp", &from, to.to_str().unwrap()]).output();
            if copied.unwrap().status.success() && authority.answers().await {
                return Ok(authority);
            }
            sleep(Duration::from_millis(100)).await;
        }
        let said = Command::new("docker").args(["logs", &authority.container]).output().unwrap();
        Err(String::from_utf8_lossy(&said.stderr).into_owned())
    }

    /// An open port is not enough: its own certificate may come a moment later.
    async fn answers(&self) -> bool {
        let root = reqwest::Certificate::from_pem(&std::fs::read(self.root()).unwrap());
        let client = root.and_then(|root| {
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .tls_certs_only([root])
                .build()
        });
        let Ok(client) = client else { return false };
        let answer = client.get(self.acme().directory).send().await;
        answer.is_ok_and(|answer| answer.status().is_success())
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root.crt")
    }

    fn acme(&self) -> Acme {
        Acme {
            directory: format!("https://localhost:{}/acme/local/directory", self.port),
            root: Some(self.root()),
            wait: Duration::from_secs(2),
        }
    }
}

impl Drop for Authority {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", "-v", &self.container]).output();
    }
}

struct Install {
    world: World,
    names: Names,
    authority: Authority,
    /// The values of all records that somebody wanted.
    asked: Arc<Mutex<Vec<String>>>,
}

impl Install {
    async fn new() -> Self {
        let mut world = World::new().await;
        let (names, address) = Names::start().await;
        let authority = Authority::start(address).await;
        world.config.tls_internal = false;
        let dns = Dns::only(address);
        let (port, secure_port) = (world.caddy_at(80).port(), world.caddy_at(443).port());
        let acme = authority.acme();
        world.see(Outside { dns, acme, port, secure_port, anywhere: true, ..Outside::default() });
        Self { world, names, authority, asked: Arc::default() }
    }

    async fn connect(&self, zone: &'static str, lazy: bool) -> String {
        let token = new_id("token");
        let account = Account {
            names: self.names.clone(),
            zone,
            lazy,
            stuck: false,
            asked: self.asked.clone(),
        };
        ACCOUNTS.lock().unwrap().insert(token.clone(), account);
        let settings = BTreeMap::from([("token".to_owned(), Some(Secret::from(token)))]);
        let (team, provider) = (self.world.team.id.clone(), "stand-in".to_owned());
        let name = "Our DNS".to_owned();
        let new = CreateConnection::new(team, ConnectionKind::Dns, provider, name, settings);
        self.world.act(new).await.id
    }

    /// Changes the accounts of this install only, because the tests run side by side.
    fn change_accounts(&self, change: impl Fn(&mut Account)) {
        let mut all = ACCOUNTS.lock().unwrap();
        all.values_mut().filter(|one| Arc::ptr_eq(&one.asked, &self.asked)).for_each(change);
    }

    async fn look(&self) -> Option<Wildcard> {
        look_after_wildcard(&self.world.engine).await.unwrap();
        wildcard(self.world.cx.db.read()).await.unwrap()
    }

    /// Like a browser that trusts the authority.
    async fn visit(&self, host: &str) -> Result<String, reqwest::Error> {
        let root = std::fs::read(self.authority.root()).unwrap();
        let address = self.world.caddy_at(443);
        let client = reqwest::Client::builder()
            .no_proxy()
            .resolve(host, address)
            .tls_certs_only([reqwest::Certificate::from_pem(&root)?])
            .build()?;
        let answer = client.get(format!("https://{host}:{}/", address.port())).send().await?;
        answer.text().await
    }
}

const CHALLENGE: &str = "_acme-challenge.apps.test";

#[test]
fn a_dns_account_gives_all_addresses_of_the_apps_domain_one_certificate() {
    run(async {
        let install = Install::new().await;
        assert_eq!(install.look().await, None, "nobody connected a DNS account");
        assert!(!install.world.engine.has_wildcard("srv_local").await.unwrap());

        install.connect("other.test", false).await;
        let connection = install.connect("test", false).await;
        let first = install.look().await.unwrap();
        assert_eq!(first.problem, None);
        assert!(install.world.engine.has_wildcard("srv_local").await.unwrap());
        assert_eq!(install.names.texts(CHALLENGE), 0, "the record is not needed any more");

        let app = install.world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        assert_eq!(install.visit("shop.apps.test").await.unwrap(), "hello");

        // The addresses of single deploys share it. `web` is not here to say which deploy it is.
        let deploy =
            install.visit("shop-aaaaaaaaaa.apps.test").await.expect("a trusted certificate");
        assert_ne!(deploy, "There is no site here.");

        // Nothing to do until it gets old.
        assert_eq!(install.look().await.unwrap(), first);
        install.world.team.clock.advance(Duration::from_secs(17 * 60 * 60));
        let second = install.look().await.unwrap();
        assert!(second.expires_at > first.expires_at, "{second:?}");
        assert_eq!(install.visit("shop.apps.test").await.unwrap(), "hello");

        // Without the account it stays until its end. Then Caddy asks for single ones again.
        install.world.wants(json!(["server.*"])).await;
        install.world.act(DeleteConnection { id: connection }).await;
        install.world.team.clock.advance(Duration::from_secs(3 * 60 * 60));
        let third = install.look().await.unwrap();
        assert!(third.problem.unwrap().contains("DNS account"));
        for _ in 0..3 {
            check_own(&install.world.engine).await.unwrap();
            install.world.team.clock.advance(Duration::from_secs(30 * 60));
        }
        let told = install.world.told_of("server.star_certificate").await;
        let [notice] = &told[..] else { panic!("{told:?}") };
        assert_eq!(notice["title"], "The certificate for *.apps.test is not renewed");
        assert!(notice["text"].as_str().unwrap().contains("DNS account"), "{notice}");
        install.world.team.clock.advance(Duration::from_secs(14 * 60 * 60));
        install.look().await.unwrap();
        assert!(!install.world.engine.has_wildcard("srv_local").await.unwrap());
    });
}

#[test]
fn a_refusal_is_explained_and_not_repeated_at_once() {
    run(async {
        let install = Install::new().await;
        install.connect("other.test", false).await;
        let problem = install.look().await.unwrap().problem.unwrap();
        assert!(problem.contains("apps.test") && problem.contains("Our DNS"), "{problem}");

        install.connect("apps.test", true).await;
        // A new account is a reason to try at once.
        let wrong = install.look().await.unwrap();
        let problem = wrong.problem.clone().unwrap();
        assert!(problem.contains("Let's Encrypt") && problem.contains(CHALLENGE), "{problem}");
        assert_eq!(install.look().await.unwrap(), wrong);
        assert!(!install.world.engine.has_wildcard("srv_local").await.unwrap());

        // The provider works again.
        install.change_accounts(|account| account.lazy = false);
        assert_eq!(install.look().await.unwrap(), wrong, "it is too early");
        install.world.team.clock.advance(Duration::from_secs(60 * 60));
        assert_eq!(install.look().await.unwrap().problem, None);
        assert!(install.world.engine.has_wildcard("srv_local").await.unwrap());
    });
}

#[test]
fn a_record_of_a_run_that_was_cut_off_is_removed() {
    run(async {
        let install = Install::new().await;
        install.connect("test", true).await;
        let engine = install.world.engine.clone();
        let task = tokio::spawn(async move { look_after_wildcard(&engine).await });
        let left = loop {
            let last = install.asked.lock().unwrap().last().cloned();
            match last {
                Some(value) => break value,
                None => sleep(Duration::from_millis(20)).await,
            }
        };
        // It waits for the record to show up now.
        task.abort();
        let _ = task.await;
        install.names.add_text(CHALLENGE, &left);
        install.world.team.clock.advance(Duration::from_secs(60 * 60));
        install.look().await;
        assert_eq!(install.names.texts(CHALLENGE), 0);
    });
}

/// The server of the tests belongs to this team from now on.
async fn give_server_to(world: &World, team_id: &str) {
    let tx = world.cx.db.begin_write().await.unwrap();
    let change = servers::ActiveModel {
        id: Set("srv_local".to_owned()),
        team_id: Set(Some(team_id.to_owned())),
        ..Default::default()
    };
    change.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn a_server_of_another_team_never_gets_the_key() {
    run(async {
        let install = Install::new().await;
        let (world, engine) = (&install.world, &install.world.engine);
        install.connect("test", false).await;
        assert_eq!(install.look().await.unwrap().problem, None);
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        assert!(world.caddy_config().contains("load_pem"));

        let other = Team::add(&world.cx, "other").await;
        give_server_to(world, &other.id).await;
        engine.apply_routes("srv_local").await.unwrap();
        let config = world.caddy_config();
        assert!(config.contains("shop.apps.test") && !config.contains("load_pem"));
        assert!(!config.contains("PRIVATE KEY"));
        assert!(!engine.has_wildcard("srv_local").await.unwrap());

        give_server_to(world, &world.team.id).await;
        engine.apply_routes("srv_local").await.unwrap();
        assert!(world.caddy_config().contains("load_pem"));
        assert!(engine.has_wildcard("srv_local").await.unwrap());
    });
}

#[test]
fn a_record_that_cannot_be_removed_is_no_obstacle() {
    run(async {
        let install = Install::new().await;
        install.connect("test", false).await;
        let asked = || install.asked.lock().unwrap().len();
        install.change_accounts(|account| account.stuck = true);
        let first = install.look().await.unwrap();
        let left = || (install.names.texts(CHALLENGE), asked());
        assert_eq!((&first.problem, left()), (&None, (1, 1)));

        // It is tried again later, without asking for another certificate.
        install.change_accounts(|account| account.stuck = false);
        assert_eq!(install.look().await.unwrap(), first, "it is too early");
        let hours =
            |hours: u64| install.world.team.clock.advance(Duration::from_secs(hours * 3600));
        hours(1);
        let same = install.look().await.unwrap();
        assert_eq!((same.expires_at, same.failed, left()), (first.expires_at, 0, (0, 1)));

        // The clock is ahead of the authority from here on, so every new one is old at once.
        install.change_accounts(|account| account.stuck = true);
        hours(17);
        for tries in 1..3 {
            let new = install.look().await.unwrap();
            assert_eq!((new.problem, left()), (None, (tries, tries + 1)));
            hours(1);
        }
    });
}

#[test]
fn a_certificate_that_cannot_be_read_stops_no_site() {
    run(async {
        let install = Install::new().await;
        let world = &install.world;
        install.connect("test", false).await;
        install.look().await;
        let tx = world.cx.db.begin_write().await.unwrap();
        let broken = settings::ActiveModel {
            value_sealed: Set(Some("broken".to_owned().into())),
            ..Default::default()
        };
        settings::Entity::update_many()
            .set(broken)
            .filter(settings::Column::Key.eq(WILDCARD))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        world.engine.apply_routes("srv_local").await.unwrap();
        assert!(!world.engine.has_wildcard("srv_local").await.unwrap());
        assert_eq!(install.look().await.unwrap().problem, None);
        assert!(world.engine.has_wildcard("srv_local").await.unwrap(), "it got a new one");
    });
}

const STAR: &str = "*.shop.test";
const STAR_CHALLENGE: &str = "_acme-challenge.shop.test";

impl Install {
    /// What a person reads at the domain, after everything had its turn.
    async fn problem(&self, id: &str) -> Option<String> {
        let engine = &self.world.engine;
        let row = domains::Entity::find_by_id(id).one(self.world.cx.db.read()).await;
        let service_id = row.unwrap().unwrap().service_id;
        look(engine, Some(&service_id)).await.unwrap();
        look_after_records(engine, None).await.unwrap();
        look_after_stars(engine).await.unwrap();
        self.world.team.clock.advance(Duration::from_secs(5 * 60));
        look(engine, Some(&service_id)).await.unwrap();
        checks(self.world.cx.db.read(), [id]).await.unwrap().remove(id).unwrap().problem
    }
}

#[test]
fn a_person_lets_podnest_get_the_certificate_of_a_star() {
    run(async {
        let install = Install::new().await;
        let world = &install.world;
        let (shop, www) = (world.app("shop").await, world.app("www").await);
        for (app, text) in [(&shop, "every name"), (&www, "the exact name")] {
            app.push_text(text);
            app.deploy().await;
        }
        www.domain("www.shop.test").await;
        install.names.leads(STAR, &[&world.caddy_at(443).ip().to_string()]);
        install.connect("shop.test", false).await;
        let id = world.act(CreateDomain::new(&shop.id, STAR)).await.id;

        // An account is there, but nobody chose that Podnest may use it.
        let problem = install.problem(&id).await.unwrap();
        assert!(problem.contains("has no certificate") && problem.contains("shop.test"));
        assert!(install.asked.lock().unwrap().is_empty());
        let config = world.caddy_config();
        assert!(config.contains("skip_certificates"), "Caddy would ask for it for ever");

        let get = || GetCertificate { id: id.clone() };
        world.act(get()).await;
        assert_eq!(install.problem(&id).await, None);
        assert_eq!(install.names.texts(STAR_CHALLENGE), 0, "the record is not needed any more");
        assert_eq!(install.visit("blue.shop.test").await.unwrap(), "every name");
        assert_eq!(install.visit("www.shop.test").await.unwrap(), "the exact name");
        assert_ne!(install.visit("a.blue.shop.test").await.ok().as_deref(), Some("every name"));
        assert!(!world.caddy_config().contains("skip_certificates"));

        // It gets a new one in time, and no other one before that.
        let asked = || install.asked.lock().unwrap().len();
        let first = asked();
        install.problem(&id).await;
        assert_eq!(asked(), first);
        world.team.clock.advance(Duration::from_secs(17 * 60 * 60));
        assert_eq!(install.problem(&id).await, None);
        assert_eq!(install.visit("red.shop.test").await.unwrap(), "every name");

        world.act(StopCertificate { id: id.clone() }).await;
        assert!(install.problem(&id).await.unwrap().contains("has no certificate"));
        assert!(!world.caddy_config().contains("PRIVATE KEY"));
        let left =
            settings::Entity::find().filter(settings::Column::Key.starts_with("domain_star"));
        assert!(left.all(world.cx.db.read()).await.unwrap().is_empty());
        install.visit("blue.shop.test").await.unwrap_err();
    });
}

/// At home or in a VPN, where nobody from outside reaches the ports 80 and 443.
#[test]
fn a_single_name_gets_its_certificate_through_the_dns_if_a_person_chooses_it() {
    run(async {
        let mut install = Install::new().await;
        install.names.leads("deploy.test", &["127.0.0.99"]);
        install.world.config.dashboard_domain = Some("deploy.test".into());
        let outside = install.world.engine.outside.clone();
        install.world.see(outside);
        let world = &install.world;
        let shop = world.app("shop").await;
        shop.push_text("only inside");
        shop.deploy().await;
        install.names.leads("app.shop.test", &["127.0.0.99"]);
        install.connect("shop.test", false).await;
        let id = world.act(CreateDomain::new(&shop.id, "app.shop.test")).await.id;
        let problem = install.problem(&id).await.unwrap();
        assert!(problem.contains("private address"), "{problem}");
        assert!(install.asked.lock().unwrap().is_empty(), "nobody chose it");

        world.act(GetCertificate { id: id.clone() }).await;
        install.problem(&id).await;
        assert_eq!(install.problem(&id).await, None);
        assert_eq!(install.names.texts("_acme-challenge.app.shop.test"), 0);
        assert_eq!(install.visit("app.shop.test").await.unwrap(), "only inside");
        // It is for this name alone.
        install.visit("blue.app.shop.test").await.unwrap_err();

        // It gets a new one in time.
        world.team.clock.advance(Duration::from_secs(17 * 60 * 60));
        assert_eq!(install.problem(&id).await, None);
        assert_eq!(install.visit("app.shop.test").await.unwrap(), "only inside");

        world.act(StopCertificate { id: id.clone() }).await;
        install.problem(&id).await;
        assert!(!world.caddy_config().contains("PRIVATE KEY"));
    });
}

#[test]
fn a_base_domain_gives_the_apps_of_one_environment_a_name_and_the_certificate() {
    run(async {
        let install = Install::new().await;
        let world = &install.world;
        // The star belongs to another team than the one of the install, whose names these are not.
        let other = Team::add(&world.cx, "other").await;
        let web = world.app("web").await;
        let (one, two) = (world.app("one").await, world.app("two").await);
        for (app, text) in [(&web, "the star"), (&one, "first"), (&two, "second")] {
            app.push_text(text);
            app.deploy().await;
        }
        install.names.leads(STAR, &[&world.caddy_at(443).ip().to_string()]);
        install.connect("shop.test", false).await;
        let id = world.act(CreateDomain::new(&web.id, STAR)).await.id;
        install.names.only_text("_podnest.shop.test", &proof_value(&world.team.id));
        install.problem(&id).await;
        world.act(GetCertificate { id: id.clone() }).await;
        assert_eq!(install.problem(&id).await, None);

        // `two` is in a project of its own.
        let mine = CreateProject::new(&world.team.id, "Mine");
        let project = world.act(mine).await.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(world.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        move_service(world, &two.id, |service| service.environment_id = Set(environment.id)).await;
        let scope = Scope::Environment(world.environment.clone());
        world.act(SetBaseDomain { scope, domain_id: Some(id.clone()) }).await;
        world.finish().await;
        assert_eq!(install.visit("one.shop.test").await.unwrap(), "first");
        assert_eq!(install.visit("web.shop.test").await.unwrap(), "the star");
        assert_eq!(install.visit("two.shop.test").await.unwrap(), "the star", "not for this one");

        // A domain that a person added wins.
        web.domain("one.shop.test").await;
        world.engine.apply_routes("srv_local").await.unwrap();
        assert_eq!(install.visit("one.shop.test").await.unwrap(), "the star");

        // The same for a team that is not the one of the install: its names keep the certificate.
        give_to(world, &web.id, &other).await;
        give_to(world, &one.id, &other).await;
        let theirs = world.service(&one.id).await.environment_id;
        let sites = || podnest_engine::sites::of(&world.engine, "srv_local");
        let has = async |host: &str| sites().await.unwrap().iter().any(|site| site.host == host);
        assert!(!has("web.shop.test").await, "the star went to another team");
        let set = SetBaseDomain { scope: Scope::Environment(theirs), domain_id: Some(id.clone()) };
        podnest_actions::run(&world.cx, &other.owner, set).await.unwrap();
        world.engine.apply_routes("srv_local").await.unwrap();
        assert!(has("one.shop.test").await);
        let db = world.cx.db.read();
        let bases = Bases::load(db).await.unwrap();
        // `podnest` could be the dashboard, and no app there has that name.
        let hosts = ["one.shop.test", "podnest.shop.test", "two.shop.test"];
        let teams = bases.teams_of(db, hosts).await.unwrap();
        assert_eq!(teams, [("one.shop.test".to_owned(), other.id.clone())].into());
    });
}

#[test]
fn a_person_who_chooses_again_does_not_wait() {
    run(async {
        let install = Install::new().await;
        let world = &install.world;
        let shop = world.app("shop").await;
        shop.push_text("hello");
        shop.deploy().await;
        install.names.leads(STAR, &[&world.caddy_at(443).ip().to_string()]);
        install.connect("shop.test", true).await;
        let id = world.act(CreateDomain::new(&shop.id, STAR)).await.id;
        install.problem(&id).await;
        world.act(GetCertificate { id: id.clone() }).await;
        assert!(install.problem(&id).await.is_some(), "the record never shows up");
        install.change_accounts(|account| account.lazy = false);
        let asked = || install.asked.lock().unwrap().len();
        let first = asked();
        look_after_stars(&world.engine).await.unwrap();
        assert_eq!(asked(), first, "it is too early");

        world.act(StopCertificate { id: id.clone() }).await;
        look_after_stars(&world.engine).await.unwrap();
        world.act(GetCertificate { id: id.clone() }).await;
        assert_eq!(install.problem(&id).await, None);
    });
}

#[test]
fn a_star_gives_no_certificate_to_the_visitors_of_another_team() {
    run(async {
        let install = Install::new().await;
        let world = &install.world;
        let other = Team::add(&world.cx, "other").await;
        let (shop, theirs) = (world.app("shop").await, world.app("theirs").await);
        for app in [&shop, &theirs] {
            app.push_text("hello");
            app.deploy().await;
        }
        install.names.leads(STAR, &[&world.caddy_at(443).ip().to_string()]);
        install.connect("shop.test", false).await;
        let id = world.act(CreateDomain::new(&shop.id, STAR)).await.id;
        let problem = install.problem(&id).await.unwrap();
        assert!(problem.contains("_podnest.shop.test"), "{problem}");

        install.names.only_text("_podnest.shop.test", &proof_value(&world.team.id));
        install.problem(&id).await;
        world.act(GetCertificate { id: id.clone() }).await;
        assert_eq!(install.problem(&id).await, None);
        assert_eq!(install.visit("blue.shop.test").await.unwrap(), "hello");

        // The other team shows later that a name below it is its own.
        give_to(world, &theirs.id, &other).await;
        theirs.domain("theirs.shop.test").await;
        world.engine.apply_routes("srv_local").await.unwrap();
        assert!(!world.caddy_config().contains("PRIVATE KEY"));
        let problem = install.problem(&id).await.unwrap();
        assert!(problem.contains("another team"), "{problem}");
    });
}

/// The service is in a project of this team from now on.
async fn give_to(world: &World, service_id: &str, team: &Team) {
    let new = CreateProject::new(&team.id, "Theirs");
    let made = podnest_actions::run(&world.cx, &team.owner, new).await.unwrap();
    let podnest_actions::Outcome::Done { value, .. } = made else { panic!("it waits") };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(value.id))
        .one(world.cx.db.read())
        .await;
    move_service(world, service_id, |service| {
        service.environment_id = Set(environment.unwrap().unwrap().id);
    })
    .await;
}

async fn move_service(
    world: &World,
    service_id: &str,
    change: impl FnOnce(&mut services::ActiveModel),
) {
    let tx = world.cx.db.begin_write().await.unwrap();
    let mut service =
        services::ActiveModel { id: Set(service_id.to_owned()), ..Default::default() };
    change(&mut service);
    service.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn the_key_of_a_star_is_only_where_its_app_is() {
    run(async {
        let install = Install::new().await;
        let world = &install.world;
        let shop = world.app("shop").await;
        shop.push_text("hello");
        shop.deploy().await;
        install.names.leads(STAR, &[&world.caddy_at(443).ip().to_string()]);
        install.connect("shop.test", false).await;
        let id = world.act(CreateDomain::new(&shop.id, STAR)).await.id;
        install.problem(&id).await;
        world.act(GetCertificate { id: id.clone() }).await;
        assert_eq!(install.problem(&id).await, None);
        assert!(world.caddy_config().contains("PRIVATE KEY"));

        // The app runs somewhere else from now on.
        let tx = world.cx.db.begin_write().await.unwrap();
        let elsewhere = servers::ActiveModel {
            id: Set("srv_other".into()),
            team_id: Set(Some(world.team.id.clone())),
            name: Set("Other".into()),
            kind: Set(ServerKind::Ssh),
            status: Set("online".into()),
            ..Default::default()
        };
        servers::Entity::insert(elsewhere).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        move_service(world, &shop.id, |service| service.server_id = Set("srv_other".into())).await;
        world.engine.apply_routes("srv_local").await.unwrap();
        assert!(!world.caddy_config().contains("PRIVATE KEY"));
    });
}
