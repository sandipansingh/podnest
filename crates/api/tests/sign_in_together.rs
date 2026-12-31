//! One person through every kind of sign-in: made by the company with SCIM, let in by the company
//! login, a password and an account at GitLab, and switched off by the company again.

mod common;
#[path = "sso/stand_in.rs"]
#[allow(dead_code)]
mod stand_in;

use std::time::Duration;

use argon2::{Argon2, PasswordHasher};
use axum::{body::Body, http::Request};
use common::{Reply, Web};
use podnest_actions::{areas::two_factor::team::RequireTwoFactor, run};
use podnest_api::guard;
use podnest_core::Clock;
use podnest_db::{
    Db,
    entities::{teams, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
};
use serde_json::{Value, json};
use stand_in::{Oidc, Person};

const EMAIL: &str = "bob@corp.example";
const PASSWORD: &str = "a long enough password";

fn cookies(reply: &Reply) -> String {
    reply.cookies.iter().map(|c| c.split(';').next().unwrap()).collect::<Vec<_>>().join("; ")
}

/// Goes to the provider and back as Bob.
async fn through(web: &Web, provider: &Oidc, session: &str, start: Reply, path: &str) -> Reply {
    let url = match start.status {
        303 => start.location.clone(),
        _ => serde_json::from_str::<Value>(&start.text).unwrap()["url"].as_str().unwrap().into(),
    };
    let person = Person { subject: "bob".into(), email: Some(EMAIL.into()), verified: Some(true) };
    let line = format!("GET {path}/callback?{}", provider.sign_in(&url, person));
    let cookies = format!("{session}; {}", cookies(&start));
    web.call(cookies.trim_start_matches("; "), &line, Value::Null).await
}

async fn sign_in(web: &Web, provider: &Oidc, path: &str) -> Reply {
    let start = web.call("", &format!("GET {path}/start"), Value::Null).await;
    through(web, provider, "", start, path).await
}

async fn scim(web: &Web, token: &str, line: &str, body: Value) -> Value {
    let (method, path) = line.split_once(' ').unwrap();
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/scim/v2{path}"))
        .header("host", "deploy.example.com")
        .header("content-type", "application/scim+json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()));
    let answer = web.send(request.unwrap()).await;
    assert!(answer.status < 300, "{}", answer.text);
    serde_json::from_str(&answer.text).unwrap()
}

fn code_of(secret: &str, now_ms: i64) -> String {
    let secret = totp_rs::Secret::try_from_base32(secret).unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build_noncompliant();
    totp.generate(now_ms as u64 / 1000).to_string()
}

/// Sets two-factor codes up, and gives their secret.
async fn codes(web: &Web, session: &str) -> String {
    let new = web.call(session, "POST /me/two-factor", Value::Null).await.is(200);
    let secret = new["secret"].as_str().unwrap().to_owned();
    let code = code_of(&secret, web.cx.clock.now_ms());
    let confirm = json!({ "id": new["id"], "code": code });
    web.call(session, "POST /me/two-factor/confirm", confirm).await.is(200);
    secret
}

async fn only_company_login(db: &Db, team: &str, on: bool) {
    let tx = db.begin_write().await.unwrap();
    let row = teams::Entity::find_by_id(team).one(&*tx).await.unwrap().unwrap();
    let mut row = row.into_active_model();
    row.require_sso = Set(on);
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn every_sign_in_keeps_to_what_the_company_says() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.fresh_session(&team.owner).await;
        let (company, gitlab) = (Oidc::start().await, Oidc::start().await);
        let secret = |url: &str, name: &str| {
            json!({ name: url, "client_id": "podnest", "client_secret": "hunter2" })
        };
        let new = json!({
            "team_id": team.id, "kind": "oidc", "name": "Corp", "domains": ["corp.example"],
            "settings": secret(&company.issuer, "issuer"),
        });
        let id = web.call(&owner, "POST /sso-connections", new).await.is(200);
        let company_path = format!("/sso/{}", id["id"].as_str().unwrap());
        let gitlab_path = "/sign-in/with/gitlab";
        let new = json!({ "settings": secret(&gitlab.issuer, "url") });
        web.call(&owner, "PUT /sign-in-providers/gitlab", new).await.is(200);
        let made = web.call(&owner, "POST /scim-tokens", json!({ "team_id": team.id })).await;
        let token = made.is(200)["token"].as_str().unwrap().to_owned();

        // Made by the company, without a password, and let in by its login page.
        let bob = json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"], "userName": EMAIL,
            "emails": [{ "value": EMAIL, "type": "work", "primary": true }], "active": true,
        });
        let bob = scim(&web, &token, "POST /Users", bob).await;
        let bob = format!("/Users/{}", bob["id"].as_str().unwrap());
        assert_eq!(sign_in(&web, &gitlab, gitlab_path).await.location, "/sign-in?problem=unknown");
        let done = sign_in(&web, &company, &company_path).await;
        assert_eq!(done.location, "/", "{}", done.text);
        let session = cookies(&done);
        let me = web.call(&session, "GET /me", Value::Null).await.is(200);
        assert_eq!(me["email"], EMAIL);

        // That counts as a fresh sign-in, so they can connect another account.
        let body = json!({ "provider": "gitlab" });
        let start = web.call(&session, "POST /me/linked-accounts", body).await;
        assert_eq!(through(&web, &gitlab, &session, start, gitlab_path).await.location, "/");
        let done = sign_in(&web, &gitlab, gitlab_path).await;
        assert_eq!(done.location, "/", "{}", done.text);
        let tx = db.begin_write().await.unwrap();
        let row = users::Entity::find().filter(users::Column::Email.eq(EMAIL)).one(&*tx).await;
        let mut row = row.unwrap().unwrap().into_active_model();
        let hash = Argon2::default().hash_password(PASSWORD.as_bytes()).unwrap().to_string();
        row.password_hash = Set(Some(hash.into()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let password = json!({ "email": EMAIL, "password": PASSWORD });
        web.call("", "POST /sign-in", password.clone()).await.is(200);

        // Now only the company login is allowed.
        only_company_login(&db, &team.id, true).await;
        let refused = web.call("", "POST /sign-in", password.clone()).await;
        refused.fails(403, "company_login_needed");
        let refused = sign_in(&web, &gitlab, gitlab_path).await;
        assert_eq!(refused.location, "/sign-in?problem=company_login_needed");
        assert_eq!(sign_in(&web, &company, &company_path).await.location, "/");

        // The team requires two-factor codes. Without them, the company login leads only to setting
        // them up. With them, it asks for one.
        let on = RequireTwoFactor { team_id: team.id.clone(), required: true };
        codes(&web, &owner).await;
        run(&web.cx, &team.owner, on.clone()).await.unwrap();
        let owner = web.fresh_session(&team.owner).await;
        let session = cookies(&sign_in(&web, &company, &company_path).await);
        let read = format!("GET /teams/{}", team.id);
        web.call(&session, &read, Value::Null).await.fails(404, "not_found");
        let secret = codes(&web, &session).await;
        web.call(&session, &read, Value::Null).await.is(200);
        let done = sign_in(&web, &company, &company_path).await;
        let ticket = done.location.strip_prefix("/sign-in#ticket=").expect(&done.location);
        assert!(!done.cookies.iter().any(|cookie| cookie.contains(guard::SESSION_COOKIE)));
        let code = |ticket: &str, code: &str| json!({ "ticket": ticket, "code": code });
        let wrong = web.call("", "POST /sign-in/two-factor", code(ticket, "000000")).await;
        wrong.fails(401, "signed_out");
        team.clock.advance(Duration::from_secs(60));
        let right = code(ticket, &code_of(&secret, team.clock.now_ms()));
        let done = web.call("", "POST /sign-in/two-factor", right).await;
        assert_eq!(done.status, 200, "{}", done.text);
        web.call(&cookies(&done), &read, Value::Null).await.is(200);
        // The other ways are still refused, also with a right code.
        team.clock.advance(Duration::from_secs(60));
        let first = web.call("", "POST /sign-in", password.clone()).await.is(202);
        let right = code(first["ticket"].as_str().unwrap(), &code_of(&secret, team.clock.now_ms()));
        let refused = web.call("", "POST /sign-in/two-factor", right).await;
        refused.fails(403, "company_login_needed");
        // Without the rule, the company login decides alone, as before.
        run(&web.cx, &team.owner, RequireTwoFactor { required: false, ..on }).await.unwrap();
        let done = sign_in(&web, &company, &company_path).await;
        assert_eq!(done.location, "/", "{}", done.text);
        let session = cookies(&done);
        web.call(&session, "DELETE /me/two-factor", Value::Null).await.is(200);
        only_company_login(&db, &team.id, false).await;

        let from_gitlab = cookies(&sign_in(&web, &gitlab, gitlab_path).await);

        // The company switches them off. No way in leads to the team any more.
        let list = format!("GET /projects?team_id={}", team.id);
        web.call(&owner, "POST /projects", json!({ "team_id": team.id, "name": "Shop" }))
            .await
            .is(200);
        let seen = web.call(&from_gitlab, &list, Value::Null).await.is(200);
        assert_eq!(seen["items"].as_array().unwrap().len(), 1);
        let off = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{ "op": "replace", "value": { "active": false } }],
        });
        scim(&web, &token, &format!("PATCH {bob}"), off).await;
        let company_answer = sign_in(&web, &company, &company_path).await;
        assert!(company_answer.location.starts_with("/sign-in?problem="), "{}", company_answer.text);
        let again = cookies(&sign_in(&web, &gitlab, gitlab_path).await);
        for session in [&session, &from_gitlab, &again] {
            let seen = web.call(session, &list, Value::Null).await;
            assert!(!seen.text.contains("Shop"), "{}", seen.text);
        }
    })
    .await;
}
