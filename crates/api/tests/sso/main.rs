//! Company sign-in, with stand-ins for the providers and the SAML helper.

#[path = "../common/mod.rs"]
mod common;
mod stand_in;

use std::{cell::RefCell, collections::BTreeMap, time::Duration};

use axum::{
    body::Body,
    http::{Request, header},
};
use common::Web;
use http_body_util::BodyExt;
use podnest_actions::{
    Actor, ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER,
    areas::{
        account::{AskForNewEmail, ChangeOwnEmail},
        password::needs_company_login,
    },
    run,
    testing::Team,
};
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{
        audit_events, invites, linked_accounts, members, roles, scim_users, sessions, teams, users,
    },
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};
use stand_in::{Oidc, Person, query, saml_helper};
use tower::ServiceExt;

const HERE: &str = "https://deploy.example.com";

/// Keeps cookies like a browser.
#[derive(Default)]
struct Browser {
    cookies: RefCell<BTreeMap<String, String>>,
    /// The last `Set-Cookie` lines, as they were sent.
    set: RefCell<Vec<String>>,
}

struct Page {
    status: u16,
    location: String,
    text: String,
}

impl Page {
    /// What went wrong, from the address of the sign-in page.
    #[track_caller]
    fn problem(self) -> String {
        assert_eq!(self.status, 303, "{}", self.text);
        let problem = self.location.strip_prefix("/sign-in?problem=");
        problem.unwrap_or_else(|| panic!("went to {}", self.location)).to_owned()
    }

    #[track_caller]
    fn signed_in(self) {
        assert_eq!((self.status, &*self.location), (303, "/"), "{}", self.text);
    }
}

impl Browser {
    async fn send(
        &self,
        web: &Web,
        line: &str,
        origin: Option<&str>,
        body: Option<(&str, String)>,
    ) -> Page {
        let (method, path) = line.split_once(' ').unwrap();
        let cookies: Vec<_> =
            self.cookies.borrow().iter().map(|(name, value)| format!("{name}={value}")).collect();
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("host", "deploy.example.com")
            .header("cookie", cookies.join("; "));
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        let request = match body {
            Some((kind, body)) => request.header("content-type", kind).body(Body::from(body)),
            None => request.body(Body::empty()),
        };
        let answer = web.router.clone().oneshot(request.unwrap()).await.unwrap();
        let headers = answer.headers();
        let set = headers.get_all(header::SET_COOKIE).iter();
        let set: Vec<_> = set.map(|cookie| cookie.to_str().unwrap().to_owned()).collect();
        for cookie in &set {
            let (name, value) = cookie.split(';').next().unwrap().split_once('=').unwrap();
            match cookie.contains("Max-Age=0") {
                true => self.cookies.borrow_mut().remove(name),
                false => self.cookies.borrow_mut().insert(name.to_owned(), value.to_owned()),
            };
        }
        self.set.replace(set);
        let location = headers.get(header::LOCATION).map(|to| to.to_str().unwrap().to_owned());
        let status = answer.status().as_u16();
        let text = answer.into_body().collect().await.unwrap().to_bytes();
        Page {
            status,
            location: location.unwrap_or_default(),
            text: String::from_utf8(text.to_vec()).unwrap(),
        }
    }

    async fn get(&self, web: &Web, path: &str) -> Page {
        self.send(web, &format!("GET {path}"), None, None).await
    }

    /// The form on the provider's page, which the browser sends from there.
    async fn post_answer(&self, web: &Web, id: &str, answer: &Value) -> Page {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("SAMLResponse", &answer.to_string())
            .append_pair("RelayState", "x")
            .finish();
        let body = Some(("application/x-www-form-urlencoded", body));
        let line = format!("POST /sso/{id}/callback");
        self.send(web, &line, Some("https://idp.acme.com"), body).await
    }

    /// Goes through a whole sign-in with OpenID Connect.
    async fn sign_in(&self, web: &Web, oidc: &Oidc, id: &str, person: Person) -> Page {
        self.sign_in_from(web, oidc, id, &format!("/sso/{id}/start"), person).await
    }

    async fn sign_in_from(
        &self,
        web: &Web,
        oidc: &Oidc,
        id: &str,
        start: &str,
        person: Person,
    ) -> Page {
        let page = self.get(web, start).await;
        assert!(page.location.starts_with(&oidc.issuer), "went to {}", page.location);
        let back = oidc.sign_in(&page.location, person);
        self.get(web, &format!("/sso/{id}/callback?{back}")).await
    }

    /// The email of who is signed in here.
    async fn me(&self, web: &Web) -> Option<String> {
        let page = self.get(web, "/me").await;
        let me: Value = serde_json::from_str(&page.text).unwrap();
        me["email"].as_str().map(str::to_owned)
    }
}

fn person(subject: &str, email: &str) -> Person {
    Person { subject: subject.into(), email: Some(email.into()), verified: Some(true) }
}

/// The emails of `Team::new` are `role_owner@team.example` and so on.
const MEMBER: &str = "role_member@team.example";

fn new_oidc(team: &Team, issuer: &str) -> Value {
    json!({
        "team_id": team.id, "kind": "oidc", "name": "Acme", "domains": ["team.example"],
        "settings": { "issuer": issuer, "client_id": "podnest", "client_secret": "hunter2" },
    })
}

fn new_saml(team: &Team) -> Value {
    json!({
        "team_id": team.id, "kind": "saml", "name": "Acme", "domains": ["team.example"],
        "settings": {},
    })
}

async fn create(web: &Web, team: &Team, new: Value) -> String {
    let owner = web.session(&team.owner).await;
    let done = web.call(&owner, "POST /sso-connections", new).await.is(200);
    done["id"].as_str().unwrap().to_owned()
}

async fn with_oidc(db: Db) -> (Web, Team, Oidc, String) {
    let (web, team) = Web::with_team(db).await;
    let oidc = Oidc::start().await;
    let id = create(&web, &team, new_oidc(&team, &oidc.issuer)).await;
    (web, team, oidc, id)
}

async fn events(db: &Db, name: &str) -> Vec<audit_events::Model> {
    let events = audit_events::Entity::find().filter(audit_events::Column::Action.eq(name));
    events.all(db.read()).await.unwrap()
}

async fn join(db: &Db, team: &str, user: &Actor) {
    let tx = db.begin_write().await.unwrap();
    members::Entity::insert(members::ActiveModel {
        id: Set(new_id("mbr")),
        team_id: Set(team.to_owned()),
        user_id: Set(user.id.clone()),
        role_id: Set(ROLE_MEMBER.to_owned()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn invite(web: &Web, team: &Team, email: &str, token: &str) {
    let tx = web.cx.db.begin_write().await.unwrap();
    invites::Entity::insert(invites::ActiveModel {
        id: Set(new_id("inv")),
        team_id: Set(team.id.clone()),
        email: Set(email.to_owned()),
        role_id: Set(ROLE_ADMIN.to_owned()),
        token_hash: Set(guard::hash_token(token)),
        expires_at: Set(web.cx.clock.now_ms() + 60_000),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

// Settings

#[tokio::test]
async fn an_owner_sets_up_openid_connect() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let id = create(&web, &team, new_oidc(&team, "https://login.acme.com")).await;
        let one = format!("GET /sso-connections/{id}");
        let shown = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!(shown["name"], "Acme");
        assert_eq!(shown["enabled"], true);
        assert_eq!(shown["ready"], true);
        let settings = json!({ "issuer": "https://login.acme.com", "client_id": "podnest" });
        assert_eq!(shown["settings"], settings);
        // This is what the person copies into the provider.
        assert_eq!(shown["callback_url"], format!("{HERE}/api/v1/sso/{id}/callback"));
        let list = web.call(&owner, "GET /sso-connections", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([shown]));

        // An empty secret keeps the old one.
        let change = format!("PATCH /sso-connections/{id}");
        let edit = json!({ "name": "New", "settings": { "client_id": "p2", "client_secret": "" } });
        let done = web.call(&owner, &change, edit).await.is(200);
        let shown = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!(
            (&shown["name"], &shown["settings"]["client_id"]),
            (&json!("New"), &json!("p2"))
        );
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let shown = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!((&shown["name"], &shown["settings"]), (&json!("Acme"), &settings));

        let done = web.call(&owner, &format!("DELETE /sso-connections/{id}"), Value::Null).await;
        let undo = done.is(200)["audit_event_id"].as_str().unwrap().to_owned();
        web.call(&owner, &one, Value::Null).await.fails(404, "not_found");
        web.call(&owner, &format!("POST /audit-events/{undo}/undo"), Value::Null).await.is(200);
        let again = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!(again, shown);

        let all = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(!format!("{all:?}").contains("hunter2"));
    })
    .await;
}

#[tokio::test]
async fn the_secret_is_not_sent_to_a_new_address() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = create(&web, &team, new_oidc(&team, "https://login.acme.com")).await;
        let change = format!("PATCH /sso-connections/{id}");
        let edit = json!({ "settings": { "issuer": "https://evil.example" } });
        let body = web.call(&owner, &change, edit).await.is(400);
        assert_eq!(body["error"]["field"], "client_secret");
        let edit = json!({
            "settings": { "issuer": "https://login2.acme.com", "client_secret": "new" }
        });
        web.call(&owner, &change, edit).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn only_an_owner_changes_company_logins() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let id = create(&web, &team, new_oidc(&team, "https://login.acme.com")).await;
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        let new = new_oidc(&team, "https://login.acme.com");
        web.call(&stranger, "POST /sso-connections", new.clone()).await.fails(404, "not_found");
        let list = web.call(&stranger, "GET /sso-connections", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        for person in [&team.admin, &team.member] {
            let person = web.session(person).await;
            web.call(&person, "POST /sso-connections", new.clone()).await.fails(403, "forbidden");
        }
        let admin = web.session(&team.admin).await;
        let edit = json!({ "enabled": false });
        for (line, body) in [("PATCH", edit), ("DELETE", Value::Null)] {
            let line = format!("{line} /sso-connections/{id}");
            web.call(&admin, &line, body.clone()).await.fails(403, "forbidden");
            web.call(&stranger, &line, body).await.fails(404, "not_found");
        }
        web.call(&stranger, &format!("GET /sso-connections/{id}"), Value::Null)
            .await
            .fails(404, "not_found");
    })
    .await;
}

/// Whoever chooses the provider can sign in as the Owner, so `sso.*` alone must not be enough.
#[tokio::test]
async fn a_role_with_less_than_everything_cannot_add_one() {
    both(|db| async move {
        let (web, team, _, id) = with_oidc(db.clone()).await;
        let tx = db.begin_write().await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set("role_helpdesk".to_owned()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Helpdesk".to_owned()),
            permissions: Set(Json(json!(["*.read", "sso.*"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let row = members::Entity::find().filter(members::Column::UserId.eq(&team.member.id));
        let mut row = row.one(&*tx).await.unwrap().unwrap().into_active_model();
        row.role_id = Set("role_helpdesk".to_owned());
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let helpdesk = web.session(&team.member).await;
        let new = new_oidc(&team, "https://evil.example");
        web.call(&helpdesk, "POST /sso-connections", new).await.fails(403, "forbidden");
        let edit = json!({ "domains": ["evil.example"] });
        let change = format!("PATCH /sso-connections/{id}");
        web.call(&helpdesk, &change, edit).await.fails(403, "forbidden");
        web.call(&helpdesk, &format!("DELETE /sso-connections/{id}"), Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn wrong_settings_name_the_field() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let good = new_oidc(&team, "https://login.acme.com");
        for (place, value, field) in [
            ("/settings/issuer", json!("login.acme.com"), "issuer"),
            ("/settings/client_id", json!(""), "client_id"),
            ("/settings/client_secret", json!(5), "client_secret"),
            ("/settings", json!({ "isuer": "x" }), "isuer"),
            ("/settings", json!([]), "settings"),
            ("/domains", json!(["acme"]), "domains"),
            ("/name", json!(" "), "name"),
        ] {
            let mut new = good.clone();
            *new.pointer_mut(place).unwrap() = value;
            let body = web.call(&owner, "POST /sso-connections", new).await.is(400);
            assert_eq!(body["error"]["field"], field, "{body}");
        }
    })
    .await;
}

#[tokio::test]
async fn an_owner_sets_up_saml() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        // The provider needs our side first, so nothing about it is needed yet.
        let id = create(&web, &team, new_saml(&team)).await;
        let one = format!("GET /sso-connections/{id}");
        let first = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!(first["ready"], false);
        let metadata_url = format!("{HERE}/api/v1/sso/{id}/metadata");
        assert_eq!(first["metadata_url"], metadata_url);
        let certificate = first["settings"]["certificate"].as_str().unwrap();
        assert!(certificate.starts_with("-----BEGIN CERTIFICATE-----"), "{certificate}");
        assert!(!first.to_string().contains("PRIVATE"), "{first}");

        // A provider reads this address by itself, without an account.
        let xml = Browser::default().get(&web, &format!("/sso/{id}/metadata")).await;
        assert_eq!(xml.status, 200);
        assert!(xml.text.contains(&format!("entityID=\"{metadata_url}\"")), "{}", xml.text);
        assert!(xml.text.contains(&format!("Location=\"{HERE}/api/v1/sso/{id}/callback\"")));
        assert!(xml.text.contains(certificate.lines().nth(1).unwrap()), "{}", xml.text);

        // Not started yet, which a person can wait for.
        let change = format!("PATCH /sso-connections/{id}");
        let edit = |xml: &str| json!({ "settings": { "metadata": xml } });
        let message = web.call(&owner, &change, edit("<good/>")).await.fails(409, "conflict");
        assert!(message.contains("SAML helper"), "{message}");
        Browser::default().get(&web, &format!("/sso/{id}/start")).await.problem();

        saml_helper(web.folder.path());
        let body = web.call(&owner, &change, edit("<bad/>")).await.is(400);
        assert_eq!(body["error"]["field"], "metadata");
        web.call(&owner, &change, edit("<good/>")).await.is(200);
        let shown = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!(shown["ready"], true);
        assert_eq!(shown["settings"]["idp_issuer"], "https://idp.acme.com");
        assert_eq!(shown["settings"]["certificate"], first["settings"]["certificate"]);

        // Without metadata, the same three things are typed in.
        for (name, wrong) in [
            ("idp_sign_in_url", "javascript:alert(1)"),
            ("idp_certificates", "not a certificate"),
            ("private_key", "mine"),
        ] {
            let edit = json!({ "settings": { name: wrong } });
            let body = web.call(&owner, &change, edit).await.is(400);
            assert_eq!(body["error"]["field"], name);
        }
        let all = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(!format!("{all:?}").contains("PRIVATE"));
    })
    .await;
}

#[tokio::test]
async fn the_sign_in_page_finds_the_company_by_email() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = create(&web, &team, new_oidc(&team, "https://login.acme.com")).await;
        let find = |email: &str| format!("GET /sso/find?email={email}");
        let found = web.call("", &find("Anyone@Team.example"), Value::Null).await.is(200);
        assert_eq!(found, json!([{ "id": id, "name": "Acme", "kind": "oidc" }]));
        for email in ["a@sub.team.example", "a@example", "team.example", ""] {
            assert_eq!(web.call("", &find(email), Value::Null).await.is(200), json!([]));
        }
        let edit = json!({ "enabled": false });
        web.call(&owner, &format!("PATCH /sso-connections/{id}"), edit).await.is(200);
        assert_eq!(web.call("", &find(MEMBER), Value::Null).await.is(200), json!([]));
        assert_eq!(
            Browser::default().get(&web, &format!("/sso/{id}/start")).await.problem(),
            "off"
        );
    })
    .await;
}

#[tokio::test]
async fn the_first_team_can_show_its_login_to_everybody() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db).await;
        let owner = web.session(&team.owner).await;
        let (read, change) =
            (format!("GET /sso-connections/{id}"), format!("PATCH /sso-connections/{id}"));
        let buttons = async || web.call("", "GET /sso/buttons", Value::Null).await.is(200);
        let this = json!([{ "id": id, "name": "Acme", "kind": "oidc" }]);
        // Off by default.
        assert_eq!(buttons().await, json!([]));
        let shown = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(shown["on_sign_in_page"], false);

        let on = json!({ "on_sign_in_page": true });
        let admin = web.session(&team.admin).await;
        web.call(&admin, &change, on.clone()).await.fails(403, "forbidden");
        let plan = web.call(&owner, &format!("{change}?plan=true"), on.clone()).await.is(200);
        assert!(plan.to_string().contains("sees the name Acme."), "{plan}");
        web.call(&owner, &change, on.clone()).await.is(200);
        assert_eq!(buttons().await, this);
        // Another change keeps it, it is no setting of the provider, and the login works.
        let edit = json!({ "settings": { "client_id": "podnest" } });
        web.call(&owner, &change, edit).await.is(200);
        assert_eq!(buttons().await, this);
        let shown = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(shown["on_sign_in_page"], true);
        assert_eq!(shown["settings"].as_object().unwrap().len(), 2);
        Browser::default().sign_in(&web, &oidc, &id, person("m", MEMBER)).await.signed_in();

        // A login that is off has no button, and comes back with it.
        web.call(&owner, &change, json!({ "enabled": false })).await.is(200);
        assert_eq!(buttons().await, json!([]));
        web.call(&owner, &change, json!({ "enabled": true })).await.is(200);
        assert_eq!(buttons().await, this);
        web.call(&owner, &change, json!({ "on_sign_in_page": false })).await.is(200);
        assert_eq!(buttons().await, json!([]));

        // One that is not ready has none either.
        let saml = create(&web, &team, new_saml(&team)).await;
        web.call(&owner, &format!("PATCH /sso-connections/{saml}"), on.clone()).await.is(200);
        assert_eq!(buttons().await, json!([]));

        // The page is everybody's, so another team cannot put a name of its choice there.
        let other = Team::add(&web.cx, "other").await;
        let theirs = create(&web, &other, new_oidc(&other, &oidc.issuer)).await;
        let stranger = web.session(&other.owner).await;
        let line = format!("PATCH /sso-connections/{theirs}");
        let refused = web.call(&stranger, &line, on).await.is(400);
        assert_eq!(refused["error"]["field"], "on_sign_in_page", "{refused}");
        let line = format!("GET /sso-connections/{theirs}");
        let shown = web.call(&stranger, &line, Value::Null).await.is(200);
        assert_eq!(shown["on_sign_in_page"], Value::Null);
        assert_eq!(buttons().await, json!([]));
    })
    .await;
}

#[tokio::test]
async fn a_team_with_forced_company_login_keeps_its_last_one() {
    both(|db| async move {
        let (web, team, _, id) = with_oidc(db.clone()).await;
        let owner = web.session(&team.owner).await;
        assert!(!needs_company_login(db.read(), &team.member.id).await.unwrap());
        let tx = db.begin_write().await.unwrap();
        let row = teams::Entity::find_by_id(&team.id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.require_sso = Set(true);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let (change, off) = (format!("PATCH /sso-connections/{id}"), json!({ "enabled": false }));
        let delete = format!("DELETE /sso-connections/{id}");
        web.call(&owner, &change, off.clone()).await.fails(409, "conflict");
        web.call(&owner, &delete, Value::Null).await.fails(409, "conflict");
        create(&web, &team, new_oidc(&team, "https://login.acme.com")).await;
        web.call(&owner, &change, off).await.is(200);
        web.call(&owner, &delete, Value::Null).await.is(200);

        // Its Owner can still get in when the provider is down.
        for (who, required) in [(&team.member, true), (&team.admin, true), (&team.owner, false)] {
            assert_eq!(needs_company_login(db.read(), &who.id).await.unwrap(), required);
        }
    })
    .await;
}

// Signing in

#[tokio::test]
async fn a_member_signs_in_with_openid_connect() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let browser = Browser::default();
        browser
            .sign_in(&web, &oidc, &id, person("u1", "Role_Member@Team.example"))
            .await
            .signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some(MEMBER));
        assert_eq!(browser.cookies.borrow().len(), 1, "only the session is left");

        // From now on it is the subject that counts, whatever the email says.
        let browser = Browser::default();
        browser.sign_in(&web, &oidc, &id, person("u1", "new@elsewhere.example")).await.signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some(MEMBER));

        let events = events(&db, "sign_in").await;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].team_id.as_deref(), Some(&*team.id));
        assert_eq!(events[0].actor_id.as_deref(), Some(&*team.member.id));
    })
    .await;
}

#[tokio::test]
async fn a_member_signs_in_with_saml() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let seen = saml_helper(web.folder.path());
        let mut new = new_saml(&team);
        new["settings"] = json!({ "metadata": "<good/>" });
        let id = create(&web, &team, new).await;
        let browser = Browser::default();
        let page = browser.get(&web, &format!("/sso/{id}/start")).await;
        assert_eq!(page.location, "https://idp.acme.com/sso?SAMLRequest=x");
        let cookie = browser.set.borrow()[0].clone();
        // Without `SameSite=None` the browser leaves it out when the provider's page sends the form.
        for part in ["__Host-", "HttpOnly", "Secure", "SameSite=None", "Path=/"] {
            assert!(cookie.contains(part), "{cookie}");
        }
        let answer = json!({ "name_id": "n1", "email": MEMBER, "name": "Member" });
        browser.post_answer(&web, &id, &answer).await.signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some(MEMBER));

        let seen = seen.lock().unwrap();
        let (_, start) = seen.iter().find(|(path, _)| path == "/start").unwrap();
        let (_, finish) = seen.iter().find(|(path, _)| path == "/finish").unwrap();
        assert_eq!(start["connection"], finish["connection"]);
        assert!(start["connection"]["private_key"].as_str().unwrap().contains("PRIVATE KEY"));
        assert_eq!(start["connection"]["idp_certificates"].as_array().unwrap().len(), 1);
        assert_eq!(finish["request_id"], "_2");
    })
    .await;
}

#[tokio::test]
async fn each_request_is_accepted_once() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let browser = Browser::default();
        let page = browser.get(&web, &format!("/sso/{id}/start")).await;
        let back = oidc.sign_in(&page.location, person("u1", MEMBER));
        let back = format!("/sso/{id}/callback?{back}");
        let before = browser.cookies.borrow().clone();
        browser.get(&web, &back).await.signed_in();
        // The same cookie and the same answer again. The stand-in would take both.
        let thief = Browser { cookies: before.into(), ..Default::default() };
        assert_eq!(thief.get(&web, &back).await.problem(), "expired");

        saml_helper(web.folder.path());
        let mut new = new_saml(&team);
        new["settings"] = json!({ "metadata": "<good/>" });
        let id = create(&web, &team, new).await;
        let browser = Browser::default();
        browser.get(&web, &format!("/sso/{id}/start")).await;
        let before = browser.cookies.borrow().clone();
        // Also if the first answer was refused.
        assert_eq!(browser.post_answer(&web, &id, &json!("bad")).await.problem(), "refused");
        let answer = json!({ "name_id": "n1", "email": MEMBER, "name": null });
        let thief = Browser { cookies: before.into(), ..Default::default() };
        assert_eq!(thief.post_answer(&web, &id, &answer).await.problem(), "expired");
        assert_eq!(
            sessions::Entity::find()
                .filter(sessions::Column::UserId.eq(&team.member.id))
                .count(db.read())
                .await
                .unwrap(),
            1
        );
        // The reason is for the owner, not for the person in front of the sign-in page.
        let failed = events(&db, "sign_in.failed").await;
        let why = failed.last().unwrap().after.as_ref().unwrap().0.to_string();
        assert!(why.contains("The signature is missing."), "{why}");
    })
    .await;
}

#[tokio::test]
async fn an_answer_must_fit_the_browser_the_connection_and_the_time() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db).await;
        let other = create(&web, &team, new_oidc(&team, &oidc.issuer)).await;
        let start = format!("/sso/{id}/start");

        // Sent to somebody else, who would then be signed in as the attacker.
        let page = Browser::default().get(&web, &start).await;
        let back = oidc.sign_in(&page.location, person("u1", MEMBER));
        let victim = Browser::default();
        assert_eq!(
            victim.get(&web, &format!("/sso/{id}/callback?{back}")).await.problem(),
            "expired"
        );
        victim.get(&web, &start).await;
        let page = victim.get(&web, &format!("/sso/{id}/callback?{back}")).await;
        assert_eq!(page.problem(), "expired", "it has another state");

        let browser = Browser::default();
        let page = browser.get(&web, &start).await;
        let back = oidc.sign_in(&page.location, person("u1", MEMBER));
        let page = browser.get(&web, &format!("/sso/{other}/callback?{back}")).await;
        assert_eq!(page.problem(), "expired", "it is for another connection");

        let page = browser.get(&web, &start).await;
        let back = oidc.sign_in(&page.location, person("u1", MEMBER));
        team.clock.advance(Duration::from_secs(10 * 60));
        let page = browser.get(&web, &format!("/sso/{id}/callback?{back}")).await;
        assert_eq!(page.problem(), "expired");
        assert_eq!(browser.me(&web).await, None);
    })
    .await;
}

/// Both tabs share one cookie, and it belongs to the newer one.
#[tokio::test]
async fn an_older_tab_does_not_end_the_newer_one() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db).await;
        let other = create(&web, &team, new_oidc(&team, &oidc.issuer)).await;
        let browser = Browser::default();
        let callback = format!("/sso/{id}/callback");
        let older = browser.get(&web, &format!("/sso/{id}/start")).await;
        let newer = browser.get(&web, &format!("/sso/{id}/start")).await;
        let kept = browser.cookies.borrow().clone();

        let back = oidc.sign_in(&older.location, person("u1", MEMBER));
        assert_eq!(browser.get(&web, &format!("{callback}?{back}")).await.problem(), "expired");
        assert_eq!(*browser.cookies.borrow(), kept, "the newer tab still needs it");
        // Any website can send the browser here, without a state, with a made-up one, as another
        // kind of company login, or to another connection.
        for query in ["", "code=x", "state=", "error=access_denied", "code=x&state=made-up"] {
            let page = browser.get(&web, &format!("{callback}?{query}")).await;
            assert_eq!(page.problem(), "expired", "{query}");
        }
        assert_eq!(browser.post_answer(&web, &id, &json!("x")).await.problem(), "expired");
        let back = oidc.sign_in(&newer.location, person("u1", MEMBER));
        let page = browser.get(&web, &format!("/sso/{other}/callback?{back}")).await;
        assert_eq!(page.problem(), "expired");
        assert_eq!(*browser.cookies.borrow(), kept);
        assert_eq!(browser.me(&web).await, None);

        let back = oidc.sign_in(&newer.location, person("u1", MEMBER));
        browser.get(&web, &format!("{callback}?{back}")).await.signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some(MEMBER));
        assert!(!browser.cookies.borrow().contains_key("__Host-podnest_sso"));
        // The right state counts once, also for a browser that kept the cookie.
        let thief = Browser { cookies: kept.into(), ..Default::default() };
        let back = oidc.sign_in(&newer.location, person("u1", MEMBER));
        assert_eq!(thief.get(&web, &format!("{callback}?{back}")).await.problem(), "expired");
    })
    .await;
}

/// The right state is used up, whatever becomes of the answer.
#[tokio::test]
async fn a_no_with_the_right_state_ends_the_sign_in() {
    both(|db| async move {
        let (web, _team, oidc, id) = with_oidc(db).await;
        let browser = Browser::default();
        let page = browser.get(&web, &format!("/sso/{id}/start")).await;
        let kept = browser.cookies.borrow().clone();
        let back = oidc.sign_in(&page.location, person("u1", MEMBER));
        let state = back.split('&').find(|part| part.starts_with("state=")).unwrap();
        let no = format!("/sso/{id}/callback?error=access_denied&{state}");
        assert_eq!(browser.get(&web, &no).await.problem(), "refused");
        assert!(browser.cookies.borrow().is_empty());
        let thief = Browser { cookies: kept.into(), ..Default::default() };
        let back = format!("/sso/{id}/callback?{back}");
        assert_eq!(thief.get(&web, &back).await.problem(), "expired");
    })
    .await;
}

#[tokio::test]
async fn an_email_counts_only_for_the_own_team_and_domain() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let change = format!("PATCH /sso-connections/{id}");
        let owner = web.session(&team.owner).await;
        // An owner can write down any domain, also of a company that is not theirs.
        let edit = json!({ "domains": ["team.example", "other.example"] });
        web.call(&owner, &change, edit).await.is(200);
        let try_as = async |person: Person| {
            let browser = Browser::default();
            let problem = browser.sign_in(&web, &oidc, &id, person).await.problem();
            assert_eq!(browser.me(&web).await, None);
            problem
        };
        assert_eq!(try_as(person("u1", "role_owner@other.example")).await, "unknown");
        assert_eq!(try_as(person("u1", "nobody@team.example")).await, "unknown");
        for verified in [Some(false), None] {
            assert_eq!(try_as(Person { verified, ..person("u1", MEMBER) }).await, "unverified");
        }
        assert_eq!(try_as(Person { email: None, ..person("u1", "") }).await, "unverified");
        web.call(&owner, &change, json!({ "domains": ["other.example"] })).await.is(200);
        assert_eq!(try_as(person("u1", MEMBER)).await, "unknown");
        assert_eq!(linked_accounts::Entity::find().count(db.read()).await.unwrap(), 0);
        let _ = other;
    })
    .await;
}

#[tokio::test]
async fn who_left_or_was_disabled_stays_out() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        for (user, email) in [(&team.member, MEMBER), (&team.admin, "role_admin@team.example")] {
            Browser::default().sign_in(&web, &oidc, &id, person(email, email)).await.signed_in();
            let _ = user;
        }
        let tx = db.begin_write().await.unwrap();
        members::Entity::delete_many()
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        let admin = users::Entity::find_by_id(&team.admin.id).one(&*tx).await.unwrap().unwrap();
        let mut admin = admin.into_active_model();
        admin.disabled_at = Set(Some(1));
        admin.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        for email in [MEMBER, "role_admin@team.example"] {
            let browser = Browser::default();
            let page = browser.sign_in(&web, &oidc, &id, person(email, email)).await;
            assert_eq!(page.problem(), "unknown");
        }
    })
    .await;
}

#[tokio::test]
async fn an_old_address_of_somebody_else_is_not_enough() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        Browser::default().sign_in(&web, &oidc, &id, person("u1", MEMBER)).await.signed_in();
        // The company gave the address to a new colleague.
        let page = Browser::default().sign_in(&web, &oidc, &id, person("u2", MEMBER)).await;
        assert_eq!(page.problem(), "changed");

        // A new provider counts its people from 1 again.
        let next = Oidc::start().await;
        let owner = web.session(&team.owner).await;
        let edit = json!({ "settings": { "issuer": next.issuer, "client_secret": "hunter2" } });
        web.call(&owner, &format!("PATCH /sso-connections/{id}"), edit).await.is(200);
        let browser = Browser::default();
        browser
            .sign_in(&web, &next, &id, person("u1", "role_admin@team.example"))
            .await
            .signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some("role_admin@team.example"));
    })
    .await;
}

/// Whoever runs a team chooses its provider, so they could sign in as anyone in it. That must not
/// open the person's other teams.
#[tokio::test]
async fn a_team_cannot_reach_into_another_team() {
    both(|db| async move {
        let (web, first) = Web::with_team(db.clone()).await;
        let team = Team::add(&web.cx, "second").await;
        let oidc = Oidc::start().await;
        let mut new = new_oidc(&team, &oidc.issuer);
        new["domains"] = json!(["second.example", "team.example"]);
        let id = create(&web, &team, new).await;
        let email = "role_member@second.example";
        Browser::default().sign_in(&web, &oidc, &id, person("u1", email)).await.signed_in();
        join(&db, &first.id, &team.member).await;
        join(&db, &team.id, &first.owner).await;
        for who in [person("u1", email), person("u2", "role_owner@team.example")] {
            let page = Browser::default().sign_in(&web, &oidc, &id, who).await;
            assert_eq!(page.problem(), "other_teams");
        }

        // The person can decide to trust it, while signed in.
        let session = web.fresh_session(&team.member).await;
        let browser = Browser::default();
        let (name, value) = session.split_once('=').unwrap();
        browser.cookies.borrow_mut().insert(name.to_owned(), value.to_owned());
        let link = format!("POST /sso/{id}/link");
        assert_eq!(browser.send(&web, &link, Some("https://evil.example"), None).await.status, 403);
        assert_eq!(Browser::default().send(&web, &link, Some(HERE), None).await.status, 401);
        let page = browser.send(&web, &link, Some(HERE), None).await;
        assert_eq!(page.status, 200, "{}", page.text);
        let url: Value = serde_json::from_str(&page.text).unwrap();
        let back = oidc.sign_in(url["url"].as_str().unwrap(), person("u1", email));
        browser.get(&web, &format!("/sso/{id}/callback?{back}")).await.signed_in();
        assert_eq!(events(&db, "sso.link").await.len(), 1);

        let browser = Browser::default();
        browser.sign_in(&web, &oidc, &id, person("u1", email)).await.signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some(email));
    })
    .await;
}

#[tokio::test]
async fn a_signed_in_person_connects_an_account_without_a_checked_email() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let nameless = |subject: &str| Person { subject: subject.into(), ..Default::default() };
        let link = async |user: &Actor, subject: &str, sign_out: bool| {
            let session = web.fresh_session(user).await;
            let browser = Browser::default();
            let (name, value) = session.split_once('=').unwrap();
            browser.cookies.borrow_mut().insert(name.to_owned(), value.to_owned());
            let page = browser.send(&web, &format!("POST /sso/{id}/link"), Some(HERE), None).await;
            let url: Value = serde_json::from_str(&page.text).unwrap();
            let back = oidc.sign_in(url["url"].as_str().unwrap(), nameless(subject));
            if sign_out {
                browser.send(&web, "POST /sign-out", Some(HERE), None).await;
            }
            browser.get(&web, &format!("/sso/{id}/callback?{back}")).await
        };
        link(&team.member, "u1", false).await.signed_in();
        let browser = Browser::default();
        browser.sign_in(&web, &oidc, &id, nameless("u1")).await.signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some(MEMBER));

        assert_eq!(link(&team.admin, "u1", false).await.problem(), "taken");
        assert_eq!(link(&team.admin, "u2", true).await.problem(), "expired");
        // Another account takes the place of the first.
        link(&team.member, "u3", false).await.signed_in();
        let page = Browser::default().sign_in(&web, &oidc, &id, nameless("u1")).await;
        assert_eq!(page.problem(), "unverified");
        // Somebody from another team has nothing to connect here.
        let other = Team::add(&web.cx, "other").await;
        let link = format!("POST /sso/{id}/link");
        let stranger = web.fresh_session(&other.owner).await;
        web.call(&stranger, &link, Value::Null).await.fails(404, "not_found");
        // An old session may have been left open somewhere.
        let old = web.session(&team.member).await;
        web.call(&old, &link, Value::Null).await.fails(403, "sign_in_again");
    })
    .await;
}

#[tokio::test]
async fn an_invited_person_joins_with_company_login() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        // With a checked email, the invite is found by itself.
        invite(&web, &team, "new@team.example", "t1").await;
        let browser = Browser::default();
        browser.sign_in(&web, &oidc, &id, person("u1", "new@team.example")).await.signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some("new@team.example"));
        let joined = members::Entity::find()
            .filter(members::Column::RoleId.eq(ROLE_ADMIN))
            .filter(members::Column::TeamId.eq(&team.id))
            .count(db.read())
            .await
            .unwrap();
        assert_eq!(joined, 2);
        // An invite for one project opens only that one.
        let project = json!({ "team_id": team.id, "name": "Shop" });
        let owner = web.session(&team.owner).await;
        let project = web.call(&owner, "POST /projects", project).await.is(200);
        let project = project["id"].as_str().unwrap();
        invite(&web, &team, "guest@team.example", "t0").await;
        let tx = db.begin_write().await.unwrap();
        let row = invites::Entity::find().filter(invites::Column::Email.eq("guest@team.example"));
        let mut row = row.one(&*tx).await.unwrap().unwrap().into_active_model();
        row.project_id = Set(Some(project.to_owned()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let guest = person("u0", "guest@team.example");
        Browser::default().sign_in(&web, &oidc, &id, guest).await.signed_in();
        let limited = members::Entity::find().filter(members::Column::ProjectId.eq(project));
        assert_eq!(limited.count(db.read()).await.unwrap(), 1);

        // Without one, the link from the email proves it.
        invite(&web, &team, "second@team.example", "t2").await;
        let nameless = |subject: &str| Person { subject: subject.into(), ..Default::default() };
        let start = |token: &str| format!("/sso/{id}/start?invite={token}");
        let browser = Browser::default();
        let page = browser.sign_in_from(&web, &oidc, &id, &start("t2"), nameless("u2")).await;
        page.signed_in();
        assert_eq!(browser.me(&web).await.as_deref(), Some("second@team.example"));

        // Once only, not when it is too old, and not for an account that exists already.
        let try_with = async |token: &str| {
            let browser = Browser::default();
            let page = browser.sign_in_from(&web, &oidc, &id, &start(token), nameless("u3")).await;
            page.problem()
        };
        assert_eq!(try_with("t2").await, "invite");
        assert_eq!(try_with("wrong").await, "invite");
        invite(&web, &team, MEMBER, "t3").await;
        assert_eq!(try_with("t3").await, "has_account");
        invite(&web, &team, "third@team.example", "t4").await;
        let other = Team::add(&web.cx, "other").await;
        invite(&web, &other, "fourth@team.example", "t5").await;
        assert_eq!(try_with("t5").await, "invite", "it is for another team");
        team.clock.advance(Duration::from_secs(60));
        assert_eq!(try_with("t4").await, "invite");
        assert_eq!(events(&db, "invites.accept").await.len(), 3);
    })
    .await;
}

#[tokio::test]
async fn new_people_join_with_the_chosen_role_if_the_owner_allows_it() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let new = || person("new", "new@team.example");
        // Off by default.
        let page = Browser::default().sign_in(&web, &oidc, &id, new()).await;
        assert_eq!(page.problem(), "unknown");
        let change = format!("PATCH /sso-connections/{id}");
        let set = |role: &str| json!({ "join_role_id": role });
        web.call(&owner, &change, set(ROLE_MEMBER)).await.is(200);
        let read = format!("GET /sso-connections/{id}");
        // Another change keeps it.
        let edit = json!({ "name": "New", "settings": { "client_id": "podnest" } });
        web.call(&owner, &change, edit).await.is(200);
        let shown = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(shown["join_role_id"], ROLE_MEMBER);
        assert_eq!(shown["settings"].as_object().unwrap().len(), 2);

        // Neither an unchecked email, nor another domain, nor an account that exists.
        let unchecked = Person { verified: Some(false), ..new() };
        let page = Browser::default().sign_in(&web, &oidc, &id, unchecked).await;
        assert_eq!(page.problem(), "unverified");
        let page = Browser::default();
        let page = page.sign_in(&web, &oidc, &id, person("new", "new@else.example")).await;
        assert_eq!(page.problem(), "unknown");
        let tx = db.begin_write().await.unwrap();
        let member = members::Entity::delete_many();
        let member = member.filter(members::Column::UserId.eq(&team.member.id));
        member.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let page = Browser::default().sign_in(&web, &oidc, &id, person("member", MEMBER)).await;
        assert_eq!(page.problem(), "unknown");

        let browser = Browser::default();
        browser.sign_in(&web, &oidc, &id, new()).await.signed_in();
        assert_eq!(browser.me(&web).await.unwrap(), "new@team.example");
        let user = users::Entity::find().filter(users::Column::Email.eq("new@team.example"));
        let user = user.one(db.read()).await.unwrap().unwrap();
        let joined = members::Entity::find().filter(members::Column::UserId.eq(&user.id));
        let joined = joined.all(db.read()).await.unwrap();
        assert_eq!(joined.len(), 1);
        assert_eq!((&joined[0].team_id, &*joined[0].role_id), (&team.id, ROLE_MEMBER));
        assert_eq!(events(&db, "sso.join").await.len(), 1);
        // The second time they are known.
        Browser::default().sign_in(&web, &oidc, &id, new()).await.signed_in();
        assert_eq!(events(&db, "sso.join").await.len(), 1);

        // Whoever was removed does not come back by themselves.
        web.call(&owner, &format!("DELETE /members/{}", joined[0].id), Value::Null).await.is(200);
        let page = Browser::default().sign_in(&web, &oidc, &id, new()).await;
        assert_eq!(page.problem(), "unknown");

        web.call(&owner, &change, set("")).await.is(200);
        let shown = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(shown["join_role_id"], Value::Null);
        let page = Browser::default();
        let page = page.sign_in(&web, &oidc, &id, person("two", "two@team.example")).await;
        assert_eq!(page.problem(), "unknown");
    })
    .await;
}

/// Otherwise somebody could get rid of their account, and join again with the role for new people.
#[tokio::test]
async fn an_email_that_could_join_again_is_not_given_free() {
    both(|db| async move {
        let (web, team, _, id) = with_oidc(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let connection = format!("PATCH /sso-connections/{id}");
        web.call(&owner, &connection, json!({ "join_role_id": ROLE_ADMIN })).await.is(200);
        let member = web.fresh_session(&team.member).await;
        let person = Actor::person(&team.member.id, None);
        let email = || ChangeOwnEmail {
            user_id: team.member.id.clone(),
            old: MEMBER.into(),
            new: "private@else.example".into(),
        };
        let ask = || {
            let new = "private@else.example".to_owned();
            AskForNewEmail::new(team.member.id.clone(), new, String::new())
        };
        for body in [json!({ "enabled": true }), json!({ "enabled": false })] {
            web.call(&owner, &connection, body).await.is(200);
            let why = web.call(&member, "DELETE /me", Value::Null).await.fails(409, "conflict");
            assert!(why.contains("company manages"), "{why}");
            let refused = run(&web.cx, &person, email()).await.unwrap_err();
            assert!(refused.to_string().contains("company manages"), "{refused}");
            assert_eq!(run(&web.cx, &person, ask()).await.unwrap_err().code(), "conflict");
        }
        // Another domain is free, and so is this one when new people need an invite.
        let other = json!({ "domains": ["else.example"] });
        web.call(&owner, &connection, other).await.is(200);
        run(&web.cx, &person, ask()).await.unwrap();
        let none = json!({ "domains": ["team.example"], "join_role_id": "" });
        web.call(&owner, &connection, none).await.is(200);
        run(&web.cx, &person, email()).await.unwrap();
        web.call(&member, "DELETE /me", Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn nobody_joins_as_an_owner_or_from_a_public_mail_service() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let change = format!("PATCH /sso-connections/{id}");
        let role = |team: &Team, name: &str, gives: &[&str]| {
            json!({ "team_id": team.id, "name": name, "permissions": gives })
        };
        let create = |role| web.call(&owner, "POST /roles", role);
        let strong = create(role(&team, "Strong", &["*.*"])).await.is(200)["id"].clone();
        let own = create(role(&team, "Own", &["projects.read"])).await.is(200)["id"].clone();
        let theirs = web.session(&other.owner).await;
        let theirs = web.call(&theirs, "POST /roles", role(&other, "Other", &["projects.read"]));
        let theirs = theirs.await.is(200)["id"].clone();
        for bad in [json!(ROLE_OWNER), strong, theirs, json!("role_gone")] {
            let answer = web.call(&owner, &change, json!({ "join_role_id": bad })).await.is(400);
            assert_eq!(answer["error"]["field"], "join_role_id", "{answer}");
        }
        let public = json!({ "join_role_id": own, "domains": ["team.example", "Gmail.com"] });
        let answer = web.call(&owner, &change, public).await.is(400);
        assert_eq!(answer["error"]["field"], "domains");

        let plan = format!("{change}?plan=true");
        let plan = web.call(&owner, &plan, json!({ "join_role_id": own })).await.is(200);
        assert!(plan["change"]["warnings"][0].as_str().unwrap().contains("joins this team as Own"));
        web.call(&owner, &change, json!({ "join_role_id": own })).await.is(200);
        let admin = web.session(&team.admin).await;
        web.call(&admin, &change, json!({ "join_role_id": ROLE_ADMIN }))
            .await
            .fails(403, "forbidden");

        // The role got every right, or is gone, after it was chosen.
        let path = format!("/roles/{}", own.as_str().unwrap());
        let more = json!({ "permissions": ["*"] });
        web.call(&owner, &format!("PATCH {path}"), more).await.is(200);
        let new = || person("new", "new@team.example");
        let page = Browser::default().sign_in(&web, &oidc, &id, new()).await;
        assert_eq!(page.problem(), "unknown");
        web.call(&owner, &format!("DELETE {path}"), Value::Null).await.is(200);
        let page = Browser::default().sign_in(&web, &oidc, &id, new()).await;
        assert_eq!(page.problem(), "unknown");
        // It can still be switched off.
        web.call(&owner, &change, json!({ "enabled": false })).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_provider_that_refuses_or_is_away_is_explained() {
    both(|db| async move {
        let (web, team, _, id) = with_oidc(db.clone()).await;
        let browser = Browser::default();
        let page = browser.get(&web, &format!("/sso/{id}/start")).await;
        let state = &query(&page.location)["state"];
        let back = format!("/sso/{id}/callback?error=access_denied&state={state}");
        assert_eq!(browser.get(&web, &back).await.problem(), "refused");

        let away = create(&web, &team, new_oidc(&team, "http://127.0.0.1:1")).await;
        let page = browser.get(&web, &format!("/sso/{away}/start")).await;
        assert_eq!(page.problem(), "unavailable");
        assert_eq!(browser.get(&web, "/sso/nothing/start").await.problem(), "off");
        assert_eq!(browser.get(&web, "/sso/nothing/callback").await.problem(), "expired");
    })
    .await;
}

/// The person trusted the company's provider with all their teams. Whoever owns the connected team
/// must not be able to put their own key in its place and sign in as that person.
#[tokio::test]
async fn a_new_certificate_does_not_open_other_teams() {
    both(|db| async move {
        let (web, first) = Web::with_team(db.clone()).await;
        let team = Team::add(&web.cx, "second").await;
        join(&db, &team.id, &first.owner).await;
        saml_helper(web.folder.path());
        let mut new = new_saml(&team);
        new["settings"] = json!({ "metadata": "<good/>" });
        let id = create(&web, &team, new).await;
        let answer = json!({ "name_id": "n1", "email": null, "name": null });
        let connect = async || {
            let session = web.fresh_session(&first.owner).await;
            let browser = Browser::default();
            let (name, value) = session.split_once('=').unwrap();
            browser.cookies.borrow_mut().insert(name.to_owned(), value.to_owned());
            browser.send(&web, &format!("POST /sso/{id}/link"), Some(HERE), None).await;
            browser.post_answer(&web, &id, &answer).await.signed_in();
        };
        let sign_in = async || {
            let browser = Browser::default();
            browser.get(&web, &format!("/sso/{id}/start")).await;
            let page = browser.post_answer(&web, &id, &answer).await;
            (browser.me(&web).await, page)
        };
        connect().await;

        let owner = web.session(&team.owner).await;
        let change = format!("PATCH /sso-connections/{id}");
        web.call(&owner, &change, json!({ "name": "New name" })).await.is(200);
        sign_in().await.1.signed_in();

        // The Owner of the second team now trusts another key, under the same issuer.
        let edit = json!({ "settings": { "idp_certificates": "MAE=" } });
        let done = web.call(&owner, &change, edit).await.is(200);
        let (me, page) = sign_in().await;
        assert_eq!((me, &*page.problem()), (None, "other_teams"));

        // The person trusts the new key too. Undo brings the old one back, which they have to
        // decide about again.
        connect().await;
        sign_in().await.1.signed_in();
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let (me, page) = sign_in().await;
        assert_eq!((me, &*page.problem()), (None, "other_teams"));
    })
    .await;
}

/// Whoever can invite sees the link, so they can make an account with somebody else's email and a
/// password of their own. Company login must not bring that account into the team.
#[tokio::test]
async fn an_account_in_no_team_does_not_join_by_its_email() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let tx = db.begin_write().await.unwrap();
        users::Entity::insert(users::ActiveModel {
            id: Set("usr_early".to_owned()),
            email: Set("boss@team.example".to_owned()),
            name: Set("Boss".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        invite(&web, &team, "boss@team.example", "token").await;
        let boss = person("u1", "boss@team.example");
        let page = Browser::default().sign_in(&web, &oidc, &id, boss).await;
        assert_eq!(page.problem(), "has_account");
        let joined = members::Entity::find().filter(members::Column::UserId.eq("usr_early"));
        assert_eq!(joined.count(db.read()).await.unwrap(), 0);
    })
    .await;
}

/// SCIM keeps a row for people whom the company switched off, without a place in the team.
#[tokio::test]
async fn whom_the_company_switched_off_stays_out() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let tx = db.begin_write().await.unwrap();
        scim_users::Entity::insert(scim_users::ActiveModel {
            id: Set(new_id("scu")),
            team_id: Set(team.id.clone()),
            user_id: Set(team.member.id.clone()),
            user_name: Set(MEMBER.to_owned()),
            email: Set(MEMBER.to_owned()),
            created_account: Set(true),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        // Still in the team, so SCIM has not switched them off.
        Browser::default().sign_in(&web, &oidc, &id, person("u1", MEMBER)).await.signed_in();

        let tx = db.begin_write().await.unwrap();
        let gone = members::Entity::delete_many();
        gone.filter(members::Column::UserId.eq(&team.member.id)).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        invite(&web, &team, MEMBER, "token").await;
        for start in [format!("/sso/{id}/start"), format!("/sso/{id}/start?invite=token")] {
            let browser = Browser::default();
            let page = browser.sign_in_from(&web, &oidc, &id, &start, person("u1", MEMBER)).await;
            assert_eq!(page.problem(), "unknown");
        }
        let left = members::Entity::find().filter(members::Column::UserId.eq(&team.member.id));
        assert_eq!(left.count(db.read()).await.unwrap(), 0);
    })
    .await;
}

/// A strict team trusts its own company, not the one that another team chose.
#[tokio::test]
async fn another_teams_provider_does_not_open_a_team_with_forced_company_login() {
    both(|db| async move {
        let (web, team, oidc, id) = with_oidc(db.clone()).await;
        let sign_in = async || {
            let browser = Browser::default();
            let page = browser.sign_in(&web, &oidc, &id, person("u1", MEMBER)).await;
            (browser.me(&web).await, page)
        };
        sign_in().await.1.signed_in();

        web.join_strict_team(&team.member.id, ROLE_MEMBER).await;
        let (nobody, page) = sign_in().await;
        assert_eq!(page.problem(), "company_login_needed");
        assert_eq!(nobody, None);
        assert_eq!(events(&db, "sign_in").await.len(), 1);
        assert_eq!(events(&db, "sign_in.refused").await.len(), 1);

        // The provider of a strict team does open it.
        let tx = db.begin_write().await.unwrap();
        let row = teams::Entity::find_by_id(&team.id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.require_sso = Set(true);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        sign_in().await.1.signed_in();
    })
    .await;
}
