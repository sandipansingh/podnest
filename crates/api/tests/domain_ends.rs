mod common;

use common::Web;
use podnest_actions::{
    areas::{
        domain_ends::{End, EndState, save},
        domains::ACTIVE,
    },
    testing::Team,
};
use podnest_db::{
    entities::domains,
    sea_orm::{ActiveModelTrait, ActiveValue::Set},
    testing::both,
};
use serde_json::{Value, json};

async fn domain(web: &Web, cookie: &str, team: &Team, host: &str) {
    let project = web.new_project(cookie, team, host).await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(cookie, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "app",
        "name": "shop",
        "source": { "kind": "github", "repo": "someone/app" },
    });
    let app = web.call(cookie, "POST /services", new).await.is(200);
    let row = domains::ActiveModel {
        id: Set(format!("dom_{host}")),
        service_id: Set(app["id"].as_str().unwrap().into()),
        host: Set(host.into()),
        path: Set("/".into()),
        status: Set(ACTIVE.into()),
        ..Default::default()
    };
    let tx = web.cx.db.begin_write().await.unwrap();
    row.insert(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn each_team_switches_it_on_for_itself_and_sees_only_its_own_domains() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let stranger = web.session(&other.owner).await;
        domain(&web, &owner, &team, "www.shop.test").await;
        domain(&web, &stranger, &other, "theirs.test").await;
        let list = async |cookie: &str| {
            web.call(cookie, "GET /domain-registrations", Value::Null).await.is(200)
        };
        let before = list(&owner).await;
        assert_eq!(before["teams"][0]["on"], false);
        assert_eq!(before["domains"], json!([]));

        let set = format!("PUT /teams/{}/domain-registrations", team.id);
        web.call(&stranger, &set, json!({ "on": true })).await.is(404);
        web.call(&owner, &set, json!({ "on": true })).await.is(200);
        let now = list(&owner).await;
        assert_eq!(now["teams"].as_array().unwrap().len(), 1);
        assert_eq!(now["teams"][0]["on"], true);
        assert_eq!(now["domains"].as_array().unwrap().len(), 1);
        assert_eq!(now["domains"][0]["name"], "shop.test");
        assert_eq!(now["domains"][0]["hosts"], json!(["www.shop.test"]));
        assert_eq!(now["domains"][0]["state"], Value::Null);

        let end = End { state: EndState::Known, asked_at: 5, ends_at: Some(9) };
        let tx = web.cx.db.begin_write().await.unwrap();
        save(&tx, "shop.test", Some(&end)).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(list(&owner).await["domains"][0]["ends_at"], 9);

        // The other team did not ask for it.
        let theirs = list(&stranger).await;
        assert_eq!(theirs["teams"][0]["on"], false);
        assert_eq!(theirs["domains"], json!([]));
    })
    .await;
}
