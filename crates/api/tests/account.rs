//! Your own account: password, sessions and two-factor codes.

mod common;

use std::{sync::Arc, time::Duration};

use common::{Reply, Web};
use podnest_actions::{Actor, ROLE_ADMIN, ROLE_OWNER, areas::password::ChangePassword, run};
use podnest_api::guard;
use podnest_core::{Clock, SystemClock, TestClock};
use podnest_db::{
    Db,
    entities::{audit_events, undo_steps, users},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
};
use serde_json::{Value, json};

const EMAIL: &str = "ada@example.com";
const PASSWORD: &str = "correct horse battery";
const MINUTE: Duration = Duration::from_secs(60);

struct Ada {
    web: Web,
    clock: Arc<TestClock>,
}

fn kept(reply: &Reply) -> String {
    reply.cookie.as_ref().expect("a cookie").split(';').next().unwrap().to_owned()
}

fn code(secret: &str, now_ms: i64) -> String {
    let secret = totp_rs::Secret::try_from_base32(secret).unwrap();
    let totp = totp_rs::Builder::new().with_secret(secret).build_noncompliant();
    totp.generate(now_ms as u64 / 1000).to_string()
}

impl Ada {
    /// An install with one account and a clock that only moves when told to.
    async fn new(db: Db) -> Self {
        let (web, token) = Web::fresh(db).await;
        let new = json!({ "token": token, "email": EMAIL, "name": "Ada", "password": PASSWORD });
        web.call("", "POST /setup", new).await.is(201);
        let clock = Arc::new(TestClock::new(SystemClock.now_ms()));
        let mut cx = web.cx.clone();
        cx.clock = clock.clone();
        Self { web: Web::new(&cx), clock }
    }

    async fn post(&self, cookie: &str, path: &str, body: Value) -> Reply {
        self.web.call(cookie, &format!("POST {path}"), body).await
    }

    async fn try_password(&self, password: &str) -> Reply {
        self.post("", "/sign-in", json!({ "email": EMAIL, "password": password })).await
    }

    async fn sign_in(&self) -> String {
        let done = self.try_password(PASSWORD).await;
        assert_eq!(done.status, 200, "{}", done.text);
        kept(&done)
    }

    fn code(&self, secret: &str) -> String {
        code(secret, self.clock.now_ms())
    }

    /// Switches two-factor codes on. Returns the secret and the recovery codes.
    async fn two_factor(&self, cookie: &str) -> (String, Vec<String>) {
        let new = self.post(cookie, "/me/two-factor", Value::Null).await.is(200);
        let secret = new["secret"].as_str().unwrap().to_owned();
        let confirm = json!({ "id": new["id"], "code": self.code(&secret) });
        let done = self.post(cookie, "/me/two-factor/confirm", confirm).await.is(200);
        let codes = serde_json::from_value(done["recovery_codes"].clone()).unwrap();
        self.clock.advance(MINUTE); // The next code is a new one.
        (secret, codes)
    }

    /// The first step of signing in, when a code is needed after it.
    async fn ticket(&self) -> Value {
        let first = self.try_password(PASSWORD).await;
        assert!(first.cookie.is_none());
        first.is(202)["ticket"].clone()
    }

    async fn try_code(&self, code: &str) -> Reply {
        let ticket = self.ticket().await;
        self.post("", "/sign-in/two-factor", json!({ "ticket": ticket, "code": code })).await
    }
}

#[tokio::test]
async fn changing_the_password_ends_the_other_sessions() {
    both(|db| async move {
        let ada = Ada::new(db.clone()).await;
        let (here, elsewhere) = (ada.sign_in().await, ada.sign_in().await);
        let change = |current: &str, new: &str| json!({ "current": current, "new": new });

        let wrong = change("not it at all", "a new long password");
        let wrong = ada.post(&here, "/me/password", wrong).await.is(400);
        assert_eq!(wrong["error"]["field"], "current");
        let short = ada.post(&here, "/me/password", change(PASSWORD, "short")).await.is(400);
        assert_eq!(short["error"]["field"], "new");

        let new = change(PASSWORD, "a new long password");
        let plan = ada.post(&here, "/me/password?plan=true", new.clone()).await.is(200);
        assert_eq!(plan["change"]["warnings"], json!(["You are signed out everywhere else."]));
        ada.try_password(PASSWORD).await.is(200);
        let done = ada.post(&here, "/me/password", new).await.is(200);

        ada.web.call(&here, "GET /me", Value::Null).await.is(200);
        ada.web.call(&elsewhere, "GET /me", Value::Null).await.fails(401, "signed_out");
        ada.try_password(PASSWORD).await.fails(401, "signed_out");
        ada.try_password("a new long password").await.is(200);

        let undo = format!("/audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        ada.post(&here, &undo, Value::Null).await.fails(409, "conflict");
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let steps = undo_steps::Entity::find().all(db.read()).await.unwrap();
        let text = format!("{events:?}{steps:?}");
        assert!(events.iter().any(|event| event.action == "me.change_password"));
        assert!(!text.contains("a new long password") && !text.contains("$argon2"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn the_current_password_cannot_be_guessed_from_an_open_session() {
    both(|db| async move {
        let ada = Ada::new(db).await;
        let here = ada.sign_in().await;
        let guess = |current: &str| json!({ "current": current, "new": "a new long password" });
        for _ in 0..10 {
            ada.post(&here, "/me/password", guess("wrong")).await.fails(400, "invalid");
        }
        ada.post(&here, "/me/password", guess(PASSWORD)).await.fails(429, "too_many");
    })
    .await;
}

#[tokio::test]
async fn sessions_are_listed_and_ended() {
    both(|db| async move {
        let ada = Ada::new(db).await;
        let (here, elsewhere) = (ada.sign_in().await, ada.sign_in().await);
        ada.clock.advance(10 * MINUTE);
        ada.web.call(&here, "GET /me", Value::Null).await.is(200);
        let list = ada.web.call(&here, "GET /me/sessions", Value::Null).await.is(200);
        let items = list["items"].as_array().unwrap();
        // The first one is from the setup.
        assert_eq!(items.len(), 3);
        let current: Vec<_> = items.iter().filter(|item| item["current"] == true).collect();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0]["last_seen_at"], ada.clock.now_ms());

        for item in items.iter().filter(|item| item["current"] == false) {
            let line = format!("DELETE /me/sessions/{}", item["id"].as_str().unwrap());
            ada.web.call(&here, &line, Value::Null).await.is(200);
        }
        ada.web.call(&elsewhere, "GET /me", Value::Null).await.fails(401, "signed_out");
        ada.web.call(&here, "GET /me", Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn nobody_ends_the_session_of_someone_else() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let list = web.call(&member, "GET /me/sessions", Value::Null).await.is(200);
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        let line = format!("DELETE /me/sessions/{}", list["items"][0]["id"].as_str().unwrap());
        web.call(&owner, &line, Value::Null).await.fails(404, "not_found");
        web.call(&member, "GET /me", Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn signing_in_again_replaces_the_session_of_this_browser() {
    both(|db| async move {
        let ada = Ada::new(db).await;
        let old = ada.sign_in().await;
        let body = json!({ "email": EMAIL, "password": PASSWORD });
        let new = kept(&ada.post(&old, "/sign-in", body).await);
        ada.web.call(&old, "GET /me", Value::Null).await.fails(401, "signed_out");
        ada.web.call(&new, "GET /me", Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn two_factor_codes_are_asked_for_after_the_password() {
    both(|db| async move {
        let ada = Ada::new(db.clone()).await;
        let here = ada.sign_in().await;
        let new = ada.post(&here, "/me/two-factor", Value::Null).await.is(200);
        let secret = new["secret"].as_str().unwrap();
        let url = new["url"].as_str().unwrap();
        assert!(url.contains(secret), "{url}");
        // The app shows which Podnest it is for.
        let label = "otpauth://totp/Podnest%20%28deploy.example.com%29:ada%40example.com?";
        assert!(url.starts_with(label), "{url}");
        // Nothing is asked for until a first code was right.
        ada.sign_in().await;
        let wrong = json!({ "id": new["id"], "code": "000000" });
        ada.post(&here, "/me/two-factor/confirm", wrong).await.fails(400, "invalid");
        let right = json!({ "id": new["id"], "code": ada.code(secret) });
        let done = ada.post(&here, "/me/two-factor/confirm", right.clone()).await.is(200);
        assert_eq!(done["recovery_codes"].as_array().unwrap().len(), 10);
        ada.post(&here, "/me/two-factor/confirm", right).await.fails(409, "conflict");
        ada.post(&here, "/me/two-factor", Value::Null).await.fails(409, "conflict");
        assert_eq!(ada.web.call(&here, "GET /me", Value::Null).await.is(200)["two_factor"], true);

        // The code that switched it on is used up, and so is every other one after its sign-in.
        ada.try_code(&ada.code(secret)).await.fails(401, "signed_out");
        ada.clock.advance(MINUTE);
        let done = ada.try_code(&ada.code(secret)).await;
        let there = kept(&done);
        done.is(200);
        ada.web.call(&there, "GET /me", Value::Null).await.is(200);
        ada.try_code(&ada.code(secret)).await.fails(401, "signed_out");
        ada.try_password("wrong").await.fails(401, "signed_out");

        let user = users::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert!(!user.totp_sealed.unwrap().as_str().contains(secret));
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let steps = undo_steps::Entity::find().all(db.read()).await.unwrap();
        assert!(events.iter().any(|event| event.action == "sign_in.wrong_code"));
        assert!(!format!("{events:?}{steps:?}").contains(secret));
    })
    .await;
}

#[tokio::test]
async fn two_sign_ins_at_once_cannot_share_a_code() {
    both(|db| async move {
        let ada = Ada::new(db).await;
        let here = ada.sign_in().await;
        let (secret, _) = ada.two_factor(&here).await;
        let code = ada.code(&secret);
        let (a, b) = tokio::join!(ada.try_code(&code), ada.try_code(&code));
        let mut answers = [a.status, b.status];
        answers.sort();
        assert_eq!(answers, [200, 401]);
    })
    .await;
}

#[tokio::test]
async fn a_recovery_code_works_once() {
    both(|db| async move {
        let ada = Ada::new(db.clone()).await;
        let here = ada.sign_in().await;
        let (_, codes) = ada.two_factor(&here).await;
        // As people type it.
        let typed = codes[3].to_uppercase().replace('-', " ");
        ada.try_code(&typed).await.is(200);
        ada.try_code(&codes[3]).await.fails(401, "signed_out");
        ada.try_code(&codes[4]).await.is(200);

        let new = ada.post(&here, "/me/two-factor/recovery-codes", Value::Null).await.is(200);
        ada.try_code(&codes[5]).await.fails(401, "signed_out");
        ada.try_code(new["recovery_codes"][0].as_str().unwrap()).await.is(200);
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(!format!("{events:?}").contains(&codes[5]));
    })
    .await;
}

#[tokio::test]
async fn wrong_codes_are_limited_also_with_new_tickets() {
    both(|db| async move {
        let ada = Ada::new(db).await;
        let here = ada.sign_in().await;
        let (secret, _) = ada.two_factor(&here).await;
        for _ in 0..10 {
            ada.try_code("12345").await.fails(401, "signed_out");
        }
        ada.try_code(&ada.code(&secret)).await.fails(429, "too_many");
        ada.clock.advance(16 * MINUTE);
        ada.try_code(&ada.code(&secret)).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_ticket_ends_after_five_minutes_and_with_the_password() {
    both(|db| async move {
        let ada = Ada::new(db).await;
        let here = ada.sign_in().await;
        let (secret, _) = ada.two_factor(&here).await;
        let send = async |ticket: Value| {
            let body = json!({ "ticket": ticket, "code": ada.code(&secret) });
            ada.post("", "/sign-in/two-factor", body).await
        };
        send(json!("v1:made-up")).await.fails(401, "signed_out");
        let ticket = ada.ticket().await;
        ada.clock.advance(5 * MINUTE);
        send(ticket).await.fails(401, "signed_out");

        let ticket = ada.ticket().await;
        let new = json!({ "current": PASSWORD, "new": "a new long password" });
        ada.post(&here, "/me/password", new).await.is(200);
        send(ticket).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn the_owner_chooses_how_long_a_sign_in_lasts() {
    both(|db| async move {
        const HOUR: Duration = Duration::from_secs(60 * 60);
        let ada = Ada::new(db).await;
        let here = ada.sign_in().await;
        let days = async || ada.web.call(&here, "GET /sign-in-days", Value::Null).await.is(200);
        assert_eq!(days().await, json!({ "days": 30 }));
        let set = async |days: i64| {
            ada.web.call(&here, "PUT /sign-in-days", json!({ "days": days })).await
        };
        assert_eq!(set(2).await.is(400)["error"]["field"], "days");

        // A longer one counts from the next sign-in on, and does not make it look new for longer.
        set(90).await.is(200);
        let long = ada.try_password(PASSWORD).await;
        assert!(long.cookie.as_ref().unwrap().contains("Max-Age=7776000"), "{:?}", long.cookie);
        let long = kept(&long);
        ada.clock.advance(HOUR);
        let codes = ada.web.call(&long, "POST /me/two-factor", Value::Null).await;
        codes.fails(403, "sign_in_again");
        let done = set(1).await.is(200);
        ada.clock.advance(22 * HOUR);
        for cookie in [&here, &long] {
            ada.web.call(cookie, "GET /me", Value::Null).await.is(200);
        }
        ada.clock.advance(2 * HOUR);
        for cookie in [&here, &long] {
            ada.web.call(cookie, "GET /me", Value::Null).await.fails(401, "signed_out");
        }

        // Taking it back does not bring them back.
        let again = ada.sign_in().await;
        let undo = format!("/audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        ada.post(&again, &undo, Value::Null).await.is(200);
        ada.web.call(&long, "GET /me", Value::Null).await.fails(401, "signed_out");
        let now = ada.web.call(&again, "GET /sign-in-days", Value::Null).await.is(200);
        assert_eq!(now["days"], 90);
    })
    .await;
}

#[tokio::test]
async fn only_the_first_teams_owner_chooses_how_long_a_sign_in_lasts() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = podnest_actions::testing::Team::add(&web.cx, "other").await;
        // Another team does not see the setting at all.
        let refused = [
            (&team.admin, 403, "forbidden"),
            (&team.member, 403, "forbidden"),
            (&other.owner, 404, "not_found"),
        ];
        for (person, status, code) in refused {
            let session = web.fresh_session(person).await;
            let refused = web.call(&session, "PUT /sign-in-days", json!({ "days": 90 })).await;
            refused.fails(status, code);
        }
    })
    .await;
}

#[tokio::test]
async fn changing_how_you_sign_in_needs_a_fresh_sign_in() {
    both(|db| async move {
        let ada = Ada::new(db).await;
        let here = ada.sign_in().await;
        ada.two_factor(&here).await;
        ada.clock.advance(10 * MINUTE);
        for line in [
            "DELETE /me/two-factor",
            "POST /me/two-factor",
            "POST /me/two-factor/recovery-codes",
            "POST /me/passkeys/start",
        ] {
            ada.web.call(&here, line, Value::Null).await.fails(403, "sign_in_again");
        }
        ada.web.call("", "DELETE /me/two-factor", Value::Null).await.fails(401, "signed_out");
        ada.web.call(&here, "GET /me", Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn two_factor_codes_can_be_switched_off() {
    both(|db| async move {
        let ada = Ada::new(db).await;
        let here = ada.sign_in().await;
        ada.two_factor(&here).await;
        ada.web.call(&here, "DELETE /me/two-factor", Value::Null).await.is(200);
        ada.sign_in().await;
        ada.web.call(&here, "DELETE /me/two-factor", Value::Null).await.fails(409, "conflict");
    })
    .await;
}

/// A new phone needs new codes. In between, the last Owner of a team that requires them is not
/// locked out: they still sign in, and set them up again.
#[tokio::test]
async fn the_last_owner_of_a_team_that_requires_codes_can_set_them_up_again() {
    both(|db| async move {
        let ada = Ada::new(db.clone()).await;
        let here = ada.sign_in().await;
        let me = ada.web.call(&here, "GET /me", Value::Null).await.is(200);
        let team = me["teams"][0]["id"].as_str().unwrap().to_owned();
        let rule = format!("PUT /teams/{team}/two-factor");
        let on = json!({ "required": true });
        ada.web.call(&here, &rule, on.clone()).await.fails(409, "conflict");
        let (secret, _) = ada.two_factor(&here).await;
        ada.web.call(&here, &rule, on).await.is(200);
        let here = kept(&ada.try_code(&ada.code(&secret)).await);
        let read = format!("GET /teams/{team}");
        ada.web.call(&here, &read, Value::Null).await.is(200);

        let plan = ada.web.call(&here, "DELETE /me/two-factor?plan=true", Value::Null).await;
        let plan = plan.is(200)["change"]["warnings"].to_string();
        assert!(plan.contains("Ada"), "it names the team: {plan}");
        ada.web.call(&here, "DELETE /me/two-factor", Value::Null).await.is(200);
        ada.web.call(&here, &read, Value::Null).await.fails(404, "not_found");
        let off = json!({ "required": false });
        ada.web.call(&here, &rule, off).await.fails(404, "not_found");

        let again = ada.sign_in().await;
        ada.web.call(&again, &read, Value::Null).await.fails(404, "not_found");
        let (secret, _) = ada.two_factor(&again).await;
        ada.web.call(&again, &read, Value::Null).await.is(200);
        ada.try_code(&ada.code(&secret)).await.is(200);
    })
    .await;
}

#[test]
fn the_cookie_is_only_for_this_address() {
    assert!(guard::SESSION_COOKIE.starts_with("__Host-"));
}

async fn ada_id(db: &Db) -> String {
    users::Entity::find().one(db.read()).await.unwrap().unwrap().id
}

/// Ada owns her own team, but that says nothing about the strict one.
#[tokio::test]
async fn a_team_with_only_company_login_refuses_the_password() {
    both(|db| async move {
        let ada = Ada::new(db.clone()).await;
        let id = ada_id(&db).await;
        ada.web.join_strict_team(&id, ROLE_ADMIN).await;
        let refused = ada.try_password(PASSWORD).await;
        assert!(refused.cookie.is_none());
        refused.fails(403, "company_login_needed");
        // Whoever does not know the password learns nothing about it.
        ada.try_password("not it at all").await.fails(401, "signed_out");

        // A new password does not get around it.
        let hash = podnest_api::routes::auth::password::hash_password("a new long password".into())
            .await
            .unwrap();
        run(&ada.web.cx, &Actor::system("reset"), ChangePassword::reset(&id, hash)).await.unwrap();
        ada.try_password("a new long password").await.fails(403, "company_login_needed");

        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let refused = events.iter().filter(|event| event.action == "sign_in.refused");
        assert_eq!(refused.count(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_two_factor_code_does_not_replace_the_company_login() {
    both(|db| async move {
        let ada = Ada::new(db.clone()).await;
        let (secret, _) = ada.two_factor(&ada.sign_in().await).await;
        // It is also asked in the second step, because the team may have become strict since.
        let ticket = ada.ticket().await;
        ada.web.join_strict_team(&ada_id(&db).await, ROLE_ADMIN).await;
        let body = json!({ "ticket": ticket, "code": ada.code(&secret) });
        let refused = ada.post("", "/sign-in/two-factor", body).await;
        assert!(refused.cookie.is_none());
        refused.fails(403, "company_login_needed");
    })
    .await;
}

/// Otherwise nobody could repair a company login that is broken.
#[tokio::test]
async fn the_owner_of_a_team_with_only_company_login_still_gets_in() {
    both(|db| async move {
        let ada = Ada::new(db.clone()).await;
        ada.web.join_strict_team(&ada_id(&db).await, ROLE_OWNER).await;
        ada.sign_in().await;
    })
    .await;
}

/// Checking a password takes a moment. Whatever changes in that moment counts.
#[tokio::test]
async fn what_changes_while_the_password_is_checked_counts() {
    both(|db| async move {
        let ada = Ada::new(db.clone()).await;
        let id = ada_id(&db).await;
        let changes: [fn(&mut users::ActiveModel); 2] = [
            |user| user.password_hash = Set(Some("a new one".to_owned().into())),
            |user| user.disabled_at = Set(Some(1)),
        ];
        for change in changes {
            // The sign-in reads the old state, and then has to wait for this change.
            let tx = db.begin_write().await.unwrap();
            let user = users::Entity::find_by_id(&id).one(&*tx).await.unwrap().unwrap();
            let old = user.clone().into_active_model().reset_all();
            let mut user = user.into_active_model();
            change(&mut user);
            user.update(&*tx).await.unwrap();
            let commit = async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                tx.commit().await.unwrap();
            };
            let (tried, ()) = tokio::join!(ada.try_password(PASSWORD), commit);
            assert!(tried.cookie.is_none());
            tried.fails(401, "signed_out");

            let tx = db.begin_write().await.unwrap();
            old.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            ada.sign_in().await;
        }
    })
    .await;
}
