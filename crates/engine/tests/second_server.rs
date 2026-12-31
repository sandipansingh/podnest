//! Whole deploys to a second server, over SSH. They need Docker.

mod machine;
mod world;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use machine::{CADDY, Machine, there};
use podnest_actions::areas::{
    databases::{CreateDatabase, NewDatabase},
    deploys::Rollback,
    gate::SetLoginGate,
    servers::{AddServer, CheckServer, OFFLINE, ONLINE},
};
use podnest_core::{Result as Answer, Secret};
use podnest_db::{entities::servers, kinds::DeployState, sea_orm::EntityTrait, testing::both};
use podnest_engine::{
    Engine, databases::tunnel, host::Host, monitoring::Hosts, repair::repair, servers::Places,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::sleep,
};
use world::{World, docker, run};

/// The cookie of somebody who may open the app.
const PASS: &str = "__Host-podnest_gate=good";

/// Answers like the gate of `web` does.
struct Web {
    address: String,
    service: Arc<Mutex<String>>,
}

impl Web {
    async fn start() -> Self {
        let service = Arc::<Mutex<String>>::default();
        let known = service.clone();
        let check = async move |headers: HeaderMap| {
            let is = |name: &str, value: &str| headers.get(name).is_some_and(|it| it == value);
            assert!(is("host", "shop.example.com") && is("x-forwarded-uri", "/"), "{headers:?}");
            assert!(headers.contains_key("x-forwarded-for"));
            let own = is("x-podnest-service", &known.lock().unwrap());
            if own && is("cookie", PASS) {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::UNAUTHORIZED
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let app = Router::new().route("/api/v1/gate/check", get(check));
        tokio::spawn(async { axum::serve(listener, app).await });
        Self { address, service }
    }

    fn answer_for(&self, service_id: &str) {
        service_id.clone_into(&mut self.service.lock().unwrap());
    }
}

struct Second {
    id: String,
    machine: Machine,
    places: Places,
    environment: String,
    web: Web,
    _folder: tempfile::TempDir,
}

impl Second {
    /// Adds it and has it checked, all through the queue like a person does.
    async fn join(world: &mut World, user: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (machine, mut places) = Machine::with_places(folder.path()).await;
        let web = Web::start().await;
        places.web.clone_from(&web.address);
        world.restart_with(places.clone());
        let key: Secret = machine.login(user).await.private_key;
        let port = machine.port.into();
        let add = AddServer::new(None, "Second", "127.0.0.1", port, user, Some(key)).unwrap();
        let id = world.act(add).await.id;
        world.act(CheckServer { id: id.clone() }).await;
        world.finish().await;
        let environment = world.environment.clone();
        let second = Self { id, machine, places, environment, web, _folder: folder };
        assert_eq!(second.status(world).await, ONLINE);
        second
    }

    /// Whether its SSH server has the socket open that leads to `web`.
    fn has_gate(&self) -> bool {
        docker(&["exec", &self.machine.name, "cat", "/proc/net/unix"]).contains("web.sock")
    }

    async fn status(&self, world: &World) -> String {
        let row = servers::Entity::find_by_id(&self.id).one(world.cx.db.read()).await;
        row.unwrap().unwrap().status
    }

    /// What a visitor of this server gets. Asked from there, because the ports of another Docker
    /// may not be open here.
    fn visit(&self, host: &str) -> String {
        self.try_visit(host, "").unwrap()
    }

    fn try_visit(&self, host: &str, cookie: &str) -> Result<String, String> {
        let format = format!(
            "{{{{(index .NetworkSettings.Networks {:?}).IPAddress}}}}",
            self.places.network
        );
        let address = there(&["inspect", "-f", &format, &self.places.caddy]).unwrap();
        let (name, url) = (format!("{host}:{address}"), format!("https://{host}/"));
        let cookie = format!("Cookie: {cookie}");
        let ask = ["wget", "-qO-", "-T", "10", "--no-check-certificate", "--header", &cookie, &url];
        let run = ["run", "--rm", "--network", &self.places.network, "--add-host", &name, CADDY];
        there(&[&run[..], &ask].concat())
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        there(&["rm", "-fv", &self.places.caddy]).ok();
        let label = format!("label=dev.podnest.environment={}", self.environment);
        for id in there(&["ps", "-aq", "--filter", &label]).unwrap_or_default().split_whitespace() {
            there(&["rm", "-fv", id]).ok();
        }
        let volumes = there(&["volume", "ls", "-q", "--filter", &label]).unwrap_or_default();
        for volume in volumes.lines() {
            there(&["volume", "rm", volume]).ok();
        }
        there(&["network", "rm", &format!("podnest-{}", self.environment)]).ok();
        there(&["network", "rm", &self.places.network]).ok();
    }
}

#[test]
fn an_app_deploys_to_a_second_server() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app_on(&second.id, "shop").await;
        app.domain("shop.example.com").await;
        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(second.visit("shop.example.com"), "version one");
        // The image went over SSH, and the app runs there.
        assert!(there(&["ps", "--format", "{{.Names}}"]).unwrap().contains(&one.id));
        // Podnest's own server knows nothing of it.
        assert!(world.visit("shop.example.com", "/").await.map_or(true, |(code, _)| code != 200));

        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(second.visit("shop.example.com"), "version two");

        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert_eq!(second.visit("shop.example.com"), "version one");

        // A crash, or somebody who removes it by hand.
        there(&["rm", "-f", &one.id]).unwrap();
        let started = repair(&world.engine).await.unwrap().started;
        assert_eq!(started, std::slice::from_ref(&one.id));
        assert_eq!(second.visit("shop.example.com"), "version one");

        // A full disk or a power cut left only half of what Caddy saved.
        let saved = "/config/caddy/autosave.json";
        let cut = format!("head -c 300 {saved} >/tmp/half && cat /tmp/half >{saved}");
        there(&["exec", &second.places.caddy, "sh", "-c", &cut]).unwrap();
        there(&["restart", "-t", "0", &second.places.caddy]).unwrap();
        let start = Instant::now();
        while second.try_visit("shop.example.com", "") != Ok("version one".to_owned()) {
            assert!(start.elapsed() < Duration::from_secs(30), "the sites stay away");
            repair(&world.engine).await.ok();
            sleep(Duration::from_millis(200)).await;
        }

        // The login gate closes it there too, and asks `web` back here.
        second.web.answer_for(&app.id);
        world.act(SetLoginGate { service_id: app.id.clone(), on: true }).await;
        world.finish().await;
        let closed = second.try_visit("shop.example.com", "").unwrap_err();
        assert!(closed.contains("401"), "{closed}");
        assert_eq!(second.try_visit("shop.example.com", PASS).unwrap(), "version one");

        // The connection breaks. While nobody can be asked, nobody gets in.
        second.machine.signal_connections("KILL");
        let start = Instant::now();
        while let Err(closed) = second.try_visit("shop.example.com", PASS) {
            assert!(closed.contains("502"), "{closed}");
            assert!(start.elapsed() < Duration::from_secs(60), "it stays closed");
        }
        assert!(second.try_visit("shop.example.com", "").is_err());

        assert!(second.has_gate());
        world.act(SetLoginGate { service_id: app.id.clone(), on: false }).await;
        world.finish().await;
        assert_eq!(second.visit("shop.example.com"), "version one");
        // What is off uses nothing.
        for _ in 0..50 {
            if !second.has_gate() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("the way to web is still open");
    }));
}

#[test]
fn a_lost_server_does_not_stop_the_others() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "deploy").await;
        let (here, away) = (world.app("here").await, world.app_on(&second.id, "away").await);
        away.push_text("away");
        away.domain("shop.example.com").await;
        assert_eq!(away.deploy().await.state, DeployState::Ready);
        // Without the root user, the way back to `web` works too.
        second.web.answer_for(&away.id);
        world.act(SetLoginGate { service_id: away.id.clone(), on: true }).await;
        world.finish().await;
        assert_eq!(second.try_visit("shop.example.com", PASS).unwrap(), "away");
        assert!(second.try_visit("shop.example.com", "").unwrap_err().contains("401"));

        docker(&["stop", "-t", "1", &second.machine.name]);
        for _ in 0..4 {
            world.engine.servers.look().await.unwrap();
            world.team.clock.advance(Duration::from_secs(30));
        }
        assert_eq!(second.status(&world).await, OFFLINE);
        // Deploys here go on, and the checks do not complain every minute.
        here.push_text("here");
        assert_eq!(here.deploy().await.state, DeployState::Ready);
        assert_eq!(here.visit("/").await, (200, "here".into()));
        repair(&world.engine).await.unwrap();
        // A deploy to the lost one ends with a reason.
        away.push_text("again");
        let failed = away.deploy().await;
        assert_eq!(failed.state, DeployState::Failed);
        assert!(failed.reason.unwrap().contains("127.0.0.1"));

        docker(&["start", &second.machine.name]);
        second.machine.wait().await;
        world.engine.servers.look().await.unwrap();
        assert_eq!(second.status(&world).await, ONLINE);
        assert_eq!(away.deploy().await.state, DeployState::Ready);
    });
}

struct All(Arc<Engine>);

#[async_trait::async_trait]
impl Hosts for All {
    async fn host(&self, server_id: &str) -> Answer<Arc<dyn Host>> {
        self.0.servers.host(server_id).await
    }
}

/// Opens a tunnel and asks PostgreSQL for TLS. Returns the status of the tunnel and the answer.
async fn ask_through_tunnel(address: &str, path: &str) -> (String, Option<u8>) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let ask = format!(
        "GET {path} HTTP/1.1\r\nHost: engine\r\nConnection: upgrade\r\nUpgrade: tcp\r\n\r\n"
    );
    stream.write_all(ask.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let status = String::from_utf8(head).unwrap().split(' ').nth(1).unwrap().to_owned();
    if status != "101" {
        return (status, None);
    }
    stream.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await.unwrap();
    (status, Some(stream.read_u8().await.unwrap()))
}

#[test]
fn a_tunnel_reaches_a_database_on_a_second_server() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "deploy").await;
        let new = NewDatabase {
            environment_id: world.environment.clone(),
            server_id: second.id.clone(),
            name: "Far DB".into(),
            engine: "postgres".into(),
            version: Some("17-alpine".into()),
            ..Default::default()
        };
        let id = world.act(CreateDatabase::new(new).unwrap()).await.id;
        world.finish().await;

        let servers = Arc::new(All(world.engine.clone()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let routes = tunnel::routes(servers, Default::default());
        tokio::spawn(async { axum::serve(listener, routes).await });
        let (_, found) =
            podnest_actions::areas::databases::connection(world.cx.db.read(), &id).await.unwrap();
        assert_eq!(found.server_id, second.id);
        let path = |server: &str| {
            let (name, environment) = (&found.host, &world.environment);
            format!(
                "/servers/{server}/databases/{id}/tunnel?name={name}&environment_id={environment}&port=5432"
            )
        };
        let (status, answer) = ask_through_tunnel(&address, &path(&second.id)).await;
        assert_eq!((status.as_str(), answer), ("101", Some(b'N')));
        assert_eq!(ask_through_tunnel(&address, &path("srv_missing")).await.0, "404");

        docker(&["stop", "-t", "1", &second.machine.name]);
        let (status, _) = ask_through_tunnel(&address, &path(&second.id)).await;
        assert_eq!(status, "409");
    });
}
