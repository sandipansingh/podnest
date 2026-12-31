//! Domains of apps, from adding one to a visitor's answer, with a stand-in for the DNS of the
//! internet. They need Docker.

mod world;

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use hickory_resolver::proto::{
    op::{Message, ResponseCode},
    rr::{Name, RData, Record, RecordType, rdata},
};
use podnest_actions::areas::domains::{
    ACTIVE, ChangeDomain, Check, CreateDomain, DeleteDomain, WAITING, checks,
};
use podnest_db::{entities::domains, sea_orm::EntityTrait};
use podnest_engine::domains::{Dns, Outside, Silent, look};
use tokio::{net::UdpSocket, time::sleep};
use world::{World, run};

/// The public address of the server in these tests. Nobody can reach it.
const SERVER: &str = "203.0.113.7";

/// A DNS server that knows what a test tells it, for the usual server and the ones of a domain.
#[derive(Clone, Default)]
struct Names(Arc<Mutex<Known>>);

type Known = HashMap<(String, RecordType), Vec<RData>>;

impl Names {
    async fn start() -> (Self, SocketAddr) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let names = Self::default();
        let known = names.clone();
        tokio::spawn(async move {
            let mut buffer = [0; 4096];
            while let Ok((size, from)) = socket.recv_from(&mut buffer).await {
                if let Some(answer) = known.answer(&buffer[..size]) {
                    socket.send_to(&answer, from).await.ok();
                }
            }
        });
        (names, address)
    }

    fn set(&self, name: &str, kind: RecordType, data: Vec<RData>) {
        self.0.lock().unwrap().insert((name.to_owned(), kind), data);
    }

    /// Its A and AAAA records.
    fn leads(&self, name: &str, to: &[&str]) {
        let all: Vec<IpAddr> = to.iter().map(|ip| ip.parse().unwrap()).collect();
        let four =
            |ip: &IpAddr| if let IpAddr::V4(ip) = ip { Some(RData::A((*ip).into())) } else { None };
        let six = |ip: &IpAddr| {
            if let IpAddr::V6(ip) = ip { Some(RData::AAAA((*ip).into())) } else { None }
        };
        self.set(name, RecordType::A, all.iter().filter_map(four).collect());
        self.set(name, RecordType::AAAA, all.iter().filter_map(six).collect());
    }

    fn answer(&self, question: &[u8]) -> Option<Vec<u8>> {
        let question = Message::from_vec(question).ok()?;
        let query = question.queries.first()?.clone();
        let name = query.name().to_ascii().trim_end_matches('.').to_lowercase();
        let known = self.0.lock().unwrap();
        // A name that a test calls broken.
        if name.starts_with("silent") {
            return None;
        }
        let mut answer = question.into_response();
        let mut add = |name: &Name, data: &[RData]| {
            for data in data {
                answer.add_answer(Record::from_rdata(name.clone(), 60, data.clone()));
            }
        };
        match known.get(&(name.clone(), query.query_type())) {
            Some(data) => add(query.name(), data),
            None => {
                if let Some(alias) = known.get(&(name.clone(), RecordType::CNAME)) {
                    add(query.name(), alias);
                } else if !known.keys().any(|(there, _)| *there == name) {
                    answer.metadata.response_code = ResponseCode::NXDomain;
                }
            }
        }
        answer.to_vec().ok()
    }
}

/// A small install at `SERVER`, whose Caddy answers on this computer.
async fn world() -> (World, Names) {
    let mut world = World::new().await;
    let (names, address) = Names::start().await;
    names.leads("deploy.test", &[SERVER]);
    world.config.dashboard_domain = Some("deploy.test".into());
    let port = world.caddy_at(80).port();
    world.see(Outside { dns: Dns::only(address), port, anywhere: true });
    world.engine.apply_routes("srv_local").await.unwrap();
    (world, names)
}

async fn row(world: &World, id: &str) -> (String, Check) {
    let db = world.cx.db.read();
    let row = domains::Entity::find_by_id(id).one(db).await.unwrap().unwrap();
    (row.status, checks(db, [id]).await.unwrap().remove(id).unwrap_or_default())
}

#[test]
fn a_domain_goes_live_once_its_dns_leads_here() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;

        let id = world.act(CreateDomain::new(&app.id, "shop.test")).await.id;
        world.finish().await;
        let (status, check) = row(&world, &id).await;
        assert_eq!(status, WAITING);
        assert_eq!(check.record.as_deref(), Some("A shop.test 203.0.113.7"));
        assert!(check.problem.unwrap().contains("no DNS record yet"));
        assert!(world.visit("shop.test", "/").await.is_err(), "it has no certificate");

        // The person makes a mistake first.
        names.leads("shop.test", &["127.0.0.99"]);
        look(&world.engine, Some(&app.id)).await.unwrap();
        let (status, check) = row(&world, &id).await;
        assert_eq!(status, WAITING);
        let problem = check.problem.unwrap();
        assert!(problem.contains("127.0.0.99") && problem.contains(SERVER), "{problem}");

        // Through a proxy or another address of the same server.
        names.leads("shop.test", &["127.0.0.1"]);
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert_eq!(row(&world, &id).await.0, ACTIVE);
        let mut tries = 0;
        while !row(&world, &id).await.1.ready {
            tries += 1;
            assert!(tries < 40, "{:?}", row(&world, &id).await);
            sleep(Duration::from_millis(250)).await;
            look(&world.engine, Some(&app.id)).await.unwrap();
        }
        assert_eq!(row(&world, &id).await.1.problem, None);
        assert_eq!(world.visit("shop.test", "/").await.unwrap(), (200, "hello".into()));

        // It stays online when its DNS breaks, but the person learns about it.
        names.leads("shop.test", &["198.51.100.1"]);
        look(&world.engine, Some(&app.id)).await.unwrap();
        let (status, check) = row(&world, &id).await;
        assert_eq!((&*status, check.ready), (ACTIVE, true));
        assert!(check.problem.unwrap().contains("198.51.100.1"));
        assert_eq!(world.visit("shop.test", "/").await.unwrap().0, 200);

        world.act(DeleteDomain { id }).await;
        world.finish().await;
        assert_ne!(world.visit("shop.test", "/").await.map_or(404, |answer| answer.0), 200);
    });
}

#[test]
fn a_redirect_and_headers_work_and_the_way_to_https_too() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        for name in ["shop.test", "www.shop.test"] {
            names.leads(name, &[SERVER]);
        }
        let id = world.act(CreateDomain::new(&app.id, "shop.test")).await.id;
        let mut www = CreateDomain::new(&app.id, "www.shop.test");
        www.redirect_to = Some("shop.test".into());
        world.act(www).await;
        let mut change = ChangeDomain::new(&id);
        change.headers = Some([("X-Frame-Options".to_owned(), "{env.HOME}".to_owned())].into());
        world.act(change).await;
        world.finish().await;

        let (secure, plain) = (world.caddy_at(443), world.caddy_at(80));
        let client = reqwest::Client::builder()
            .no_proxy()
            .resolve("shop.test", secure)
            .resolve("www.shop.test", secure)
            .danger_accept_invalid_certs(true)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let get = async |url: &str| {
            for _ in 0..40 {
                if let Ok(answer) = client.get(url).send().await {
                    return answer;
                }
                sleep(Duration::from_millis(250)).await;
            }
            panic!("{url} does not answer");
        };
        let answer = get(&format!("https://shop.test:{}/", secure.port())).await;
        assert_eq!(answer.headers()["x-frame-options"], "{env.HOME}");
        assert_eq!(answer.text().await.unwrap(), "hello");
        let answer = get(&format!("https://www.shop.test:{}/a?b=c", secure.port())).await;
        assert_eq!(answer.status(), 308);
        assert_eq!(answer.headers()["location"], "https://shop.test/a?b=c");

        let mut change = ChangeDomain::new(&id);
        change.path = Some("/blog".into());
        world.act(change).await;
        world.finish().await;
        app_answers(&world, "/blog", true).await;
        app_answers(&world, "/", false).await;
        app_answers(&world, "/blogs", false).await;

        let ask = async |host: &str| {
            let url = format!("http://{plain}/a?b=c");
            client.get(url).header("Host", host).send().await.unwrap()
        };
        let answer = ask("shop.test").await;
        assert_eq!(answer.status(), 308);
        assert_eq!(answer.headers()["location"], "https://shop.test/a?b=c");
        assert_eq!(ask("stranger.test").await.status(), 404);
    });
}

/// Podnest's own answer for what is not there is different from the app's.
async fn app_answers(world: &World, path: &str, app: bool) {
    let (_, text) = world.visit("shop.test", path).await.unwrap();
    assert_eq!(!text.contains("There is no site here"), app, "{path}: {text}");
}

#[test]
fn a_domain_without_a_live_deploy_says_so() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        names.leads("shop.test", &[SERVER]);
        let id = world.act(CreateDomain::new(&app.id, "shop.test")).await.id;
        world.finish().await;
        let (status, check) = row(&world, &id).await;
        assert_eq!((&*status, check.ready), (ACTIVE, false));
        assert!(check.problem.unwrap().contains("no live deploy"));
    });
}

#[tokio::test]
async fn the_servers_of_a_domain_are_asked_directly() {
    let (names, address) = Names::start().await;
    let dns = Dns::only(address);
    let name = |text: &str| Name::from_ascii(text).unwrap();
    names.set("shop.test", RecordType::NS, vec![RData::NS(rdata::NS(name("ns.test.")))]);
    names.leads("ns.test", &["127.0.0.1"]);
    names.leads("a.shop.test", &["192.0.2.1", "2001:db8::1"]);
    names.set(
        "www.shop.test",
        RecordType::CNAME,
        vec![RData::CNAME(rdata::CNAME(name("a.shop.test.")))],
    );
    let both: Vec<IpAddr> = ["192.0.2.1", "2001:db8::1"].map(|ip| ip.parse().unwrap()).into();
    assert_eq!(dns.addresses("a.shop.test").await, Ok(both.clone()));
    assert_eq!(dns.addresses("www.shop.test").await, Ok(both));
    assert_eq!(dns.addresses("nobody.shop.test").await, Ok(vec![]));
    assert_eq!(dns.addresses("silent.example").await, Err(Silent));

    assert!(dns.allows_lets_encrypt("a.shop.test").await);
    let only = |who: &str| {
        let who = Some(Name::from_ascii(who).unwrap());
        vec![RData::CAA(rdata::CAA::new_issue(false, who, vec![]))]
    };
    names.set("shop.test", RecordType::CAA, only("pki.goog"));
    assert!(!dns.allows_lets_encrypt("a.shop.test").await);
    names.set("a.shop.test", RecordType::CAA, only("letsencrypt.org"));
    assert!(dns.allows_lets_encrypt("a.shop.test").await);
}
