//! Signing in with an account from elsewhere. GitLab stands for all of them, because it can be at
//! an address of our own.

mod common;
#[path = "sso/stand_in.rs"]
#[allow(dead_code)]
mod stand_in;

use std::sync::atomic::{AtomicU8, Ordering};

use common::{Reply, Web};
use podnest_actions::{Actor, ROLE_ADMIN, ROLE_MEMBER, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{audit_events, linked_accounts, members, roles, settings, teams, undo_steps, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};
use stand_in::{Oidc, Person};

const START: &str = "GET /sign-in/with/gitlab/start";
const MEMBER: &str = "role_member@team.example";

fn cookies(reply: &Reply) -> String {
    reply.cookies.iter().map(|c| c.split(';').next().unwrap()).collect::<Vec<_>>().join("; ")
}

fn person(subject: &str) -> Person {
    Person { subject: subject.into(), email: Some(MEMBER.into()), verified: Some(true) }
}

fn app(oidc: &Oidc) -> Value {
    json!({ "settings": { "client_id": "podnest", "client_secret": "hunter2", "url": oidc.issuer } })
}

struct Install {
    web: Web,
    team: Team,
    gitlab: Oidc,
}

impl Install {
    /// GitLab is set up by the Owner of the first team.
    async fn new(db: Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let gitlab = Oidc::start().await;
        let install = Self { web, team, gitlab };
        install.set(&install.team.owner, app(&install.gitlab)).await.is(200);
        install
    }

    async fn set(&self, person: &Actor, body: Value) -> Reply {
        let session = self.web.session(person).await;
        self.web.call(&session, "PUT /sign-in-providers/gitlab", body).await
    }

    /// Comes back from GitLab as `person`, in a browser with these cookies.
    async fn back(&self, cookies: &str, url: &str, person: Person) -> Reply {
        let query = self.gitlab.sign_in(url, person);
        let line = format!("GET /sign-in/with/gitlab/callback?{query}");
        self.web.call(cookies, &line, Value::Null).await
    }

    async fn sign_in(&self, person: Person) -> Reply {
        let start = self.web.call("", START, Value::Null).await;
        assert!(start.location.starts_with(&self.gitlab.issuer), "{}", start.location);
        self.back(&cookies(&start), &start.location, person).await
    }

    /// Connects an account at GitLab to a person of the team.
    async fn connect(&self, session: &str, person: Person) -> Reply {
        let body = json!({ "provider": "gitlab" });
        let start = self.web.call(session, "POST /me/linked-accounts", body).await;
        let both = format!("{session}; {}", cookies(&start));
        let url = start.is(200)["url"].as_str().unwrap().to_owned();
        self.back(&both, &url, person).await
    }

    async fn connected(&self) -> String {
        let session = self.web.fresh_session(&self.team.member).await;
        assert_eq!(self.connect(&session, person("7")).await.location, "/");
        session
    }
}

#[track_caller]
fn problem(reply: &Reply, code: &str) {
    assert_eq!(reply.location, format!("/sign-in?problem={code}"), "{}", reply.text);
    assert!(!reply.cookies.iter().any(|cookie| cookie.contains("podnest_session=")));
}

#[tokio::test]
async fn a_connected_person_signs_in() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let session = install.connected().await;
        let list = install.web.call(&session, "GET /me/linked-accounts", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["name"], "GitLab");
        assert_eq!(list["items"][0]["works"], true);

        let done = install.sign_in(person("7")).await;
        assert_eq!((done.status, &*done.location), (303, "/"), "{}", done.text);
        let me = install.web.call(&cookies(&done), "GET /me", Value::Null).await.is(200);
        assert_eq!(me["email"], MEMBER);
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        for name in ["me.link_account", "sign_in"] {
            assert!(events.iter().any(|event| event.action == name), "{name}");
        }
    })
    .await;
}

/// The owner of the account has to connect it, whatever GitLab says about the email.
#[tokio::test]
async fn a_checked_email_is_not_enough() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        problem(&install.sign_in(person("7")).await, "unknown");
        let nobody = Person { subject: "8".into(), email: None, verified: None };
        problem(&install.sign_in(nobody).await, "unknown");
        assert!(linked_accounts::Entity::find().all(db.read()).await.unwrap().is_empty());
        assert_eq!(users::Entity::find().all(db.read()).await.unwrap().len(), 3);
    })
    .await;
}

#[tokio::test]
async fn an_answer_counts_once_and_only_in_its_browser() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.connected().await;
        let start = install.web.call("", START, Value::Null).await;
        let cookie = start.cookies[0].clone();
        for part in ["__Host-", "HttpOnly", "Secure", "SameSite=Lax", "Path=/"] {
            assert!(cookie.contains(part), "{cookie}");
        }
        let query = install.gitlab.sign_in(&start.location, person("7"));
        let line = format!("GET /sign-in/with/gitlab/callback?{query}");
        problem(&install.web.call("", &line, Value::Null).await, "expired");
        let other = install.web.call("", START, Value::Null).await;
        problem(&install.web.call(&cookies(&other), &line, Value::Null).await, "expired");
        let elsewhere = line.replace("gitlab", "github");
        problem(&install.web.call(&cookies(&start), &elsewhere, Value::Null).await, "expired");

        // The stand-in would take the same code again.
        install.gitlab.sign_in(&start.location, person("7"));
        let done = install.web.call(&cookies(&start), &line, Value::Null).await;
        assert_eq!(done.location, "/");
        problem(&install.web.call(&cookies(&start), &line, Value::Null).await, "expired");
    })
    .await;
}

/// Both tabs share one cookie, and it belongs to the newer one.
#[tokio::test]
async fn an_older_tab_does_not_end_the_newer_one() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.connected().await;
        let older = install.web.call("", START, Value::Null).await;
        let newer = install.web.call("", START, Value::Null).await;
        let browser = cookies(&newer);

        let refused = install.back(&browser, &older.location, person("7")).await;
        problem(&refused, "expired");
        assert!(refused.cookies.is_empty(), "the newer tab still needs it: {:?}", refused.cookies);
        // Any website can send the browser here, without a state, with a made-up one, or to another
        // provider.
        let query = install.gitlab.sign_in(&newer.location, person("7"));
        for (provider, query) in [
            ("gitlab", ""),
            ("gitlab", "code=x"),
            ("gitlab", "state="),
            ("gitlab", "error=access_denied"),
            ("gitlab", "code=x&state=made-up"),
            ("github", &*query),
        ] {
            let line = format!("GET /sign-in/with/{provider}/callback?{query}");
            let refused = install.web.call(&browser, &line, Value::Null).await;
            problem(&refused, "expired");
            assert!(refused.cookies.is_empty(), "{line}: {:?}", refused.cookies);
        }

        let done = install.back(&browser, &newer.location, person("7")).await;
        assert_eq!(done.location, "/", "{}", done.text);
        let gone = |reply: &Reply| {
            let mut all = reply.cookies.iter();
            all.any(|c| c.starts_with("__Host-podnest_sign_in_with=;") && c.contains("Max-Age=0"))
        };
        assert!(gone(&done), "{:?}", done.cookies);
        // The right state counts once, also for a browser that kept the cookie.
        let again = install.back(&browser, &newer.location, person("7")).await;
        problem(&again, "expired");
        assert!(gone(&again), "{:?}", again.cookies);
    })
    .await;
}

/// The right state is used up, whatever becomes of the answer.
#[tokio::test]
async fn a_no_with_the_right_state_ends_the_sign_in() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.connected().await;
        let start = install.web.call("", START, Value::Null).await;
        let query = install.gitlab.sign_in(&start.location, person("7"));
        let state = query.split('&').find(|part| part.starts_with("state=")).unwrap();
        let line = format!("GET /sign-in/with/gitlab/callback?error=access_denied&{state}");
        problem(&install.web.call(&cookies(&start), &line, Value::Null).await, "refused");
        let after = install.back(&cookies(&start), &start.location, person("7")).await;
        problem(&after, "expired");
    })
    .await;
}

#[tokio::test]
async fn saying_no_at_the_provider_is_no_error() {
    both(|db| async move {
        let install = Install::new(db).await;
        let start = install.web.call("", START, Value::Null).await;
        let query = install.gitlab.sign_in(&start.location, person("7"));
        let state = query.split('&').find(|part| part.starts_with("state=")).unwrap();
        let line = format!("GET /sign-in/with/gitlab/callback?error=access_denied&{state}");
        problem(&install.web.call(&cookies(&start), &line, Value::Null).await, "refused");
    })
    .await;
}

#[tokio::test]
async fn connecting_needs_a_fresh_sign_in_and_an_account_nobody_has() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (web, team) = (&install.web, &install.team);
        let body = json!({ "provider": "gitlab" });
        let old = web.session(&team.member).await;
        let link = "POST /me/linked-accounts";
        web.call(&old, link, body.clone()).await.fails(403, "sign_in_again");
        web.call("", link, body.clone()).await.fails(401, "signed_out");

        install.connected().await;
        let admin = web.fresh_session(&team.admin).await;
        problem(&install.connect(&admin, person("7")).await, "taken");
        web.call(&admin, link, json!({ "provider": "google" })).await.fails(404, "not_found");

        // Signed out in between: the answer must not reach the account any more.
        let start = web.call(&admin, link, body).await;
        let both = format!("{admin}; {}", cookies(&start));
        web.call(&admin, "POST /sign-out", Value::Null).await.is(204);
        let url = start.is(200)["url"].as_str().unwrap().to_owned();
        problem(&install.back(&both, &url, person("9")).await, "expired");
        problem(&install.sign_in(person("9")).await, "unknown");
    })
    .await;
}

#[tokio::test]
async fn it_does_not_get_around_anything() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let session = install.connected().await;
        let web = &install.web;

        // With two-factor codes on, one is asked for here too.
        let new = web.call(&session, "POST /me/two-factor", Value::Null).await.is(200);
        let secret = totp_rs::Secret::try_from_base32(new["secret"].as_str().unwrap()).unwrap();
        let totp = totp_rs::Builder::new().with_secret(secret).build_noncompliant();
        let now = web.cx.clock.now_ms() as u64 / 1000;
        let confirm = json!({ "id": new["id"], "code": totp.generate(now).to_string() });
        let done = web.call(&session, "POST /me/two-factor/confirm", confirm).await.is(200);
        let asked = install.sign_in(person("7")).await;
        let ticket = asked.location.strip_prefix("/sign-in#ticket=").expect(&asked.location);
        assert!(!cookies(&asked).contains("podnest_session"), "{}", cookies(&asked));
        let body = json!({ "ticket": ticket, "code": done["recovery_codes"][0] });
        web.call("", "POST /sign-in/two-factor", body).await.is(200);
        web.call(&session, "DELETE /me/two-factor", Value::Null).await.is(200);

        web.join_strict_team(&install.team.member.id, ROLE_ADMIN).await;
        problem(&install.sign_in(person("7")).await, "company_login_needed");

        let tx = db.begin_write().await.unwrap();
        let row = users::Entity::find_by_id(&install.team.member.id).one(&*tx).await;
        let mut row = row.unwrap().unwrap().into_active_model();
        row.disabled_at = Set(Some(1));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        problem(&install.sign_in(person("7")).await, "unknown");
    })
    .await;
}

#[tokio::test]
async fn only_the_first_teams_owner_sets_it_up() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let web = &install.web;
        let other = Team::add(&web.cx, "other").await;
        install.set(&install.team.admin, app(&install.gitlab)).await.fails(403, "forbidden");
        install.set(&other.owner, app(&install.gitlab)).await.fails(404, "not_found");
        let list = "GET /sign-in-providers";
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, list, Value::Null).await.fails(404, "not_found");

        let owner = web.session(&install.team.owner).await;
        let shown = web.call(&owner, list, Value::Null).await.is(200);
        let shown = &shown["items"][0];
        assert_eq!((&shown["provider"], &shown["name"]), (&json!("gitlab"), &json!("GitLab")));
        assert_eq!(shown["settings"]["url"], install.gitlab.issuer);
        let callback = "https://deploy.example.com/api/v1/sign-in/with/gitlab/callback";
        assert_eq!(shown["callback_url"], callback);
        assert!(!shown.to_string().contains("hunter2"));
        let public = web.call("", "GET /sign-in/providers", Value::Null).await.is(200);
        assert_eq!(public["items"], json!([{ "id": "gitlab", "name": "GitLab" }]));

        let owner = &install.team.owner;
        let unknown = json!({ "settings": { "url": "https://x.example", "x": "y" } });
        assert_eq!(install.set(owner, unknown).await.is(400)["error"]["field"], "x");
        // The saved secret must not be sent to a new address.
        let moved = json!({ "settings": { "client_id": "podnest", "url": "https://x.example" } });
        assert_eq!(install.set(owner, moved).await.is(400)["error"]["field"], "client_secret");
        let same = json!({ "settings": { "client_id": "podnest", "url": install.gitlab.issuer } });
        install.set(owner, same).await.is(200);

        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let steps = undo_steps::Entity::find().all(db.read()).await.unwrap();
        let rows = settings::Entity::find().all(db.read()).await.unwrap();
        assert!(!format!("{events:?}{steps:?}{rows:?}").contains("hunter2"));
    })
    .await;
}

/// Person 7 of another GitLab is somebody else.
#[tokio::test]
async fn accounts_end_when_the_provider_is_another_one() {
    both(|db| async move {
        let mut install = Install::new(db).await;
        let session = install.connected().await;
        let owner = install.team.owner.clone();
        let mut new_secret = app(&install.gitlab);
        new_secret["settings"]["client_secret"] = json!("new");
        install.set(&owner, new_secret).await.is(200);
        assert_eq!(install.sign_in(person("7")).await.location, "/");

        let first = std::mem::replace(&mut install.gitlab, Oidc::start().await);
        let done = install.set(&owner, app(&install.gitlab)).await.is(200);
        problem(&install.sign_in(person("7")).await, "unknown");
        let list = install.web.call(&session, "GET /me/linked-accounts", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["works"], false);

        // Undo brings back the old one, and so its accounts.
        install.gitlab = first;
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        let owner = install.web.session(&owner).await;
        install.web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(install.sign_in(person("7")).await.location, "/");

        let remove = "DELETE /sign-in-providers/gitlab";
        let done = install.web.call(&owner, remove, Value::Null).await.is(200);
        problem(&install.web.call("", START, Value::Null).await, "off");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        install.web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(install.sign_in(person("7")).await.location, "/");
    })
    .await;
}

/// Its answer is about the old provider, so it must not count for the new one.
#[tokio::test]
async fn an_answer_from_before_the_change_does_not_count() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let session = install.connected().await;
        let start = install.web.call("", START, Value::Null).await;
        let mut other_app = app(&install.gitlab);
        other_app["settings"]["client_id"] = json!("another");
        install.set(&install.team.owner, other_app).await.is(200);
        problem(&install.back(&cookies(&start), &start.location, person("7")).await, "expired");
        install.set(&install.team.owner, app(&install.gitlab)).await.is(200);

        // Now it changes while GitLab is being asked.
        let body = json!({ "provider": "gitlab" });
        let start = install.web.call(&session, "POST /me/linked-accounts", body).await;
        let both = format!("{session}; {}", cookies(&start));
        let url = start.is(200)["url"].as_str().unwrap().to_owned();
        let tx = db.begin_write().await.unwrap();
        let row = settings::Entity::find().filter(settings::Column::Key.eq("sign_in:gitlab"));
        let mut row = row.one(&*tx).await.unwrap().unwrap().into_active_model();
        row.value = Set(Some(Json(json!({ "id": "another" }))));
        row.update(&*tx).await.unwrap();
        let commit = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            tx.commit().await.unwrap();
        };
        let (reply, ()) = tokio::join!(install.back(&both, &url, person("8")), commit);
        problem(&reply, "expired");
        let accounts = linked_accounts::Entity::find().all(db.read()).await.unwrap();
        assert!(accounts.iter().all(|account| account.subject == "7"));
    })
    .await;
}

/// Whoever chooses the provider can sign in as everybody who connected an account there.
#[tokio::test]
async fn the_right_to_change_settings_is_not_enough() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let role = new_id("role");
        let tx = db.begin_write().await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set(role.clone()),
            team_id: Set(Some(install.team.id.clone())),
            name: Set("Settings".to_owned()),
            permissions: Set(Json(json!(["settings.read", "settings.update"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let row = members::Entity::find()
            .filter(members::Column::RoleId.eq(ROLE_MEMBER))
            .filter(members::Column::TeamId.eq(&install.team.id));
        let mut row = row.one(&*tx).await.unwrap().unwrap().into_active_model();
        row.role_id = Set(role);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let session = install.web.session(&install.team.member).await;
        install.web.call(&session, "GET /sign-in-providers", Value::Null).await.is(200);
        install.set(&install.team.member, app(&install.gitlab)).await.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn the_last_way_in_cannot_be_disconnected() {
    both(|db| async move {
        // The people of a test team have no password.
        let install = Install::new(db.clone()).await;
        let session = install.connected().await;
        let web = &install.web;
        let list = web.call(&session, "GET /me/linked-accounts", Value::Null).await.is(200);
        let remove =
            format!("DELETE /me/linked-accounts/{}", list["items"][0]["id"].as_str().unwrap());
        web.call(&session, &remove, Value::Null).await.fails(409, "conflict");
        let admin = web.fresh_session(&install.team.admin).await;
        web.call(&admin, &remove, Value::Null).await.fails(404, "not_found");

        let tx = db.begin_write().await.unwrap();
        let row = users::Entity::find_by_id(&install.team.member.id).one(&*tx).await;
        let mut row = row.unwrap().unwrap().into_active_model();
        row.password_hash = Set(Some("x".to_owned().into()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        web.call(&session, &remove, Value::Null).await.is(200);
        problem(&install.sign_in(person("7")).await, "unknown");
    })
    .await;
}

/// Every start asks the provider, and nobody has to be signed in for it.
#[tokio::test]
async fn one_address_cannot_start_without_end() {
    both(|db| async move {
        let install = Install::new(db).await;
        // One for each database, because they share the counts.
        static NEXT: AtomicU8 = AtomicU8::new(1);
        let ip = format!("203.0.113.{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let from = async |ip: &str| {
            let mut request = common::request("", START, Value::Null);
            request.headers_mut().insert("x-forwarded-for", ip.parse().unwrap());
            install.web.send(request).await
        };
        for _ in 0..200 {
            assert!(from(&ip).await.location.starts_with(&install.gitlab.issuer));
        }
        problem(&from(&ip).await, "too_many");
        assert!(from("198.51.100.1").await.location.starts_with(&install.gitlab.issuer));
    })
    .await;
}

const NEW: &str = "grace@example.com";

/// The token of an invite, and its ID.
async fn invite(install: &Install, email: &str) -> (String, String) {
    let admin = install.web.session(&install.team.admin).await;
    let new = json!({ "team_id": install.team.id, "email": email, "role_id": ROLE_MEMBER });
    let made = install.web.call(&admin, "POST /invites", new).await.is(200);
    let token = made["url"].as_str().unwrap().split_once("token=").unwrap().1.to_owned();
    (token, made["id"].as_str().unwrap().to_owned())
}

fn join(token: &str) -> Value {
    json!({ "token": token, "provider": "gitlab", "name": "Grace Hopper" })
}

const JOIN: &str = "POST /sign-in/invite/with";

/// Goes to GitLab with an invite. Gives the cookies and the address.
async fn away(install: &Install, token: &str) -> (String, String) {
    let start = install.web.call("", JOIN, join(token)).await;
    let cookies = cookies(&start);
    (cookies, start.is(200)["url"].as_str().unwrap().to_owned())
}

async fn accounts(db: &Db) -> usize {
    users::Entity::find().all(db.read()).await.unwrap().len()
}

#[tokio::test]
async fn someone_new_joins_with_an_invite_and_an_account_from_elsewhere() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let web = &install.web;
        let (token, _) = invite(&install, NEW).await;
        let (first, second) = (away(&install, &token).await, away(&install, &token).await);
        // The link counts and not the email at GitLab, which is another one here.
        let done = install.back(&first.0, &first.1, person("9")).await;
        assert_eq!((done.status, &*done.location), (303, "/"), "{}", done.text);
        let session = cookies(&done);
        let me = web.call(&session, "GET /me", Value::Null).await.is(200);
        assert_eq!((&me["email"], &me["name"]), (&json!(NEW), &json!("Grace Hopper")));
        let joined = members::Entity::find()
            .filter(members::Column::UserId.eq(me["id"].as_str().unwrap()))
            .all(db.read());
        let joined = joined.await.unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!((&joined[0].team_id, &*joined[0].role_id), (&install.team.id, ROLE_MEMBER));
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        for name in ["invites.accept", "me.link_account", "sign_in"] {
            assert!(events.iter().any(|event| event.action == name), "{name}");
        }

        // The link works once, also for somebody who had gone to GitLab before.
        problem(&install.back(&second.0, &second.1, person("10")).await, "invite");
        web.call("", JOIN, join(&token)).await.fails(404, "not_found");
        problem(&install.sign_in(person("10")).await, "unknown");
        assert_eq!(install.sign_in(person("9")).await.location, "/");
    })
    .await;
}

#[tokio::test]
async fn an_account_from_elsewhere_is_no_way_around_the_invite() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let web = &install.web;
        install.connected().await;
        web.call("", JOIN, join("made up")).await.fails(404, "not_found");
        let (token, id) = invite(&install, NEW).await;
        let nameless = json!({ "token": token, "provider": "gitlab", "name": " " });
        web.call("", JOIN, nameless).await.fails(400, "invalid");
        let other = json!({ "token": token, "provider": "github", "name": "Grace" });
        web.call("", JOIN, other).await.fails(404, "not_found");
        let before = accounts(&db).await;

        // It belongs to somebody here already.
        let (cookies, url) = away(&install, &token).await;
        problem(&install.back(&cookies, &url, person("7")).await, "taken");
        // Somebody took the invite back in the meantime.
        let (cookies, url) = away(&install, &token).await;
        let admin = web.session(&install.team.admin).await;
        web.call(&admin, &format!("DELETE /invites/{id}"), Value::Null).await.is(200);
        problem(&install.back(&cookies, &url, person("9")).await, "invite");
        // Somebody got an account with this email in the meantime, such as from SCIM.
        let (token, _) = invite(&install, NEW).await;
        let (cookies, url) = away(&install, &token).await;
        assert_eq!(accounts(&db).await, before);
        let tx = db.begin_write().await.unwrap();
        users::Entity::insert(users::ActiveModel {
            id: Set(new_id("usr")),
            email: Set(NEW.to_owned()),
            name: Set("Grace".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        problem(&install.back(&cookies, &url, person("9")).await, "has_account");
        web.call("", JOIN, join(&token)).await.fails(409, "conflict");
        assert_eq!(accounts(&db).await, before + 1);
        problem(&install.sign_in(person("9")).await, "unknown");
    })
    .await;
}

#[tokio::test]
async fn a_team_with_only_company_login_refuses_an_invite_with_an_account_from_elsewhere() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let (token, _) = invite(&install, NEW).await;
        let before = accounts(&db).await;
        let (cookies, url) = away(&install, &token).await;
        let tx = db.begin_write().await.unwrap();
        teams::Entity::update_many()
            .col_expr(teams::Column::RequireSso, Expr::value(true))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        problem(&install.back(&cookies, &url, person("9")).await, "company_login_needed");
        install.web.call("", JOIN, join(&token)).await.fails(409, "conflict");
        assert_eq!(accounts(&db).await, before);
        // The invite is still good for the company login.
        let look = json!({ "token": token });
        install.web.call("", "POST /sign-in/invite/check", look).await.is(200);
    })
    .await;
}
