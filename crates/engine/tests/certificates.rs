//! Certificates that people bring, up to the one that a visitor's browser sees. They need Docker.

mod world;

use std::time::Duration;

use podnest_actions::areas::{
    base_domains::{Scope, SetBaseDomain},
    domains::ChangeDomain,
    environments::Place,
    site_rules::certificates::{CreateCertificate, ReplaceCertificate, facts},
    system::remember_dashboard,
};
use podnest_actions::testing::Team;
use podnest_actions::{Outcome, run as act};
use podnest_core::Secret;
use podnest_db::{
    entities::{certificates, domains},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
};
use podnest_engine::routes::{Caddy, Certificate, Tls};
use rcgen::{CertificateParams, CustomExtension, DnType, KeyPair};
use tokio::{net::TcpListener, time::sleep};
use world::{World, docker, run};

const HOST: &str = "www.shop.test";

struct Made {
    chain: String,
    key: Secret,
    der: Vec<u8>,
}

fn made(names: &[&str], extension: Option<CustomExtension>) -> Made {
    let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    let mut params = CertificateParams::new(names).unwrap();
    params.custom_extensions.extend(extension);
    let key = KeyPair::generate().unwrap();
    let signed = params.self_signed(&key).unwrap();
    Made { chain: signed.pem(), key: key.serialize_pem().into(), der: signed.der().to_vec() }
}

/// The certificate that a visitor gets.
async fn seen(world: &World, host: &str) -> Vec<u8> {
    let port = world.caddy_at(443);
    let client = reqwest::Client::builder()
        .no_proxy()
        .resolve(host, port)
        .danger_accept_invalid_certs(true)
        .tls_info(true)
        .build()
        .unwrap();
    for _ in 0..60 {
        if let Ok(answer) = client.get(format!("https://{host}:{}/", port.port())).send().await {
            let info = answer.extensions().get::<reqwest::tls::TlsInfo>().unwrap();
            return info.peer_certificate().unwrap().to_vec();
        }
        sleep(Duration::from_millis(250)).await;
    }
    panic!("{host} has no certificate");
}

async fn team_of(world: &World, id: &str, team_id: &str) {
    let tx = world.cx.db.begin_write().await.unwrap();
    let row = certificates::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
    let mut row = row.into_active_model();
    row.team_id = Set(team_id.to_owned());
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn a_base_domain_gives_the_dashboard_no_certificate_of_a_team() {
    run(async {
        let mut world = World::new().await;
        world.config.dashboard_domain = Some("panel.shop.test".into());
        world.restart_engine();
        let other = Team::add(&world.cx, "other").await;
        // One app even has the name of the dashboard.
        let (app, same) = (world.app("web").await, world.app("panel").await);
        for app in [&app, &same] {
            app.push_text("hello");
            app.deploy().await;
        }
        app.domain("*.shop.test").await;
        let star = domains::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap().id;
        let tx = world.cx.db.begin_write().await.unwrap();
        let place = Place::find(&*tx, &world.environment).await.unwrap();
        let mut project = place.project.into_active_model();
        project.team_id = Set(other.id.clone());
        project.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let brought = made(&["*.shop.test"], None);
        let new = CreateCertificate::new(
            other.id.clone(),
            "Shop".into(),
            brought.chain.clone(),
            brought.key.clone(),
        );
        let Outcome::Done { value, .. } = act(&world.cx, &other.owner, new).await.unwrap() else {
            panic!("it waits");
        };
        let mut choose = ChangeDomain::new(&star);
        choose.certificate_id = Some(Some(value.id));
        act(&world.cx, &other.owner, choose).await.unwrap();
        let scope = Scope::Environment(world.environment.clone());
        let base = SetBaseDomain { scope, domain_id: Some(star) };
        act(&world.cx, &other.owner, base).await.unwrap();
        world.engine.apply_routes("srv_local").await.unwrap();
        assert_ne!(seen(&world, "panel.shop.test").await, brought.der);

        // With the dashboard somewhere else, the names are all the team's.
        world.config.dashboard_domain = Some("panel.test".into());
        world.restart_engine();
        world.engine.apply_routes("srv_local").await.unwrap();
        for host in ["web.shop.test", "panel.shop.test"] {
            assert_eq!(seen(&world, host).await, brought.der, "{host}");
        }

        // A name that the dashboard once had is no app's, because browsers may still send their
        // sign-ins there.
        assert!(world.caddy_config().contains("panel.shop.test"));
        remember_dashboard(&world.cx.db, "panel.shop.test").await.unwrap();
        world.engine.apply_routes("srv_local").await.unwrap();
        let config = world.caddy_config();
        assert!(config.contains("web.shop.test") && !config.contains("panel.shop.test"));
    });
}

/// The names that Caddy got certificates for by itself.
fn automatic(world: &World) -> String {
    let find = "find /data/caddy/certificates -name '*.crt' 2>/dev/null || true";
    docker(&["exec", &world.caddy(), "sh", "-c", find])
}

#[test]
fn visitors_get_the_certificate_that_a_person_chose() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        app.domain(HOST).await;
        world.engine.apply_routes("srv_local").await.unwrap();
        let first = made(&["*.shop.test"], None);
        let new = CreateCertificate::new(
            world.team.id.clone(),
            "Shop".into(),
            first.chain.clone(),
            first.key.clone(),
        );
        let id = world.act(new).await.id;
        assert_ne!(seen(&world, HOST).await, first.der, "nobody chose it yet");

        let rows = domains::Entity::find().all(world.cx.db.read()).await.unwrap();
        let mut choose = ChangeDomain::new(&rows[0].id);
        choose.certificate_id = Some(Some(id.clone()));
        world.act(choose).await;
        world.finish().await;
        assert_eq!(seen(&world, HOST).await, first.der);
        assert_ne!(seen(&world, "shop.apps.test").await, first.der);
        assert_eq!(world.visit(HOST, "/").await.unwrap(), (200, "hello".into()));

        // Caddy keeps its config for a restart, and the key with it. Only its own user may read it.
        let key = first.key.expose().lines().nth(1).unwrap();
        let files = "find /config /data /etc /tmp /run /var /home /root -type f";
        let look =
            format!("{files} -exec grep -qF -- '{key}' {{}} \\; -exec stat -c '%a %n' {{}} \\;");
        let found = docker(&["exec", "-u", "0", &world.caddy(), "sh", "-c", &look]);
        assert_eq!(found.trim(), "600 /config/caddy/autosave.json");
        let log = caddy_log(&world);
        assert!(log.contains("/load") && !log.contains(key));

        // A second name has it from the start, so Caddy asks nobody for one.
        app.domain("new.shop.test").await;
        let rows = domains::Entity::find().all(world.cx.db.read()).await.unwrap();
        for row in &rows {
            let mut choose = ChangeDomain::new(&row.id);
            choose.certificate_id = Some(Some(id.clone()));
            world.act(choose).await;
        }
        world.finish().await;

        let newer = made(&["*.shop.test"], None);
        world.act(ReplaceCertificate::new(id.clone(), newer.chain, newer.key)).await;
        world.finish().await;
        assert_eq!(seen(&world, HOST).await, newer.der);

        // Another team's certificate must not be shown to the visitors of this team.
        let mine = world.team.id.clone();
        let other = Team::add(&world.cx, "other").await;
        team_of(&world, &id, &other.id).await;
        world.engine.apply_routes("srv_local").await.unwrap();
        assert_ne!(seen(&world, HOST).await, newer.der);

        team_of(&world, &id, &mine).await;
        world.engine.apply_routes("srv_local").await.unwrap();
        assert_eq!(seen(&world, HOST).await, newer.der);

        // Once it ended, visitors get one that Podnest gets by itself.
        let tx = world.cx.db.begin_write().await.unwrap();
        let row = certificates::Entity::find_by_id(&id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.expires_at = Set(world.cx.clock.now_ms());
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.engine.apply_routes("srv_local").await.unwrap();
        assert_ne!(seen(&world, HOST).await, newer.der);
    });
}

/// Caddy writes it to the second output, which `docker` leaves out.
fn caddy_log(world: &World) -> String {
    let out = std::process::Command::new("docker").args(["logs", &world.caddy()]).output().unwrap();
    String::from_utf8([out.stdout, out.stderr].concat()).unwrap()
}

/// The domain uses this certificate from now on.
async fn choose(world: &World, host: &str, made: &Made) -> String {
    let (team, name) = (world.team.id.clone(), "Mine".to_owned());
    let new = CreateCertificate::new(team, name, made.chain.clone(), made.key.clone());
    let id = world.act(new).await.id;
    let rows = domains::Entity::find().all(world.cx.db.read()).await.unwrap();
    let mut choose = ChangeDomain::new(&rows.iter().find(|row| row.host == host).unwrap().id);
    choose.certificate_id = Some(Some(id.clone()));
    world.act(choose).await;
    world.finish().await;
    id
}

/// Without any of the checks.
async fn save_chain(world: &World, id: &str, chain: String) {
    let tx = world.cx.db.begin_write().await.unwrap();
    let row = certificates::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
    let mut row = row.into_active_model();
    row.chain = Set(chain);
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// Caddy also looks at names that browsers ignore, so these would take over another site.
#[test]
fn a_hidden_name_takes_no_other_site() {
    run(async {
        let world = World::new().await;
        let (mine, victim) = (world.app("mine").await, world.app("victim").await);
        for (app, host) in [(&mine, "mine.test"), (&victim, "victim.example.test")] {
            app.push_text(host);
            app.deploy().await;
            app.domain(host).await;
        }
        let first = made(&["mine.test"], None);
        let id = choose(&world, "mine.test", &first).await;
        assert!(seen(&world, "mine.test").await == first.der);

        let key = KeyPair::from_pem(first.key.expose()).unwrap();
        for (common, names) in [
            ("victim.example.test", &["mine.test"][..]),
            ("*.example.test", &["mine.test"]),
            ("My Company", &["mine.test", "*.*.test"]),
        ] {
            let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
            let mut params = CertificateParams::new(names).unwrap();
            params.distinguished_name.push(DnType::CommonName, common);
            let bad = params.self_signed(&key).unwrap();
            // As if it had been saved before this was checked.
            save_chain(&world, &id, bad.pem()).await;
            world.engine.apply_routes("srv_local").await.unwrap();
            for host in ["victim.example.test", "mine.test"] {
                assert!(seen(&world, host).await != **bad.der(), "{host} has it: {common}");
            }
        }
    });
}

#[test]
fn a_certificate_that_caddy_refuses_is_not_sent_again_and_again() {
    run(async {
        let world = World::new().await;
        let app = world.app("mine").await;
        app.push_text("hello");
        app.deploy().await;
        app.domain("mine.test").await;
        let first = made(&["mine.test"], None);
        let id = choose(&world, "mine.test", &first).await;
        // Its key is another one.
        save_chain(&world, &id, made(&["mine.test"], None).chain).await;
        let sent = async || {
            world.engine.apply_routes("srv_local").await.unwrap();
            caddy_log(&world).matches(r#""uri":"/load""#).count()
        };
        let once = sent().await;
        assert!(once > 0);
        assert_eq!(sent().await, once, "each time ends the busy connections of all sites");

        save_chain(&world, &id, first.chain.clone()).await;
        assert!(sent().await > once);
        assert!(seen(&world, "mine.test").await == first.der);
    });
}

/// Where to ask about a certificate, as it is written inside one.
fn asks(url: &str) -> CustomExtension {
    let part = |tag: u8, content: &[u8]| {
        let size = u8::try_from(content.len()).unwrap();
        assert!(size < 128);
        [&[tag, size], content].concat()
    };
    let way = |last: u8| {
        let kind = part(6, &[0x2b, 6, 1, 5, 5, 7, 0x30, last]);
        part(0x30, &[kind, part(0x86, url.as_bytes())].concat())
    };
    let all = part(0x30, &[way(1), way(2)].concat());
    CustomExtension::from_oid_content(&[1, 3, 6, 1, 5, 5, 7, 1, 1], all)
}

#[test]
fn caddy_leaves_out_what_it_cannot_read_and_asks_nobody_about_the_rest() {
    run(async {
        let world = World::new().await;
        let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let format = "{{range .NetworkSettings.Networks}}{{.Gateway}} {{end}}";
        let gateways = docker(&["inspect", "-f", format, &world.caddy()]);
        let gateway = gateways.split_whitespace().next().unwrap();
        let url = format!("http://{gateway}:{}/", listener.local_addr().unwrap().port());

        let good = made(&["good.test"], Some(asks(&url)));
        let own = |id: &str, chain: &str| Certificate {
            id: id.into(),
            chain: chain.into(),
            key: good.key.clone(),
            facts: facts(&good.chain).unwrap(),
        };
        let all = vec![
            own("crt_empty", ""),
            own("crt_good", &good.chain),
            own("crt_other", &made(&["good.test"], None).chain),
        ];
        let site = podnest_engine::routes::Site {
            host: "good.test".into(),
            path: None,
            below: Vec::new(),
            part: None,
            to: podnest_engine::routes::SiteTarget::Redirect("other.test".into()),
            headers: Default::default(),
            gate: None,
            log: None,
            sleep: None,
            rules: Default::default(),
        };
        let caddy = Caddy::new(world.config.caddy_socket.clone()).with_container(world.caddy());
        let left_out = caddy.apply_with(&[site], &Tls::Internal, all).await.unwrap();
        assert_eq!(left_out, ["crt_empty", "crt_other"]);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve("good.test", world.caddy_at(443))
            .danger_accept_invalid_certs(true)
            .tls_info(true)
            .build()
            .unwrap();
        let answer =
            client.get(format!("https://good.test:{}/", world.caddy_at(443).port())).send().await;
        let answer = answer.unwrap();
        let info = answer.extensions().get::<reqwest::tls::TlsInfo>().unwrap();
        assert_eq!(info.peer_certificate().unwrap(), good.der);
        let asked = tokio::time::timeout(Duration::from_secs(3), listener.accept()).await;
        assert!(asked.is_err(), "Caddy asked an address that is written in the certificate");
        assert!(!automatic(&world).contains("good.test"), "it got another one");
    });
}
