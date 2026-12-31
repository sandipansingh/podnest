//! The certificate for all addresses of the apps domain. Caddy can also give certificates like
//! Let's Encrypt does, so that is who gives them here. The DNS and the DNS provider are stand-ins.
//! They need Docker.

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
use podnest_actions::areas::{
    connections::{CreateConnection, DeleteConnection},
    domains::{Wildcard, wildcard},
};
use podnest_core::{Error, Result, Secret, new_id};
use podnest_db::kinds::ConnectionKind;
use podnest_engine::domains::{Acme, Dns, Outside, look_after_wildcard};
use podnest_integrations::{
    Field, Label, Provider,
    dns::{DnsProvider, Record, RecordKind, Zone},
};
use tokio::time::sleep;
use world::{Names, World, docker, run};

/// What each stand-in for a DNS provider writes to, by its token.
static ACCOUNTS: LazyLock<Mutex<HashMap<String, Account>>> = LazyLock::new(Mutex::default);

#[derive(Clone)]
struct Account {
    names: Names,
    zone: &'static str,
    /// Says yes, but writes nothing.
    lazy: bool,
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

    async fn put(&self, _: &Zone, record: &Record) -> Result<()> {
        assert_eq!(record.kind, RecordKind::Txt);
        self.asked.lock().unwrap().push(record.value.clone());
        if !self.lazy {
            self.names.add_text(&record.name, &record.value);
        }
        Ok(())
    }

    async fn remove(&self, _: &Zone, record: &Record) -> Result<()> {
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
        let container = new_id("podnest-test-acme");
        let dir = tempfile::tempdir().unwrap();
        let free = || TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (port, plain) = (free(), free());
        let config = format!(
            "{{\n admin off\n skip_install_trust\n http_port {plain}\n https_port {port}\n}}\n\
             https://localhost:{port} {{\n bind 127.0.0.1\n tls internal\n acme_server {{\n \
             resolvers {dns}\n challenges dns-01\n allow_wildcard_names\n }}\n}}\n"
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
            let copied = Command::new("docker").args(["cp", &from, to.to_str().unwrap()]).output();
            let open = std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
            if copied.unwrap().status.success() && open {
                return authority;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("it did not start: {}", docker(&["logs", &authority.container]));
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
        world.see(Outside { dns, acme: authority.acme(), ..Outside::default() });
        Self { world, names, authority, asked: Arc::default() }
    }

    async fn connect(&self, zone: &'static str, lazy: bool) -> String {
        let token = new_id("token");
        let account = Account { names: self.names.clone(), zone, lazy, asked: self.asked.clone() };
        ACCOUNTS.lock().unwrap().insert(token.clone(), account);
        let settings = BTreeMap::from([("token".to_owned(), Some(Secret::from(token)))]);
        let (team, provider) = (self.world.team.id.clone(), "stand-in".to_owned());
        let name = "Our DNS".to_owned();
        let new = CreateConnection::new(team, ConnectionKind::Dns, provider, name, settings);
        self.world.act(new).await.id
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

        // Nothing to do until it gets old.
        assert_eq!(install.look().await.unwrap(), first);
        install.world.team.clock.advance(Duration::from_secs(9 * 60 * 60));
        let second = install.look().await.unwrap();
        assert!(second.expires_at > first.expires_at, "{second:?}");
        assert_eq!(install.visit("shop.apps.test").await.unwrap(), "hello");

        // Without the account it stays until its end. Then Caddy asks for single ones again.
        install.world.act(DeleteConnection { id: connection }).await;
        install.world.team.clock.advance(Duration::from_secs(9 * 60 * 60));
        let third = install.look().await.unwrap();
        assert!(third.problem.unwrap().contains("DNS account"));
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
        for account in ACCOUNTS.lock().unwrap().values_mut() {
            account.lazy = false;
        }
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
