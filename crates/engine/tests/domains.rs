//! Domains of apps, from adding one to a visitor's answer, with a stand-in for the DNS of the
//! internet. They need Docker.

mod world;

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use hickory_resolver::proto::rr::{Name, RData, RecordType, rdata};
use podnest_actions::{
    Actor, Outcome,
    areas::{
        compose::{ChangeCompose, CreateCompose, Stack, Web},
        deploys::{CreateDeploy, StartApp, StopApp},
        domains::{
            ACTIVE, ChangeDomain, ChangeParts, Check, CheckAgain, CreateDomain, DeleteDomain,
            PROOF_DAYS, Part, SwitchDomain, UseAnyway, WAITING, checks, proof_value, save,
        },
        gate::SetLoginGate,
        projects::CreateProject,
        site_rules::certificates::CreateCertificate,
    },
    run as run_action,
    testing::Team,
};
use podnest_db::{
    entities::{certificates, domains, environments, services},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use podnest_engine::domains::{Dns, Outside, Silent, look};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    time::sleep,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};
use world::{App, Names, SITE, World, run};

/// The public address of the server in these tests. Nobody can reach it.
const SERVER: &str = "203.0.113.7";

/// A small install at `SERVER`, whose Caddy answers on this computer.
async fn world() -> (World, Names) {
    let mut world = World::new().await;
    let (names, address) = Names::start().await;
    names.leads("deploy.test", &[SERVER]);
    world.config.dashboard_domain = Some("deploy.test".into());
    let (port, secure_port) = (world.caddy_at(80).port(), world.caddy_at(443).port());
    world.see(Outside {
        dns: Dns::only(address),
        port,
        secure_port,
        anywhere: true,
        ..Outside::default()
    });
    world.engine.apply_routes("srv_local").await.unwrap();
    (world, names)
}

/// Gives the app to a new team, and returns the team's ID.
async fn give_away(world: &World, app: &App<'_>) -> String {
    let other = Team::add(&world.cx, "other").await;
    let project = CreateProject::new(&other.id, "theirs");
    let Outcome::Done { value, .. } = run_action(&world.cx, &other.owner, project).await.unwrap()
    else {
        panic!("it waits for approval");
    };
    let db = world.cx.db.read();
    let place = environments::Entity::find().filter(environments::Column::ProjectId.eq(value.id));
    let place = place.one(db).await.unwrap().unwrap();
    let service = services::Entity::find_by_id(&app.id).one(db).await.unwrap().unwrap();
    let tx = world.cx.db.begin_write().await.unwrap();
    let mut service = service.into_active_model();
    service.environment_id = Set(place.id);
    service.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    other.id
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
        assert!(problem.contains("private address"), "{problem}");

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
        let check = row(&world, &id).await.1;
        assert_eq!(
            (check.problem, check.away_since, check.no_certificate_since),
            (None, None, None)
        );
        assert_eq!(world.visit("shop.test", "/").await.unwrap(), (200, "hello".into()));

        // It stays online when its DNS breaks, but the person learns about it.
        names.leads("shop.test", &["198.51.100.1"]);
        look(&world.engine, Some(&app.id)).await.unwrap();
        let (status, check) = row(&world, &id).await;
        assert_eq!((&*status, check.ready), (ACTIVE, true));
        assert!(check.problem.unwrap().contains("198.51.100.1"));
        assert_eq!(check.away_since, Some(check.checked_at));
        assert_eq!(world.visit("shop.test", "/").await.unwrap().0, 200);

        world.act(DeleteDomain { id }).await;
        world.finish().await;
        assert_ne!(world.visit("shop.test", "/").await.map_or(404, |answer| answer.0), 200);
    });
}

#[test]
fn a_certificate_that_caddy_cannot_renew_is_noticed_before_it_ends() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        names.leads("shop.test", &[SERVER]);
        let id = world.act(CreateDomain::new(&app.id, "shop.test")).await.id;
        look(&world.engine, Some(&app.id)).await.unwrap();
        seen(&world, "shop.test").await;
        look(&world.engine, Some(&app.id)).await.unwrap();
        let check = row(&world, &id).await.1;
        assert_eq!((check.ready, check.not_renewed_since), (true, None));

        // Caddy's own ones are good for 12 hours. Its clock stands still, so it renews nothing.
        world.team.clock.advance(Duration::from_secs(10 * 60 * 60));
        look(&world.engine, Some(&app.id)).await.unwrap();
        let check = row(&world, &id).await.1;
        assert_eq!(check.not_renewed_since, Some(check.checked_at));
        assert!(check.ready && check.problem.unwrap().contains("there is no new one yet"));

        world.team.clock.advance(Duration::from_secs(3 * 60 * 60));
        look(&world.engine, Some(&app.id)).await.unwrap();
        let check = row(&world, &id).await.1;
        assert_eq!((check.ready, check.not_renewed_since), (false, None));
        assert_eq!(check.no_certificate_since, Some(check.checked_at));
    });
}

/// The ID of a new certificate for this name, and what a visitor's browser sees of it.
async fn bring_certificate(world: &World, host: &str) -> (String, Vec<u8>) {
    let made = rcgen::generate_simple_self_signed([host.to_owned()]).unwrap();
    let (chain, key) = (made.cert.pem(), made.signing_key.serialize_pem().into());
    let new = CreateCertificate::new(world.team.id.clone(), "Shop".into(), chain, key);
    (world.act(new).await.id, made.cert.der().to_vec())
}

async fn choose(world: &World, domain: &str, certificate: &str) {
    let mut change = ChangeDomain::new(domain);
    change.certificate_id = Some(Some(certificate.to_owned()));
    world.act(change).await;
    world.finish().await;
}

/// The certificate that a visitor gets, once there is one.
async fn seen(world: &World, host: &str) -> Vec<u8> {
    let address = world.caddy_at(443);
    let client = reqwest::Client::builder().no_proxy().resolve(host, address).tls_info(true);
    let client = client.danger_accept_invalid_certs(true).build().unwrap();
    for _ in 0..60 {
        if let Ok(answer) = client.get(format!("https://{host}:{}/", address.port())).send().await {
            let info = answer.extensions().get::<reqwest::tls::TlsInfo>().unwrap();
            return info.peer_certificate().unwrap().to_vec();
        }
        sleep(Duration::from_millis(250)).await;
    }
    panic!("{host} has no certificate");
}

#[test]
fn podnest_takes_over_before_a_chosen_certificate_ends() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        names.leads("shop.test", &[SERVER]);
        let id = world.act(CreateDomain::new(&app.id, "shop.test")).await.id;
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert_eq!(row(&world, &id).await.0, ACTIVE);

        let (certificate, mine) = bring_certificate(&world, "shop.test").await;
        choose(&world, &id, &certificate).await;
        look(&world.engine, Some(&app.id)).await.unwrap();
        let check = row(&world, &id).await.1;
        assert_eq!((check.ready, check.problem), (true, None));
        assert!(seen(&world, "shop.test").await == mine, "it does not have the chosen one");

        let tx = world.cx.db.begin_write().await.unwrap();
        let found = certificates::Entity::find_by_id(&certificate).one(&*tx).await.unwrap();
        let mut ends = found.unwrap().into_active_model();
        ends.expires_at = Set(world.cx.clock.now_ms() + 60 * 60 * 1000);
        ends.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert!(seen(&world, "shop.test").await != mine, "it still has the one that ends");
        look(&world.engine, Some(&app.id)).await.unwrap();
        let said = row(&world, &id).await.1.problem.unwrap();
        assert!(said.contains("does not use the certificate"), "{said}");
    });
}

#[test]
fn a_team_that_waits_for_a_name_brings_no_certificate_for_it() {
    run(async {
        let (world, names) = world().await;
        let (squatter, owner) = (world.app("squatter").await, world.app("shop").await);
        owner.push_text("hello");
        owner.deploy().await;
        let team = give_away(&world, &owner).await;
        let actor = Actor::system("test");
        let theirs = CreateDomain::new(&owner.id, "shop.test");
        run_action(&world.cx, &actor, theirs).await.unwrap();
        let waits = world.act(CreateDomain::new(&squatter.id, "shop.test")).await.id;
        let (certificate, squatted) = bring_certificate(&world, "shop.test").await;
        choose(&world, &waits, &certificate).await;

        names.leads("shop.test", &[SERVER]);
        names.only_text("_podnest.shop.test", &proof_value(&team));
        look(&world.engine, None).await.unwrap();
        look(&world.engine, Some(&owner.id)).await.unwrap();
        assert_eq!(row(&world, &waits).await.0, WAITING);
        assert!(seen(&world, "shop.test").await != squatted, "it has the one of the other team");
    });
}

#[test]
fn a_name_belongs_to_the_team_that_proves_it() {
    run(async {
        let (world, names) = world().await;
        let (squatter, owner) = (world.app("squatter").await, world.app("shop").await);
        let team = give_away(&world, &owner).await;
        let add = async |app: &App<'_>, host: &str| {
            let action = CreateDomain::new(&app.id, host);
            match run_action(&world.cx, &Actor::system("test"), action).await.unwrap() {
                Outcome::Done { value, .. } => value.id,
                Outcome::Waiting { .. } => panic!("it waits for approval"),
            }
        };
        let first = add(&squatter, "shop.test").await;
        let second = add(&owner, "shop.test").await;
        names.leads("shop.test", &[SERVER]);
        look(&world.engine, None).await.unwrap();
        for (id, team) in [(&first, &world.team.id), (&second, &team)] {
            let (status, check) = row(&world, id).await;
            assert_eq!(status, WAITING, "it leads here, but that does not say whose it is");
            let record = format!("TXT _podnest.shop.test {}", proof_value(team));
            assert_eq!(check.proof.as_deref(), Some(&*record));
            assert!(check.problem.unwrap().contains(&proof_value(team)));
        }

        names.only_text("_podnest.shop.test", &proof_value(&team));
        for app in [&squatter, &owner, &squatter] {
            look(&world.engine, Some(&app.id)).await.unwrap();
        }
        assert_eq!(row(&world, &first).await.0, WAITING);
        let (status, check) = row(&world, &second).await;
        assert_eq!((&*status, check.proof, check.unproven_since), (ACTIVE, None, None));

        // The names below are the owner's too, and nobody else's.
        for name in ["admin.shop.test", "a.b.shop.test"] {
            names.leads(name, &[SERVER]);
            let (theirs, ours) = (add(&squatter, name).await, add(&owner, name).await);
            for app in [&squatter, &owner] {
                look(&world.engine, Some(&app.id)).await.unwrap();
            }
            assert_eq!(row(&world, &theirs).await.0, WAITING, "{name}");
            assert_eq!(row(&world, &ours).await.0, ACTIVE, "{name}");
        }

        // Whoever comes later with a proof does not take it away.
        names.only_text("_podnest.shop.test", &proof_value(&world.team.id));
        look(&world.engine, Some(&squatter.id)).await.unwrap();
        let (status, check) = row(&world, &first).await;
        assert_eq!(status, WAITING);
        assert!(check.problem.unwrap().contains("Another team"));
        assert_eq!(row(&world, &second).await.0, ACTIVE);
    });
}

#[test]
fn a_name_without_proof_goes_away_after_some_days() {
    run(async {
        let (world, _names) = world().await;
        let (app, other) = (world.app("shop").await, world.app("other").await);
        give_away(&world, &other).await;
        let old = world.act(CreateDomain::new(&app.id, "old.test")).await.id;
        let new = world.act(CreateDomain::new(&app.id, "new.test")).await.id;
        look(&world.engine, None).await.unwrap();
        let mut check = row(&world, &old).await.1;
        let day = 24 * 60 * 60 * 1000;
        check.unproven_since = Some(world.cx.clock.now_ms() - PROOF_DAYS * day - 1);
        let tx = world.cx.db.begin_write().await.unwrap();
        save(&tx, &old, &check).await.unwrap();
        tx.commit().await.unwrap();

        look(&world.engine, None).await.unwrap();
        let db = world.cx.db.read();
        let left = domains::Entity::find().all(db).await.unwrap();
        assert_eq!(left.iter().map(|row| &row.id).collect::<Vec<_>>(), [&new]);
    });
}

/// Takes connections at this address, and does nothing else.
async fn never_answers(address: SocketAddr) {
    let listener = TcpListener::bind(address).await.unwrap();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok(one) = listener.accept().await {
            open.push(one);
        }
    });
}

#[test]
fn a_name_with_many_slow_addresses_holds_up_nobody() {
    run(async {
        let (world, names) = world().await;
        let (slow, quick) = (world.app("slow").await, world.app("quick").await);
        let port = world.engine.outside.port;
        let all: Vec<String> = (10..18).map(|last| format!("127.0.0.{last}")).collect();
        for ip in &all {
            never_answers(SocketAddr::new(ip.parse().unwrap(), port)).await;
        }
        names.leads("slow.test", &all.iter().map(|ip| &**ip).collect::<Vec<_>>());
        names.leads("quick.test", &[SERVER]);
        let far: Vec<String> = (1..21).map(|last| format!("192.0.2.{last}")).collect();
        names.leads("many.test", &far.iter().map(|ip| &**ip).collect::<Vec<_>>());
        let slow = world.act(CreateDomain::new(&slow.id, "slow.test")).await.id;
        let many = world.act(CreateDomain::new(&quick.id, "many.test")).await.id;
        let quick = world.act(CreateDomain::new(&quick.id, "quick.test")).await.id;

        let start = Instant::now();
        let engine = world.engine.clone();
        let all = tokio::spawn(async move { look(&engine, None).await });
        while row(&world, &quick).await.0 != ACTIVE {
            assert!(start.elapsed() < Duration::from_secs(4), "it waits for the slow one");
            sleep(Duration::from_millis(50)).await;
        }
        all.await.unwrap().unwrap();
        assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
        assert_eq!(row(&world, &slow).await.0, WAITING);
        assert!(row(&world, &many).await.1.problem.unwrap().contains("20 addresses"));
    });
}

/// Passes everything that comes in at one address on to the other.
async fn passes_on(from: SocketAddr, to: SocketAddr) {
    let listener = TcpListener::bind(from).await.unwrap();
    tokio::spawn(async move {
        while let Ok((mut visitor, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut there = TcpStream::connect(to).await.unwrap();
                copy_bidirectional(&mut visitor, &mut there).await.ok();
            });
        }
    });
}

/// Takes HTTPS at one address, and goes on without it, as Cloudflare does with "Flexible".
async fn drops_https(from: SocketAddr, to: SocketAddr) {
    let made = rcgen::generate_simple_self_signed(["shop.test".to_owned()]).unwrap();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let tls = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    let tls = TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind(from).await.unwrap();
    tokio::spawn(async move {
        while let Ok((visitor, _)) = listener.accept().await {
            let tls = tls.clone();
            tokio::spawn(async move {
                let Ok(mut visitor) = tls.accept(visitor).await else { return };
                let mut there = TcpStream::connect(to).await.unwrap();
                copy_bidirectional(&mut visitor, &mut there).await.ok();
            });
        }
    });
}

/// Amazon CloudFront gives a name 4 IPv4 and 8 IPv6 addresses.
#[test]
fn a_name_with_twelve_addresses_that_all_lead_here_goes_live() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        let (port, caddy) = (world.engine.outside.port, world.caddy_at(80));
        let all: Vec<String> = (30..42).map(|last| format!("127.0.0.{last}")).collect();
        for ip in &all {
            passes_on(SocketAddr::new(ip.parse().unwrap(), port), caddy).await;
        }
        names.leads("shop.test", &all.iter().map(|ip| &**ip).collect::<Vec<_>>());
        let id = world.act(CreateDomain::new(&app.id, "shop.test")).await.id;
        look(&world.engine, Some(&app.id)).await.unwrap();
        let (status, check) = row(&world, &id).await;
        assert_eq!((&*status, check.leads_here), (ACTIVE, true), "{:?}", check.problem);
    });
}

/// A name that only exists in the DNS of a home or a company.
#[test]
fn an_owner_uses_a_name_that_the_public_dns_does_not_know() {
    run(async {
        let (world, _names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        let id = world.act(CreateDomain::new(&app.id, "shop.test")).await.id;
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert_eq!(row(&world, &id).await.0, WAITING);

        world.act(UseAnyway { id: id.clone() }).await;
        world.finish().await;
        seen(&world, "shop.test").await;
        look(&world.engine, Some(&app.id)).await.unwrap();
        let (status, check) = row(&world, &id).await;
        assert_eq!((&*status, check.ready, check.leads_here), (ACTIVE, true, false));
        assert_eq!((check.problem, check.away_since), (None, None));
        assert_eq!(world.visit("shop.test", "/").await.unwrap(), (200, "hello".into()));

        world.act(CheckAgain { id: id.clone() }).await;
        world.finish().await;
        assert_eq!(row(&world, &id).await.0, WAITING);
        assert_ne!(world.visit("shop.test", "/").await.map_or(404, |answer| answer.0), 200);

        // With another team, somebody still has to show whose the name is.
        world.act(UseAnyway { id: id.clone() }).await;
        let id_2 = world.act(CreateDomain::new(&app.id, "blog.test")).await.id;
        world.act(UseAnyway { id: id_2.clone() }).await;
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert_eq!(row(&world, &id_2).await.0, ACTIVE);
        give_away(&world, &world.app("other").await).await;
        let id_3 = world.act(CreateDomain::new(&app.id, "new.test")).await.id;
        world.act(UseAnyway { id: id_3.clone() }).await;
        look(&world.engine, Some(&app.id)).await.unwrap();
        let (status, check) = row(&world, &id_3).await;
        assert_eq!(status, WAITING);
        let problem = check.problem.unwrap();
        assert!(problem.contains("add a TXT record"), "{problem}");
        assert!(!problem.contains("leads here"), "{problem}");
    });
}

#[test]
fn a_proxy_that_drops_https_is_named() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        let outside = &world.engine.outside;
        let (plain, secure) = (world.caddy_at(80), world.caddy_at(443));
        let at = |ip: &str, port| SocketAddr::new(ip.parse().unwrap(), port);
        passes_on(at("127.0.0.50", outside.port), plain).await;
        drops_https(at("127.0.0.50", outside.secure_port), plain).await;
        passes_on(at("127.0.0.51", outside.port), plain).await;
        passes_on(at("127.0.0.51", outside.secure_port), secure).await;

        names.leads("shop.test", &["127.0.0.50"]);
        let id = world.act(CreateDomain::new(&app.id, "shop.test")).await.id;
        look(&world.engine, Some(&app.id)).await.unwrap();
        let (status, check) = row(&world, &id).await;
        assert_eq!((&*status, check.away_since), (ACTIVE, None));
        let problem = check.problem.expect("visitors are led in a circle");
        assert!(problem.contains("without HTTPS"), "{problem}");

        // Without the record of its team, nothing else matters yet.
        give_away(&world, &world.app("other").await).await;
        names.leads("new.test", &["127.0.0.50"]);
        let new = world.act(CreateDomain::new(&app.id, "new.test")).await.id;
        look(&world.engine, Some(&app.id)).await.unwrap();
        let (status, check) = row(&world, &new).await;
        assert_eq!(status, WAITING);
        let problem = check.problem.unwrap();
        assert!(problem.contains("add a TXT record"), "{problem}");

        names.leads("shop.test", &["127.0.0.51"]);
        seen(&world, "shop.test").await;
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert_eq!(row(&world, &id).await.1.problem, None);
    });
}

/// A server in a private network, such as a VPN, was added by its address there.
#[test]
fn a_private_address_of_the_server_is_no_dns_record() {
    run(async {
        let mut world = World::new().await;
        let (names, address) = Names::start().await;
        names.leads("deploy.test", &["127.0.0.99"]);
        world.config.dashboard_domain = Some("deploy.test".into());
        let (port, secure_port) = (world.caddy_at(80).port(), world.caddy_at(443).port());
        let look_at = |world: &mut World| {
            world.see(Outside {
                dns: Dns::only(address),
                port,
                secure_port,
                anywhere: true,
                ..Outside::default()
            });
        };
        // Visitors of an install with its own certificates are in the same network.
        world.config.tls_internal = true;
        look_at(&mut world);
        world.engine.apply_routes("srv_local").await.unwrap();
        let app = world.app("shop").await.id.clone();
        names.leads("shop.test", &["127.0.0.99"]);
        let inside = world.act(CreateDomain::new(&app, "shop.test")).await.id;
        look(&world.engine, Some(&app)).await.unwrap();
        let (status, check) = row(&world, &inside).await;
        assert_eq!(status, ACTIVE);
        assert_eq!(check.record.as_deref(), Some("A shop.test 127.0.0.99"));

        world.config.tls_internal = false;
        look_at(&mut world);
        names.leads("blog.test", &["127.0.0.99"]);
        let id = world.act(CreateDomain::new(&app, "blog.test")).await.id;
        look(&world.engine, Some(&app)).await.unwrap();
        let (status, check) = row(&world, &id).await;
        assert_eq!((&*status, check.record), (WAITING, None));
        let problem = check.problem.unwrap();
        assert!(problem.contains("private address"), "{problem}");

        // Nobody has to reach it from outside for a certificate that somebody brought.
        names.leads("own.test", &["127.0.0.99"]);
        let own = world.act(CreateDomain::new(&app, "own.test")).await.id;
        look(&world.engine, Some(&app)).await.unwrap();
        assert_eq!(row(&world, &own).await.0, WAITING);
        let (certificate, _) = bring_certificate(&world, "own.test").await;
        choose(&world, &own, &certificate).await;
        look(&world.engine, Some(&app)).await.unwrap();
        let (status, check) = row(&world, &own).await;
        assert_eq!((&*status, check.record), (ACTIVE, None), "{:?}", check.problem);

        // Its public address is in no setting, but it answers there.
        names.leads("blog.test", &["127.0.0.1"]);
        look(&world.engine, Some(&app)).await.unwrap();
        assert_eq!(row(&world, &id).await.0, ACTIVE);
    });
}

#[test]
fn a_proxy_that_always_uses_https_is_followed() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        app.domain("shop.test").await;
        world.engine.apply_routes("srv_local").await.unwrap();
        assert_eq!(world.visit("shop.test", "/").await.unwrap().0, 200);

        // Port 80 leads every visitor to HTTPS, and HTTPS goes on to Caddy.
        let outside = &world.engine.outside;
        let proxy: IpAddr = "127.0.0.20".parse().unwrap();
        let plain = TcpListener::bind(SocketAddr::new(proxy, outside.port)).await.unwrap();
        tokio::spawn(async move {
            while let Ok((mut visitor, _)) = plain.accept().await {
                let mut question = [0; 1024];
                let _ = visitor.read(&mut question).await;
                let answer = "HTTP/1.1 301 Moved Permanently\r\n\
                              Location: https://shop.test/.well-known/podnest\r\n\
                              Connection: close\r\n\r\n";
                visitor.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let secure = TcpListener::bind(SocketAddr::new(proxy, outside.secure_port)).await.unwrap();
        let caddy = world.caddy_at(443);
        tokio::spawn(async move {
            while let Ok((mut visitor, _)) = secure.accept().await {
                let mut there = TcpStream::connect(caddy).await.unwrap();
                tokio::spawn(async move {
                    copy_bidirectional(&mut visitor, &mut there).await.ok();
                });
            }
        });

        names.leads("shop.test", &["127.0.0.20"]);
        look(&world.engine, None).await.unwrap();
        let db = world.cx.db.read();
        let id = domains::Entity::find().one(db).await.unwrap().unwrap().id;
        assert_eq!(row(&world, &id).await.1.problem, None);
    });
}

#[test]
fn caddy_learns_which_names_lead_to_cloudflare() {
    run(async {
        let (world, names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        app.domain("shop.test").await;
        let believed =
            || world.caddy_config().contains(r#""{http.request.header.Cf-Connecting-Ip}""#);
        for (to, expected) in [
            (&["127.0.0.1"][..], false),
            (&["104.16.0.1", "2606:4700::1"], true),
            // One way around Cloudflare is enough to write anything.
            (&["104.16.0.1", "198.51.100.1"], false),
            (&["104.16.0.1"], true),
            (&[], false),
        ] {
            names.leads("shop.test", to);
            look(&world.engine, Some(&app.id)).await.unwrap();
            assert_eq!(believed(), expected, "{to:?}");
        }
    });
}

#[test]
fn another_app_answers_at_a_path_and_nobody_else_gets_its_visitors() {
    run(async {
        let (world, names) = world().await;
        let (shop, api) = (world.app("shop").await, world.app("api").await);
        shop.push_text("front");
        shop.deploy().await;
        api.push(&[("Dockerfile", SITE), ("www/index.html", "back"), ("www/users", "users")]);
        api.deploy().await;
        names.leads("shop.test", &[SERVER]);
        let id = world.act(CreateDomain::new(&shop.id, "shop.test")).await.id;
        let part =
            Part { path: "/api".into(), service_id: api.id.clone(), port: None, strip: true };
        world.act(ChangeParts { id: id.clone(), parts: vec![part] }).await;
        world.finish().await;

        let get = async |path: &str| world.visit("shop.test", path).await.unwrap();
        for (path, text) in [("/", "front"), ("/api", "back"), ("/api/users", "users")] {
            assert_eq!(get(path).await, (200, text.to_owned()), "{path}");
        }
        assert_eq!(get("/apis").await.0, 404);

        // An app's own address stays its own, whatever a domain with that name says.
        let part =
            Part { path: "/users".into(), service_id: shop.id.clone(), port: None, strip: true };
        let domain = domains::ActiveModel {
            id: Set("dom_taken".into()),
            service_id: Set(shop.id.clone()),
            host: Set("api.apps.test".into()),
            path: Set("/".into()),
            headers: Set(Json(json!({}))),
            access_rules: Set(Json(json!({}))),
            status: Set(ACTIVE.into()),
            parts: Set(Json(json!([part]))),
            ..Default::default()
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        domains::Entity::insert(domain).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.engine.apply_routes("srv_local").await.unwrap();
        assert_eq!(api.visit("/users").await, (200, "users".to_owned()));

        // Whatever happens to the other app, the first one never gets what was meant for it.
        world.act(StopApp { id: api.id.clone() }).await;
        world.finish().await;
        assert_eq!(get("/api").await.0, 503);
        assert_eq!(get("/").await, (200, "front".to_owned()));
        world.act(StartApp { id: api.id.clone() }).await;
        world.finish().await;
        assert_eq!(get("/api").await, (200, "back".to_owned()));
        world.act(SetLoginGate { service_id: api.id.clone(), on: true }).await;
        world.finish().await;
        let (status, text) = get("/api/users").await;
        assert!(status == 503 && text.contains("login gate"), "{status} {text}");
        world.act(SetLoginGate { service_id: api.id.clone(), on: false }).await;
        world.act(SwitchDomain { id: id.clone(), is_off: true }).await;
        world.finish().await;
        for path in ["/", "/api"] {
            let (status, text) = get(path).await;
            assert!(status == 503 && text.contains("switched off"), "{path}: {status} {text}");
        }
        world.act(SwitchDomain { id: id.clone(), is_off: false }).await;
        world.act(ChangeParts { id, parts: Vec::new() }).await;
        world.finish().await;
        assert_eq!(get("/api").await.0, 404);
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

        // Switched off, it stays proven. So it answers again at once.
        world.act(SwitchDomain { id: id.clone(), is_off: true }).await;
        world.finish().await;
        let url = format!("https://shop.test:{}/blog", secure.port());
        let answer = client.get(&url).send().await.unwrap();
        assert_eq!(answer.status(), 503);
        assert!(!answer.headers().contains_key("x-frame-options"));
        assert!(answer.text().await.unwrap().contains("switched off"));
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert_eq!(row(&world, &id).await.0, ACTIVE);
        world.act(SwitchDomain { id: id.clone(), is_off: false }).await;
        world.finish().await;
        app_answers(&world, "/blog", true).await;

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

/// Compose projects say themselves which pages they have.
#[test]
fn a_domain_of_a_project_says_which_page_is_missing() {
    run(async {
        let (world, names) = world().await;
        let deployed = async |name: &str, more: &str| {
            let file = format!(
                "services:\n  web:\n    image: busybox:1.37\n    init: true\n    \
                 command: httpd -f -h /etc\n{more}"
            );
            let new = CreateCompose::new(&world.environment, name, Stack::new(file));
            let id = world.act(new).await.id;
            world.remember_images(&id);
            world.act(CreateDeploy::new(&id, None)).await;
            world.finish().await;
            id
        };
        let added = async |domain: CreateDomain| {
            names.leads(&domain.host.clone(), &[SERVER]);
            let id = world.act(domain).await.id;
            world.finish().await;
            row(&world, &id).await.1
        };

        let hidden = deployed("hidden", "").await;
        let check = added(CreateDomain::new(&hidden, "hidden.test")).await;
        assert!(!check.ready);
        let problem = check.problem.unwrap();
        assert!(problem.contains("no page that visitors can open"), "{problem}");

        let shop = deployed("shop", "    expose: [80]\n").await;
        let mut wrong = CreateDomain::new(&shop, "wrong.test");
        wrong.port = Some(90);
        let problem = added(wrong).await.problem.unwrap();
        assert!(problem.contains("port 90") && problem.contains("web (80)"), "{problem}");
        let mut right = CreateDomain::new(&shop, "right.test");
        right.port = Some(80);
        assert_eq!(added(right).await.problem, None);
        assert_eq!(added(CreateDomain::new(&shop, "any.test")).await.problem, None);

        let second = "    expose: [80]\n  api:\n    image: busybox:1.37\n    init: true\n    \
                      command: httpd -f -h /etc\n    expose: [80]\n";
        let two = deployed("two", second).await;
        let mut change = ChangeCompose::new(&two);
        change.web = Some(vec![Web::new("web", 80), Web::new("api", 80)]);
        world.act(change).await;
        world.act(CreateDeploy::new(&two, None)).await;
        world.finish().await;
        let mut either = CreateDomain::new(&two, "either.test");
        either.port = Some(80);
        let problem = added(either).await.problem.unwrap();
        assert!(problem.contains("web, api") && problem.contains("shows web"), "{problem}");
        let mut chosen = CreateDomain::new(&two, "chosen.test");
        (chosen.service, chosen.port) = (Some("api".into()), Some(80));
        assert_eq!(added(chosen).await.problem, None);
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

    assert!(dns.allows_certificate("a.shop.test", false).await);
    let only = |who: &str| {
        let who = Some(Name::from_ascii(who).unwrap());
        vec![RData::CAA(rdata::CAA::new_issue(false, who, vec![]))]
    };
    names.set("shop.test", RecordType::CAA, only("pki.goog"));
    assert!(!dns.allows_certificate("a.shop.test", false).await);
    names.set("a.shop.test", RecordType::CAA, only("letsencrypt.org"));
    assert!(dns.allows_certificate("a.shop.test", false).await);

    // ZeroSSL counts only on a server that asks it too.
    names.set("a.shop.test", RecordType::CAA, only("sectigo.com"));
    assert!(!dns.allows_certificate("a.shop.test", false).await);
    assert!(dns.allows_certificate("a.shop.test", true).await);
}

#[test]
fn going_back_during_a_look_closes_the_domain() {
    run(async {
        let (world, _names) = world().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        let id = world.act(CreateDomain::new(&app.id, "silent.test")).await.id;
        world.act(UseAnyway { id: id.clone() }).await;
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert_eq!(row(&world, &id).await.0, ACTIVE);
        // Its name servers do not answer, so the look takes some seconds.
        let back = async {
            sleep(Duration::from_millis(300)).await;
            world.act(CheckAgain { id: id.clone() }).await;
        };
        let (looked, ()) = tokio::join!(look(&world.engine, Some(&app.id)), back);
        looked.unwrap();
        world.finish().await;
        look(&world.engine, Some(&app.id)).await.unwrap();
        assert_eq!(row(&world, &id).await.0, WAITING);
    });
}
