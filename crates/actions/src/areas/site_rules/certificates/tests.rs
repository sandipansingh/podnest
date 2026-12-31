use podnest_db::{
    entities::{audit_events, environments, jobs, plans},
    kinds::ServiceKind,
    testing::both,
};
use rcgen::{CertificateParams, DnType, Issuer, KeyPair, SanType, date_time_ymd};

use super::*;
use crate::{
    Actor, Outcome,
    areas::{
        domains::{ChangeDomain, CreateDomain, DeleteDomain},
        projects::CreateProject,
        services::CreateService,
    },
    preview, run,
    testing::Team,
    undo,
};

async fn act<A: Action>(cx: &Cx, actor: &Actor, action: A) -> (A::Output, String) {
    match run(cx, actor, action).await.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn refused<A: Action>(cx: &Cx, actor: &Actor, action: A) -> String {
    match run(cx, actor, action).await {
        Err(error) => error.public_message().to_string(),
        Ok(_) => panic!("it was not refused"),
    }
}

/// A certificate that signed itself, and its key.
fn made(names: &[&str]) -> (String, Secret) {
    made_with(names, |_| {})
}

fn made_with(names: &[&str], change: impl FnOnce(&mut CertificateParams)) -> (String, Secret) {
    let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    let mut params = CertificateParams::new(names).unwrap();
    change(&mut params);
    let key = KeyPair::generate().unwrap();
    (params.self_signed(&key).unwrap().pem(), Secret::from(key.serialize_pem()))
}

fn create(team: &Team, names: &[&str]) -> CreateCertificate {
    let (chain, key) = made(names);
    CreateCertificate::new(team.id.clone(), "Shop".into(), chain, key)
}

fn choose(domain: &str, certificate: Option<&str>) -> ChangeDomain {
    let mut change = ChangeDomain::new(domain);
    change.certificate_id = Some(certificate.map(str::to_owned));
    change
}

async fn app(cx: &Cx, team: &Team, name: &str) -> String {
    let project = act(cx, &team.owner, CreateProject::new(&team.id, name)).await.0;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    act(cx, &team.owner, CreateService::new(environment.id, ServiceKind::App, name)).await.0.id
}

async fn row(cx: &Cx, id: &str) -> Option<certificates::Model> {
    find(cx.db.read(), id).await.unwrap()
}

async fn chosen(cx: &Cx, service: &str) -> Option<String> {
    let row = domains::Entity::find().filter(domains::Column::ServiceId.eq(service));
    row.one(cx.db.read()).await.unwrap().unwrap().certificate_id
}

#[tokio::test]
async fn a_certificate_is_added_replaced_and_removed_and_each_can_be_undone() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let new = create(&team, &["shop.com", "*.Shop.com"]);
        let (first, key) = (new.chain.clone(), new.key.clone());
        let id = act(&cx, &team.admin, new).await.0.id;
        let saved = row(&cx, &id).await.unwrap();
        assert_eq!(facts(&saved.chain).unwrap().names, ["*.shop.com", "shop.com"]);
        assert_eq!(saved.expires_at, facts(&first).unwrap().expires_at);
        assert_eq!(open(&cx, &saved).unwrap(), read(&key));

        let (chain, newer) = made(&["shop.com"]);
        let replace = ReplaceCertificate::new(id.clone(), chain, newer.clone());
        let event = act(&cx, &team.admin, replace).await.1;
        assert_eq!(open(&cx, &row(&cx, &id).await.unwrap()).unwrap(), read(&newer));
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(open(&cx, &row(&cx, &id).await.unwrap()).unwrap(), read(&key));

        let event = act(&cx, &team.admin, DeleteCertificate { id: id.clone() }).await.1;
        assert!(row(&cx, &id).await.is_none());
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(row(&cx, &id).await.unwrap().chain, saved.chain);
    })
    .await;
}

/// The key as it is saved, whatever the lines of the text looked like.
fn read(key: &Secret) -> Secret {
    Secret::from(key.expose().replace("\r\n", "\n"))
}

#[tokio::test]
async fn the_key_is_nowhere_to_read() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let new = create(&team, &["shop.com"]);
        let secret = new.key.expose().lines().nth(1).unwrap().to_owned();
        let id = act(&cx, &team.admin, new).await.0.id;
        let (chain, key) = made(&["shop.com"]);
        let second = key.expose().lines().nth(1).unwrap().to_owned();
        // An AI cannot do this by itself, so it leaves a plan.
        let ai = Actor { kind: crate::ActorKind::Mcp, ..team.key.clone() };
        let replace = || ReplaceCertificate::new(id.clone(), chain.clone(), key.clone());
        assert!(matches!(run(&cx, &ai, replace()).await.unwrap(), Outcome::Waiting { .. }));
        act(&cx, &team.admin, replace()).await;
        act(&cx, &team.admin, DeleteCertificate { id: id.clone() }).await;
        let read = db.read();
        let all = [
            format!("{:?}", audit_events::Entity::find().all(read).await.unwrap()),
            format!("{:?}", plans::Entity::find().all(read).await.unwrap()),
            format!("{:?}", jobs::Entity::find().all(read).await.unwrap()),
        ];
        for text in all {
            assert!(!text.contains(&secret) && !text.contains(&second), "{text}");
        }
    })
    .await;
}

#[tokio::test]
async fn what_caddy_could_not_use_is_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let good = made(&["shop.com"]);
        let other = made(&["shop.com"]);
        let old = made_with(&["shop.com"], |params| params.not_after = date_time_ymd(2020, 1, 2));
        let early =
            made_with(&["shop.com"], |params| params.not_before = date_time_ymd(2900, 1, 1));
        let nameless = made(&[]);
        let numbers = made(&["203.0.113.7"]);
        let locked = good.1.expose().replace("PRIVATE KEY", "ENCRYPTED PRIVATE KEY");
        let many = good.0.repeat(11);
        let broken = good.0.replacen("MII", "MIA", 1);
        let long = format!("{}{}", good.0, " ".repeat(70_000));
        for (chain, key, said) in [
            ("", good.1.expose(), "not a certificate"),
            ("hello", good.1.expose(), "not a certificate"),
            (&*broken, good.1.expose(), "not a certificate"),
            (good.1.expose(), good.1.expose(), "not a certificate"),
            (&many, good.1.expose(), "At most 10"),
            (&long, good.1.expose(), "too long"),
            (&good.0, "", "not a private key"),
            (&good.0, &good.0, "not a private key"),
            (&good.0, &locked, "password of its own"),
            (&good.0, other.1.expose(), "does not belong"),
            (&old.0, old.1.expose(), "ended on 2020-01-02"),
            (&early.0, early.1.expose(), "not valid yet"),
            (&nameless.0, nameless.1.expose(), "names no domain"),
            (&numbers.0, numbers.1.expose(), "203.0.113.7"),
        ] {
            let key = Secret::from(key);
            let new = CreateCertificate::new(team.id.clone(), "a".into(), chain.into(), key);
            let answer = refused(&cx, &team.admin, new).await;
            assert!(answer.contains(said), "{said}: {answer}");
        }
        let (chain, key) = good;
        let named = |name: &str| {
            CreateCertificate::new(team.id.clone(), name.into(), chain.clone(), key.clone())
        };
        refused(&cx, &team.admin, named(" ")).await;
        let answer = refused(&cx, &team.admin, named("Database:svc_1")).await;
        assert!(answer.contains("cannot start with"), "{answer}");
    })
    .await;
}

/// Caddy uses a certificate for all of its names, not only for those that browsers look at. One
/// that Podnest does not see could take over the site of another team.
#[test]
fn a_name_that_browsers_do_not_look_at_is_refused() {
    let common = |name: &'static str| {
        made_with(&["mine.com", "*.mine.com"], |params| {
            params.distinguished_name.push(DnType::CommonName, name);
        })
    };
    let text = |text: &str| text.try_into().unwrap();
    let with = |more: SanType| {
        made_with(&["mine.com"], |params| params.subject_alt_names.push(more.clone())).0
    };
    for (chain, name) in [
        (common("victim.com").0, "victim.com"),
        (common("*.victim.com").0, "*.victim.com"),
        (common("Victim.com").0, "victim.com"),
        (common("*.www.mine.com").0, "*.www.mine.com"),
        (made(&["mine.com", "*.*.com"]).0, "*.*.com"),
        (made(&["mine.com", "*"]).0, "*"),
        (made(&["mine.com", "vict*.com"]).0, "vict*.com"),
        (made(&["mine.com", "www.*.com"]).0, "www.*.com"),
        (made(&["mine.com", "victim.com."]).0, "victim.com."),
        (made(&["mine.com", " victim.com"]).0, " victim.com"),
        (with(SanType::Rfc822Name(text("victim.com"))), "victim.com"),
        (with(SanType::URI(text("victim.com"))), "victim.com"),
        (with(SanType::IpAddress("203.0.113.7".parse().unwrap())), "203.0.113.7"),
        (with(SanType::IpAddress("2001:db8::1".parse().unwrap())), "2001:db8::1"),
    ] {
        let error = facts(&chain).unwrap_err().public_message().to_string();
        assert!(error.contains(&format!("\"{name}\"")), "{name}: {error}");
    }
    for name in ["My Company", "Company", "Mine.com", "www.mine.com", "*.mine.com", "Größe GmbH"]
    {
        assert_eq!(facts(&common(name).0).unwrap().names, ["*.mine.com", "mine.com"], "{name}");
    }
    // These can never be a domain.
    let mail = with(SanType::Rfc822Name(text("me@victim.com")));
    let page = with(SanType::URI(text("https://victim.com/")));
    assert!(facts(&mail).is_ok() && facts(&page).is_ok());
}

#[test]
fn only_certificates_and_the_key_are_kept_of_what_somebody_pastes() {
    let (chain, key) = made(&["shop.com"]);
    let messy = format!("Bag Attributes {{env.PATH}}\n{}\nthanks", chain.replace('\n', "\r\n"));
    let checked = check(&messy, &Secret::from(format!("hi\n{}", key.expose()))).unwrap();
    assert_eq!(checked.chain, chain.replace("\r\n", "\n"));
    assert_eq!(checked.key, read(&key));
    let [said] = &warnings(&checked)[..] else { panic!("it signed itself") };
    assert!(said.contains("signed itself"), "{said}");
}

#[test]
fn a_certificate_without_the_one_that_signed_it_gives_a_warning() {
    let mut authority = CertificateParams::new(vec![]).unwrap();
    authority.distinguished_name.push(DnType::CommonName, "Authority");
    let authority_key = KeyPair::generate().unwrap();
    let signed = authority.self_signed(&authority_key).unwrap().pem();
    let issuer = Issuer::new(authority, authority_key);
    let key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(vec!["shop.com".to_owned()]).unwrap();
    leaf.distinguished_name.push(DnType::CommonName, "shop.com");
    let leaf = leaf.signed_by(&key, &issuer).unwrap().pem();
    let key = Secret::from(key.serialize_pem());
    let [said] = &warnings(&check(&leaf, &key).unwrap())[..] else { panic!("it is alone") };
    assert!(said.contains("who signed it is missing"), "{said}");
    assert!(warnings(&check(&format!("{leaf}{signed}"), &key).unwrap()).is_empty());
    // The wrong way around.
    assert!(check(&format!("{signed}{leaf}"), &key).is_err());
}

#[test]
fn a_star_stands_for_one_part_of_a_name() {
    let facts = facts(&made(&["shop.com", "*.shop.com"]).0).unwrap();
    for (host, covered) in [
        ("shop.com", true),
        ("www.shop.com", true),
        ("a.www.shop.com", false),
        ("xshop.com", false),
        ("com", false),
    ] {
        assert_eq!(facts.covers(host), covered, "{host}");
    }
}

#[tokio::test]
async fn a_domain_uses_a_certificate_of_its_team_that_is_for_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = app(&cx, &team, "shop").await;
        let domain = act(&cx, &team.admin, CreateDomain::new(&shop, "www.shop.com")).await.0.id;
        let id = act(&cx, &team.admin, create(&team, &["*.shop.com"])).await.0.id;
        let blog = act(&cx, &team.admin, create(&team, &["blog.com"])).await.0.id;
        let other = Team::add(&cx, "other").await;
        let theirs = act(&cx, &other.admin, create(&other, &["www.shop.com"])).await.0.id;

        let answer = refused(&cx, &team.admin, choose(&domain, Some(&blog))).await;
        assert!(answer.contains("not for www.shop.com"), "{answer}");
        for id in [&*theirs, "crt_none"] {
            let answer = refused(&cx, &team.admin, choose(&domain, Some(id))).await;
            assert!(answer.contains("no such certificate"), "{answer}");
        }

        let blog = app(&cx, &team, "blog").await;
        let also = act(&cx, &team.admin, CreateDomain::new(&blog, "blog.shop.com")).await.0.id;
        let change = preview(&cx, &team.admin, choose(&domain, Some(&id))).await.unwrap();
        let [said] = &change.warnings[..] else { panic!("{:?}", change.warnings) };
        assert!(said.contains("also used for blog.shop.com"), "{said}");
        act(&cx, &team.admin, DeleteDomain { id: also }).await;

        let event = act(&cx, &team.admin, choose(&domain, Some(&id))).await.1;
        assert_eq!(chosen(&cx, &shop).await.as_deref(), Some(&*id));
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(chosen(&cx, &shop).await, None);

        act(&cx, &team.admin, choose(&domain, Some(&id))).await;
        // A change of something else keeps it.
        let mut path = ChangeDomain::new(&domain);
        path.path = Some("/a".into());
        act(&cx, &team.admin, path).await;
        assert_eq!(chosen(&cx, &shop).await.as_deref(), Some(&*id));

        // It stays while a domain needs it, and a newer one has to be for that domain too.
        let answer = refused(&cx, &team.admin, DeleteCertificate { id: id.clone() }).await;
        assert!(answer.contains("in use by www.shop.com"), "{answer}");
        let (chain, key) = made(&["shop.com"]);
        let replace = ReplaceCertificate::new(id.clone(), chain, key);
        let answer = refused(&cx, &team.admin, replace).await;
        assert!(answer.contains("not for www.shop.com"), "{answer}");
        let before = jobs::Entity::find().all(db.read()).await.unwrap().len();
        let (chain, key) = made(&["www.shop.com"]);
        act(&cx, &team.admin, ReplaceCertificate::new(id.clone(), chain, key)).await;
        let after = jobs::Entity::find().all(db.read()).await.unwrap().len();
        assert_eq!(after - before, 2, "engine changes the routes, and looks again");

        // A removed domain comes back with its certificate, or without it if that is gone.
        let remove = || DeleteDomain { id: domain.clone() };
        let event = act(&cx, &team.admin, remove()).await.1;
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(chosen(&cx, &shop).await.as_deref(), Some(&*id));
        let event = act(&cx, &team.admin, remove()).await.1;
        act(&cx, &team.admin, DeleteCertificate { id }).await;
        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(chosen(&cx, &shop).await, None);
    })
    .await;
}

#[tokio::test]
async fn the_certificates_of_databases_are_not_there() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = act(&cx, &team.admin, create(&team, &["www.shop.com"])).await.0.id;
        let shop = app(&cx, &team, "shop").await;
        let domain = act(&cx, &team.admin, CreateDomain::new(&shop, "www.shop.com")).await.0.id;
        let tx = db.begin_write().await.unwrap();
        let mut row = existing(&*tx, &id).await.unwrap().into_active_model();
        row.name = Set("database:svc_1".to_owned());
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        refused(&cx, &team.owner, DeleteCertificate { id: id.clone() }).await;
        refused(&cx, &team.owner, choose(&domain, Some(&id))).await;
    })
    .await;
}

#[tokio::test]
async fn only_people_who_may_change_domains_change_certificates() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let id = act(&cx, &team.admin, create(&team, &["shop.com"])).await.0.id;
        let other = Team::add(&cx, "other").await;
        for actor in [&team.member, &other.owner] {
            refused(&cx, actor, create(&team, &["shop.com"])).await;
            let (chain, key) = made(&["shop.com"]);
            refused(&cx, actor, ReplaceCertificate::new(id.clone(), chain, key)).await;
            refused(&cx, actor, DeleteCertificate { id: id.clone() }).await;
        }
        assert!(row(&cx, &id).await.is_some());
    })
    .await;
}
