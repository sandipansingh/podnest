//! The base domain of a project. The addresses themselves are tested in
//! `crates/engine/tests/wildcard.rs`.

mod common;

use common::Web;
use podnest_actions::areas::domains::ACTIVE;
use podnest_db::{
    entities::domains,
    sea_orm::{ActiveModelTrait, ActiveValue::Set},
    testing::both,
};
use serde_json::{Value, json};

#[tokio::test]
async fn an_environment_gets_a_base_and_its_apps_show_the_address() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let project = web.new_project(&owner, &team, "Shop").await;
        let get =
            async |path: &str| web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        let environments = get(&format!("/environments?project_id={project}")).await;
        let environment = environments["items"][0]["id"].as_str().unwrap().to_owned();
        let new = json!({ "environment_id": environment, "kind": "app", "name": "Web" });
        let app = web.call(&owner, "POST /services", new).await.is(200)["id"].clone();
        let app = app.as_str().unwrap();
        let star = format!("POST /services/{app}/domains");
        let star = web.call(&owner, &star, json!({ "host": "*.dev.shop.com" })).await.is(200);
        let star = star["id"].as_str().unwrap();

        let path = format!("/projects/{project}/base-domain");
        let put = format!("PUT /environments/{environment}/base-domain");
        let body = json!({ "domain_id": star });
        assert_eq!(get(&path).await["choices"], json!([]), "nobody has looked at it yet");
        web.call(&owner, &put, body.clone()).await.is(400);

        let tx = web.cx.db.begin_write().await.unwrap();
        let active = domains::ActiveModel {
            id: Set(star.to_owned()),
            status: Set(ACTIVE.to_owned()),
            ..Default::default()
        };
        active.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(get(&path).await["choices"][0]["host"], "dev.shop.com");
        web.call(&member, &put, body.clone()).await.is(403);
        web.call(&owner, &put, body).await.is(200);

        let now = get(&path).await;
        assert_eq!(now["environments"][0]["base"]["host"], "dev.shop.com");
        assert_eq!(now["project"], Value::Null);
        let seen = web.call(&member, &format!("GET {path}"), Value::Null).await.is(200);
        assert_eq!(seen["choices"], json!([]), "a member cannot choose");
        let service = get(&format!("/services/{app}")).await;
        assert_eq!(service["base_url"], "https://web.dev.shop.com");
        let plan = format!("DELETE /services/{app}/domains/{star}?plan=true");
        let plan = web.call(&owner, &plan, Value::Null).await;
        assert!(plan.text.contains("base domain"), "{}", plan.text);

        web.call(&owner, &put, json!({ "domain_id": null })).await.is(200);
        assert_eq!(get(&format!("/services/{app}")).await["base_url"], Value::Null);
    })
    .await;
}
