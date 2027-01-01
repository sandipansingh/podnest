//! Domains for programs that Podnest does not run: who may make them and who gets in. That the web
//! server never leads to a forbidden place is in `crates/engine/tests/outside_sites.rs`.

mod common;

use axum::{body::Body, http::Request};
use common::Web;
use podnest_actions::{areas::outside_sites::APPLY, testing::Team};
use podnest_db::{entities::jobs, sea_orm::EntityTrait, testing::both};
use serde_json::{Value, json};
use tower::ServiceExt;

const HOST: &str = "home.example.com";

fn new(address: &str) -> Value {
    json!({
        "name": "Home", "host": HOST, "scheme": "http", "address": address, "port": 8123
    })
}

#[tokio::test]
async fn only_an_owner_of_the_install_sees_or_changes_them() {
    both(|db| async move {
        let (web, first) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&first.owner).await;
        for who in [&first.admin, &first.member, &other.owner] {
            let who = web.session(who).await;
            let made = web.call(&who, "POST /outside-sites", new("192.168.1.20")).await;
            assert!([403, 404].contains(&made.status), "{}", made.text);
            assert!(
                [403, 404]
                    .contains(&web.call(&who, "GET /outside-sites", Value::Null).await.status)
            );
        }
        for address in [
            "127.0.0.1",
            "169.254.169.254",
            "10.211.0.2",
            "::1",
            "::ffff:127.0.0.1",
            "localhost",
            "podnest-web",
            "0x7f.0.0.1",
            "127.1",
            "2130706433",
            "192.168.1.20:80",
            "{env.HOME}",
        ] {
            let made = web.call(&owner, "POST /outside-sites", new(address)).await;
            assert_eq!(made.status, 400, "{address}: {}", made.text);
        }
        let mut below = new("192.168.1.20");
        below["host"] = json!("home.apps.example.com");
        assert_eq!(web.call(&owner, "POST /outside-sites", below).await.status, 400);

        let made = web.call(&owner, "POST /outside-sites", new("192.168.1.20")).await;
        assert_eq!(made.status, 200, "{}", made.text);
        let list = web.call(&owner, "GET /outside-sites", Value::Null).await;
        let list = list.json();
        let site = &list["items"][0];
        assert_eq!((&site["address"], &site["login_gate"]), (&json!("192.168.1.20"), &json!(true)));
        assert_eq!((&site["active"], &site["checked_at"]), (&json!(false), &json!(null)));
        let path = format!("/outside-sites/{}", site["id"].as_str().unwrap());
        for edit in [json!({ "address": "127.0.0.1" }), json!({ "port": 2375 })] {
            assert_eq!(web.call(&owner, &format!("PATCH {path}"), edit).await.status, 400);
        }
        assert_eq!(
            web.call(&owner, &format!("PATCH {path}"), json!({ "port": 8124 })).await.status,
            200
        );
        assert_eq!(web.call(&owner, &format!("DELETE {path}"), Value::Null).await.status, 200);
        let jobs = jobs::Entity::find().all(web.cx.db.read()).await.unwrap();
        assert_eq!(jobs.iter().filter(|job| job.payload.0["handler"] == APPLY).count(), 3);
    })
    .await;
}

#[tokio::test]
async fn its_login_gate_opens_only_for_the_team_of_the_install() {
    both(|db| async move {
        let (web, first) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&first.owner).await;
        web.call(&owner, "POST /outside-sites", new("192.168.1.20")).await;
        let list = web.call(&owner, "GET /outside-sites", Value::Null).await;
        let id = list.json()["items"][0]["id"].as_str().unwrap().to_owned();

        let ask = async |uri: String, host: &str, cookie: &str| {
            let request = Request::get(uri)
                .header("host", host)
                .header("accept", "text/html")
                .header("cookie", cookie)
                .header("x-podnest-service", &id)
                .header("x-forwarded-method", "GET")
                .header("x-forwarded-uri", "/");
            let request = request.body(Body::empty()).unwrap();
            let answer = web.router.clone().oneshot(request).await.unwrap();
            let header = |name| {
                let value = answer.headers().get(name).map(|value| value.to_str().unwrap());
                value.unwrap_or_default().to_owned()
            };
            (answer.status().as_u16(), header("location"), header("set-cookie"))
        };
        let check = "/api/v1/gate/check";
        let (status, to, browser) = ask(check.into(), HOST, "").await;
        assert_eq!(status, 302);
        let start = to.strip_prefix("https://deploy.example.com").unwrap().to_owned();
        let browser = browser.split(';').next().unwrap();

        let stranger = web.session(&other.owner).await;
        let (_, to, _) = ask(start.clone(), "deploy.example.com", &stranger).await;
        assert_eq!(to, "", "another team's owner is not led on");

        let member = web.session(&first.member).await;
        let (_, to, _) = ask(start, "deploy.example.com", &member).await;
        let query = to.strip_prefix(&format!("https://{HOST}/.podnest/gate?")).expect(&to);
        let (_, _, pass) = ask(format!("/api/v1/gate/enter?{query}"), HOST, browser).await;
        let pass = pass.split(';').next().unwrap();
        assert_eq!(ask(check.into(), HOST, pass).await.0, 204);
        // The pass is for this one address.
        assert_ne!(ask(check.into(), "other.example.com", pass).await.0, 204);

        let path = format!("/outside-sites/{id}");
        web.call(&owner, &format!("PATCH {path}"), json!({ "login_gate": false })).await;
        assert_eq!(ask(check.into(), HOST, "").await.0, 204);
        web.call(&owner, &format!("DELETE {path}"), Value::Null).await;
        assert_eq!(ask(check.into(), HOST, pass).await.0, 404);
    })
    .await;
}
