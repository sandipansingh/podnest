mod common;

use common::Web;
use podnest_db::{
    entities::{audit_events, sessions, users},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, PaginatorTrait},
    testing::both,
};
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery";

fn setup(token: &str) -> Value {
    json!({ "token": token, "email": "Ada@Example.com ", "name": "Ada", "password": PASSWORD })
}

fn sign_in(email: &str, password: &str) -> Value {
    json!({ "email": email, "password": password })
}

/// The part of `Set-Cookie` that a browser sends back.
fn kept(cookie: Option<String>) -> String {
    cookie.unwrap().split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn setup_works_once() {
    both(|db| async move {
        let (web, token) = Web::fresh(db.clone()).await;
        web.call("", "POST /setup", setup("wrong")).await.fails(403, "forbidden");
        web.call("", "POST /setup", setup("")).await.fails(403, "forbidden");
        let short = json!({ "token": token, "email": "a@b.c", "name": "A", "password": "short" });
        web.call("", "POST /setup", short).await.fails(400, "invalid");

        let done = web.call("", "POST /setup", setup(token)).await;
        assert_eq!(done.status, 201, "{}", done.text);
        let cookie = done.cookie.clone().unwrap();
        for part in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/"] {
            assert!(cookie.contains(part), "{cookie}");
        }
        let me = web.call(&kept(done.cookie), "GET /me", Value::Null).await.is(200);
        assert_eq!(me["email"], "ada@example.com");
        assert_eq!(me["teams"][0]["permissions"], json!(["*"]));
        assert!(!web.folder.path().join("setup-token").exists());

        web.call("", "POST /setup", setup(token)).await.fails(409, "conflict");
        assert_eq!(users::Entity::find().count(db.read()).await.unwrap(), 1);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_setups_at_once_make_one_account() {
    both(|db| async move {
        let (web, token) = Web::fresh(db.clone()).await;
        let (a, b) = tokio::join!(
            web.call("", "POST /setup", setup(token)),
            web.call("", "POST /setup", setup(token)),
        );
        let mut answers = [a.status, b.status];
        answers.sort();
        assert_eq!(answers[0], 201);
        assert!([403, 409].contains(&answers[1]), "{answers:?}");
        assert_eq!(users::Entity::find().count(db.read()).await.unwrap(), 1);
    })
    .await;
}

#[tokio::test]
async fn signing_in_and_out() {
    both(|db| async move {
        let (web, token) = Web::fresh(db.clone()).await;
        web.call("", "POST /setup", setup(token)).await.is(201);
        let done = web.call("", "POST /sign-in", sign_in(" ADA@example.com", PASSWORD)).await;
        assert_eq!(done.status, 200, "{}", done.text);
        let cookie = kept(done.cookie);
        // The database holds only a hash of it.
        let secret = cookie.split_once('=').unwrap().1.to_owned();
        let saved = sessions::Entity::find().all(db.read()).await.unwrap();
        assert!(saved.iter().all(|session| !session.token_hash.contains(&secret)));

        web.call(&cookie, "GET /me", Value::Null).await.is(200);
        web.call(&cookie, "POST /sign-out", Value::Null).await.is(204);
        web.call(&cookie, "GET /me", Value::Null).await.fails(401, "signed_out");

        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let mut names: Vec<_> = events.iter().map(|event| &*event.action).collect();
        names.sort();
        assert_eq!(names, ["setup", "sign_in", "sign_out"]);
        assert!(!format!("{events:?}").contains(PASSWORD));
    })
    .await;
}

#[tokio::test]
async fn wrong_passwords_are_limited() {
    both(|db| async move {
        let (web, token) = Web::fresh(db).await;
        web.call("", "POST /setup", setup(token)).await.is(201);
        for _ in 0..10 {
            let answer = web.call("", "POST /sign-in", sign_in("ada@example.com", "wrong")).await;
            answer.fails(401, "signed_out");
        }
        let right = sign_in("ada@example.com", PASSWORD);
        web.call("", "POST /sign-in", right).await.fails(429, "too_many");
    })
    .await;
}

#[tokio::test]
async fn one_address_cannot_try_many_accounts() {
    both(|db| async move {
        let (web, token) = Web::fresh(db).await;
        web.call("", "POST /setup", setup(token)).await.is(201);
        let from = |ip: &str, body: Value| {
            let mut request = common::request("", "POST /sign-in", body);
            request.headers_mut().insert("x-forwarded-for", ip.parse().unwrap());
            web.send(request)
        };
        for number in 0..10 {
            if number == 5 {
                // Signing in to an account of one's own does not start the count again.
                from("203.0.113.7", sign_in("ada@example.com", PASSWORD)).await.is(200);
            }
            let body = sign_in(&format!("user{number}@example.com"), "wrong");
            from("203.0.113.7", body).await.fails(401, "signed_out");
        }
        let right = sign_in("ada@example.com", PASSWORD);
        from("203.0.113.7", right.clone()).await.fails(429, "too_many");
        // Only the last address counts, which Caddy adds. The rest is written by the visitor.
        from("198.51.100.1, 203.0.113.7", right.clone()).await.fails(429, "too_many");
        from("198.51.100.1", right).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn an_address_that_many_share_counts_only_for_the_account() {
    let shared = podnest_api::guard::shared_address().expect("this machine has a gateway");
    both(|db| async move {
        let (web, token) = Web::fresh(db).await;
        let from_there = |path: &str, body: Value| {
            let mut request = common::request("", path, body);
            let address = shared.to_string().parse().unwrap();
            request.headers_mut().insert("x-forwarded-for", address);
            web.send(request)
        };
        for _ in 0..10 {
            from_there("POST /setup", setup("wrong")).await.is(403);
        }
        from_there("POST /setup", setup(token)).await.is(201);
        for number in 0..10 {
            let body = sign_in(&format!("user{number}@example.com"), "wrong");
            from_there("POST /sign-in", body).await.fails(401, "signed_out");
        }
        let right = sign_in("ada@example.com", PASSWORD);
        from_there("POST /sign-in", right.clone()).await.is(200);
        for _ in 0..10 {
            let wrong = sign_in("ada@example.com", "wrong");
            from_there("POST /sign-in", wrong).await.fails(401, "signed_out");
        }
        from_there("POST /sign-in", right).await.fails(429, "too_many");
        // All of them together have a limit too.
        let made_up = || json!({ "challenge_id": "x", "credential": {} });
        for _ in 0..1000 {
            from_there("POST /sign-in/passkey", made_up()).await;
        }
        from_there("POST /sign-in/passkey", made_up()).await.fails(429, "too_many");
        let other = sign_in("bob@example.com", "wrong");
        web.call("", "POST /sign-in", other).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn sign_in_does_not_tell_who_exists() {
    both(|db| async move {
        let (web, token) = Web::fresh(db).await;
        web.call("", "POST /setup", setup(token)).await.is(201);
        let wrong = web.call("", "POST /sign-in", sign_in("ada@example.com", "wrong")).await;
        let nobody = web.call("", "POST /sign-in", sign_in("bob@example.com", "wrong")).await;
        assert_eq!(wrong.status, 401);
        assert_eq!((wrong.status, wrong.text), (nobody.status, nobody.text));
    })
    .await;
}

#[tokio::test]
async fn a_disabled_person_is_out_at_once() {
    both(|db| async move {
        let (web, token) = Web::fresh(db.clone()).await;
        let done = web.call("", "POST /setup", setup(token)).await;
        let cookie = kept(done.cookie);
        let user = users::Entity::find().one(db.read()).await.unwrap().unwrap();
        let mut user = user.into_active_model();
        user.disabled_at = Set(Some(1));
        let tx = db.begin_write().await.unwrap();
        user.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        web.call(&cookie, "GET /me", Value::Null).await.fails(401, "signed_out");
        let right = sign_in("ada@example.com", PASSWORD);
        web.call("", "POST /sign-in", right).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn whoever_sets_podnest_up_owns_the_install() {
    both(|db| async move {
        let (web, token) = Web::fresh(db.clone()).await;
        let cookie = kept(web.call("", "POST /setup", setup(token)).await.cookie);
        // A team with a lower ID, as after a clock that was wrong, changes nothing.
        let tx = db.begin_write().await.unwrap();
        podnest_db::entities::teams::Entity::insert(podnest_db::entities::teams::ActiveModel {
            id: Set("team_0".into()),
            name: Set("Other".into()),
            slug: Set("other".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        web.call(&cookie, "GET /settings", Value::Null).await.is(200);
    })
    .await;
}
