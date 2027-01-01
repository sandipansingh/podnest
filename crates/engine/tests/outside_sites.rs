//! Domains for programs that Podnest does not run, with a real Caddy. They need Docker.
//!
//! The program stands on "another machine" at 192.0.2.10, an address that is in no network of
//! Docker. Only Caddy knows the way there.

mod world;

use std::{
    net::UdpSocket,
    time::{Duration, Instant},
};

use podnest_actions::areas::outside_sites::{
    CreateOutsideSite, OutsideSite, Scheme, State, read, save_state, state,
};
use podnest_db::{
    entities::settings,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use podnest_engine::{
    domains::{Dns, Outside},
    outside_sites::look,
};
use reqwest::Client;
use serde_json::json;
use tokio::time::sleep;
use world::{Names, World, docker, run};

const SERVER: &str = "203.0.113.7";
const CADDY: &str = "caddy:2.11.9-alpine";
const PROGRAM: &str = "192.0.2.10";

async fn world() -> (World, Names) {
    let mut world = World::new().await;
    let (names, address) = Names::start().await;
    names.leads("deploy.test", &[SERVER]);
    world.config.dashboard_domain = Some("deploy.test".into());
    let (port, secure_port) = (world.caddy_at(80).port(), world.caddy_at(443).port());
    let dns = Dns::only(address);
    world.see(Outside { dns, port, secure_port, anywhere: true, ..Outside::default() });
    world.engine.apply_routes("srv_local").await.unwrap();
    (world, names)
}

/// A web server beside Caddy, which also has the address of the other machine.
struct Program(String);

impl Program {
    fn start(world: &World) -> Self {
        let serve = "mkdir /www && echo from outside > /www/index.html \
                     && exec httpd -f -p 8123 -h /www";
        Self::run(world, "busybox:1.37", serve)
    }

    /// One that only speaks HTTPS, and says by which name it was asked for.
    fn with_https(world: &World) -> Self {
        let serve = "printf 'https://:8123 {\\n tls internal {\\n on_demand\\n }\\n \
                     respond \"{http.request.hostport} {http.request.tls.server_name}\"\\n}\\n' > /Caddyfile \
                     && exec caddy run --config /Caddyfile";
        Self::run(world, CADDY, serve)
    }

    fn run(world: &World, image: &str, serve: &str) -> Self {
        let name = format!("{}-program", world.caddy());
        let network = world.caddy().replace("-caddy", "-base");
        let serve = format!("ip addr add {PROGRAM}/32 dev lo && {serve}");
        docker(&[
            "run",
            "-d",
            "--name",
            &name,
            "--network",
            &network,
            "--cap-add",
            "NET_ADMIN",
            image,
            "sh",
            "-c",
            &serve,
        ]);
        let program = Self(name);
        docker(&[
            "run",
            "--rm",
            "--network",
            &format!("container:{}", world.caddy()),
            "--cap-add",
            "NET_ADMIN",
            "busybox:1.37",
            "ip",
            "route",
            "add",
            PROGRAM,
            "via",
            &program.address(),
        ]);
        program
    }

    /// The one in Docker's network.
    fn address(&self) -> String {
        docker(&[
            "inspect",
            "-f",
            "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
            &self.0,
        ])
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        docker(&["rm", "-f", &self.0]);
    }
}

fn site(host: &str, address: &str) -> OutsideSite {
    OutsideSite {
        name: "Home".into(),
        host: host.into(),
        scheme: Scheme::Http,
        address: address.parse().unwrap(),
        port: 8123,
        gate: false,
    }
}

/// What a visitor gets. Without a site, Caddy has no certificate for the name.
async fn open(world: &World, host: &str) -> Option<(u16, String)> {
    let client = Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .resolve(host, world.caddy_at(443))
        .build()
        .unwrap();
    let url = format!("https://{host}:{}/", world.caddy_at(443).port());
    let answer = client.get(url).send().await.ok()?;
    Some((answer.status().as_u16(), answer.text().await.unwrap()))
}

/// The same, once Caddy made its certificate.
async fn opens(world: &World, host: &str) -> (u16, String) {
    for _ in 0..50 {
        if let Some(answer) = open(world, host).await {
            return answer;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("{host} does not open: {}", docker(&["logs", "--tail", "20", &world.caddy()]));
}

#[test]
fn a_domain_leads_to_a_program_on_another_machine_once_it_leads_here() {
    run(async {
        let (world, names) = world().await;
        let _program = Program::start(&world);
        let id = world.act(CreateOutsideSite::new(site("home.test", PROGRAM))).await.id;
        world.finish().await;
        let now = async || state(world.cx.db.read(), &id).await.unwrap();
        assert!(!now().await.active && now().await.problem.unwrap().contains("home.test"));
        assert_eq!(open(&world, "home.test").await, None);

        names.leads("home.test", &[SERVER]);
        look(&world.engine, Some(&id)).await.unwrap();
        assert_eq!((now().await.active, now().await.problem), (true, None));
        assert_eq!(opens(&world, "home.test").await, (200, "from outside\n".into()));
    });
}

#[test]
fn a_program_with_https_gets_the_name_that_the_visitor_asked_for() {
    run(async {
        let (world, names) = world().await;
        let _program = Program::with_https(&world);
        names.leads("home.test", &[SERVER]);
        let secure = OutsideSite { scheme: Scheme::Https, ..site("home.test", PROGRAM) };
        world.act(CreateOutsideSite::new(secure)).await;
        world.finish().await;
        let mut answer = opens(&world, "home.test").await;
        for _ in 0..50 {
            if answer.0 == 200 {
                break;
            }
            sleep(Duration::from_millis(100)).await;
            answer = opens(&world, "home.test").await;
        }
        // Its links and its sign-in are for this name.
        let port = world.caddy_at(443).port();
        assert_eq!(answer, (200, format!("home.test:{port} home.test")));
    });
}

#[test]
fn without_an_answer_from_the_dns_nobody_gets_in() {
    run(async {
        let (mut world, names) = world().await;
        names.leads("home.test", &[SERVER]);
        // It takes the questions and says nothing.
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let dns = Dns::only(silent.local_addr().unwrap());
        world.see(Outside { dns, anywhere: true, ..Outside::default() });
        // The public address of this server, which only the DNS knows.
        let id = world.act(CreateOutsideSite::new(site("home.test", SERVER))).await.id;
        let tx = world.cx.db.begin_write().await.unwrap();
        save_state(&tx, &id, &State { active: true, ..State::default() }).await.unwrap();
        tx.commit().await.unwrap();

        let started = Instant::now();
        world.engine.apply_routes("srv_local").await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(4), "the routes wait for no DNS");
        assert_eq!(opens(&world, "home.test").await.0, 503);
        look(&world.engine, Some(&id)).await.unwrap();
        world.engine.apply_routes("srv_local").await.unwrap();
        assert!(!world.caddy_config().contains(&format!("{SERVER}:8123")));
        assert_eq!(opens(&world, "home.test").await.0, 503);
        let problem = state(world.cx.db.read(), &id).await.unwrap().problem.unwrap();
        assert!(problem.contains("does not know yet"), "{problem}");
    });
}

#[test]
fn nothing_on_this_server_answers_whatever_the_database_says() {
    run(async {
        let (world, names) = world().await;
        let program = Program::start(&world);
        names.leads("home.test", &[SERVER]);
        let id = world.act(CreateOutsideSite::new(site("home.test", PROGRAM))).await.id;
        world.finish().await;
        assert_eq!(opens(&world, "home.test").await.0, 200);

        let gateway =
            docker(&["network", "inspect", "bridge", "-f", "{{(index .IPAM.Config 0).Gateway}}"]);
        // The first address of this computer that is not one of Docker's.
        let own = docker(&[
            "run",
            "--rm",
            "--network",
            "host",
            "busybox:1.37",
            "sh",
            "-c",
            "ip -4 route get 1.1.1.1 | sed -n 's/.* src \\([0-9.]*\\).*/\\1/p'",
        ]);
        for address in [
            &*program.address(),
            &gateway,
            &own,
            SERVER,
            "127.0.0.1",
            "169.254.169.254",
            "10.211.0.2",
        ] {
            // Past the action, which refuses some of them by itself.
            let tx = world.cx.db.begin_write().await.unwrap();
            settings::Entity::update_many()
                .col_expr(
                    settings::Column::Value,
                    Expr::value(json!(site("home.test", address)).to_string()),
                )
                .filter(settings::Column::Key.eq(format!("outside_site:{id}")))
                .exec(&*tx)
                .await
                .unwrap();
            save_state(&tx, &id, &State { active: true, ..State::default() }).await.unwrap();
            tx.commit().await.unwrap();
            let saved = read(world.cx.db.read(), &id).await.unwrap().unwrap();
            assert_eq!(saved.address.to_string(), address);

            // Another network of Docker is known at once, and the rest was looked up before.
            world.engine.apply_routes("srv_local").await.unwrap();
            let (status, text) = opens(&world, "home.test").await;
            assert_eq!(status, 503, "{address}: {text}");
            assert!(text.contains("This site is closed"), "{address}: {text}");
            assert!(!world.caddy_config().contains(&format!("{address}:8123")), "{address}");
            look(&world.engine, Some(&id)).await.unwrap();
            assert!(state(world.cx.db.read(), &id).await.unwrap().problem.is_some(), "{address}");
        }
    });
}
