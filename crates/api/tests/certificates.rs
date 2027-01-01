//! Certificates that people bring, through the API. What visitors get is tested in
//! `crates/engine/tests/certificates.rs`.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use rcgen::generate_simple_self_signed;
use serde_json::{Value, json};

/// The chain and the key.
fn made(name: &str) -> (String, String) {
    let made = generate_simple_self_signed([name.to_owned()]).unwrap();
    (made.cert.pem(), made.signing_key.serialize_pem())
}

#[tokio::test]
async fn a_certificate_is_added_chosen_replaced_and_removed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (chain, key) = made("shop.com");
        let new = json!({ "team_id": team.id, "name": "Shop", "chain": chain, "key": key });
        let id = web.call(&owner, "POST /certificates", new).await.is(200)["id"].clone();
        let one = format!("/certificates/{}", id.as_str().unwrap());
        let read = async || web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        let list = async || web.call(&owner, "GET /certificates", Value::Null).await.is(200);
        let saved = read().await;
        assert_eq!((&saved["name"], &saved["domains"]), (&json!("Shop"), &json!(["shop.com"])));
        assert_eq!((&saved["used"], &list().await["items"]), (&json!(false), &json!([saved])));

        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let app = json!({
            "environment_id": environments["items"][0]["id"], "kind": "app", "name": "Web",
        });
        let app = web.call(&owner, "POST /services", app).await.is(200);
        let domains = format!("/services/{}/domains", app["id"].as_str().unwrap());
        let new = json!({ "host": "shop.com" });
        let domain = web.call(&owner, &format!("POST {domains}"), new).await.is(200);
        let domain = format!("{domains}/{}", domain["id"].as_str().unwrap());
        let choose = async |certificate: Value| {
            let edit = json!({ "certificate_id": certificate });
            web.call(&owner, &format!("PATCH {domain}"), edit).await.is(200);
            web.call(&owner, &format!("GET {domain}"), Value::Null).await.is(200)["certificate_id"]
                .clone()
        };
        assert_eq!(choose(id.clone()).await, id);
        assert_eq!(
            (&read().await["used"], &list().await["items"][0]["used"]),
            (&json!(true), &json!(true))
        );
        let remove = async || web.call(&owner, &format!("DELETE {one}"), Value::Null).await;
        remove().await.fails(409, "conflict");

        let (chain, key) = made("blog.com");
        let newer = json!({ "chain": chain, "key": key });
        web.call(&owner, &format!("PATCH {one}"), newer.clone()).await.fails(400, "invalid");
        assert_eq!(choose(Value::Null).await, Value::Null);
        web.call(&owner, &format!("PATCH {one}"), newer).await.is(200);
        assert_eq!(read().await["domains"], json!(["blog.com"]));
        remove().await.is(200);
        assert_eq!(list().await["items"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn the_key_never_comes_back_and_strangers_see_nothing() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (chain, key) = made("shop.com");
        let secret = key.lines().nth(1).unwrap().to_owned();
        let new = json!({ "team_id": team.id, "name": "Shop", "chain": chain, "key": key });
        let id = web.call(&owner, "POST /certificates", new.clone()).await.is(200);
        let one = format!("/certificates/{}", id["id"].as_str().unwrap());
        for line in ["GET /certificates", &format!("GET {one}"), "GET /audit-events"] {
            let answer = web.call(&owner, line, Value::Null).await.is(200).to_string();
            assert!(!answer.contains(&secret) && !answer.contains("PRIVATE"), "{line}: {answer}");
        }

        let member = web.session(&team.member).await;
        web.call(&member, &format!("GET {one}"), Value::Null).await.is(200);
        web.call(&member, "POST /certificates", new.clone()).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, "POST /certificates", new).await.fails(404, "not_found");
        web.call(&stranger, &format!("GET {one}"), Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &format!("DELETE {one}"), Value::Null).await.fails(404, "not_found");
        let seen = web.call(&stranger, "GET /certificates", Value::Null).await.is(200);
        assert_eq!(seen["items"], json!([]));
    })
    .await;
}

/// Caddy uses a certificate for every site whose name is in it, also for the dashboard.
#[tokio::test]
async fn only_who_changes_settings_gives_the_dashboard_another_certificate() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (owner, admin) = (web.session(&team.owner).await, web.session(&team.admin).await);
        let new = |name: &str| {
            let (chain, key) = made(name);
            json!({ "team_id": team.id, "name": name, "chain": chain, "key": key })
        };
        let add = "POST /certificates";
        let mine = web.call(&admin, add, new("shop.com")).await.is(200);
        let line = format!("PATCH /certificates/{}", mine["id"].as_str().unwrap());
        for name in ["deploy.example.com", "*.example.com"] {
            let (chain, key) = made(name);
            let newer = json!({ "chain": chain, "key": key });
            web.call(&admin, add, new(name)).await.fails(403, "forbidden");
            web.call(&admin, &line, newer.clone()).await.fails(403, "forbidden");
            web.call(&owner, add, new(name)).await.is(200);
            web.call(&owner, &line, newer).await.is(200);
        }

        // It is not used for the dashboard if it is another team's.
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.admin).await;
        let mut new = new("*.example.com");
        new["team_id"] = json!(other.id);
        web.call(&stranger, add, new).await.is(200);
    })
    .await;
}
