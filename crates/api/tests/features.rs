//! A feature that a release leaves out, as the dashboard and the AI tools see it.

mod common;

use common::Web;
use podnest_actions::{Cx, Feature, Features, testing::Team};
use podnest_db::{Db, testing::both};
use serde_json::{Value, json};

async fn web(db: Db, off: &[Feature]) -> (Web, String) {
    let (cx, team) = Team::new(db).await;
    let web = Web::new(&Cx { features: Features::without(off), ..cx });
    let cookie = web.session(&team.owner).await;
    (web, cookie)
}

async fn described(web: &Web) -> Value {
    web.call("", "GET /openapi.json", Value::Null).await.json()
}

#[tokio::test]
async fn the_dashboard_learns_what_is_planned() {
    both(|db| async move {
        let (web, cookie) = web(db, &[Feature::MoveData, Feature::CrowdSec]).await;
        let answer = web.call(&cookie, "GET /system/features", Value::Null).await;
        assert_eq!(answer.json(), json!({ "planned": ["move_data", "crowdsec"] }));
        assert_eq!(web.call("", "GET /system/features", Value::Null).await.status, 401);
    })
    .await;
}

#[tokio::test]
async fn ordering_a_server_is_planned_for_everybody() {
    both(|db| async move {
        let (web, cookie) = web(db, &[Feature::RentServer]).await;
        let order = json!({
            "team_id": null, "name": "Paris", "connection_id": "con_x", "location": "fsn1",
            "size": "cx23", "image": "ubuntu-24.04", "monthly_price": null,
            "order_key": "12345678",
        });
        // The plan that the dashboard asks for first gets the same answer.
        for path in ["POST /servers/create-in-cloud", "POST /servers/create-in-cloud?plan=true"] {
            let answer = web.call(&cookie, path, order.clone()).await;
            let text = answer.fails(501, "planned");
            assert!(text.contains("is planned"), "{text}");
        }
        let prices = web.call(&cookie, "GET /connections/con_x/servers-to-rent", Value::Null).await;
        assert_eq!(prices.status, 501);
    })
    .await;
}

#[tokio::test]
async fn the_ai_tools_read_what_is_planned() {
    both(|db| async move {
        let (web, _) = web(db, &Feature::ALL).await;
        let off = described(&web).await;
        let (order, prices) = ("/servers/create-in-cloud", "/connections/{id}/servers-to-rent");
        assert_eq!(off["paths"][order]["post"]["x-podnest-planned"], true);
        assert_eq!(off["paths"][prices]["get"]["x-podnest-planned"], true);
        // A rented server can still be given back.
        let back = &off["paths"]["/servers/{id}/remove-from-cloud"]["post"];
        assert!(back["x-podnest-planned"].is_null() && back.is_object());
        let fewer = off["paths"]["/services/{id}/servers"]["put"]["summary"].as_str().unwrap();
        assert!(fewer.contains("only to take servers away"), "{fewer}");
        assert_eq!(off["paths"]["/services/{id}/move"]["post"]["x-podnest-planned"], true);
    })
    .await;
}

#[tokio::test]
async fn with_everything_on_the_description_is_the_saved_one() {
    both(|db| async move {
        let (web, cookie) = web(db, &[]).await;
        let saved: Value = serde_json::from_str(&podnest_api::description_text()).unwrap();
        assert_eq!(described(&web).await, saved);
        let answer = web.call(&cookie, "GET /system/features", Value::Null).await;
        assert_eq!(answer.json(), json!({ "planned": [] }));
    })
    .await;
}

/// So that a new one is not forgotten in `Feature::ALL`.
#[test]
fn every_feature_is_known() {
    let api: Value = serde_json::from_str(&podnest_api::description_text()).unwrap();
    assert_eq!(api["components"]["schemas"]["Feature"]["enum"], json!(Feature::ALL));
}
