//! Choosing which server receives the visitors of another one. Real web servers are tested in
//! `crates/engine/tests/second_server.rs`.

mod common;

use common::Web;
use podnest_actions::{LOCAL_SERVER, testing::Team};
use podnest_db::{
    entities::servers,
    kinds::ServerKind,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

async fn add(web: &Web, id: &str, team: Option<&str>) {
    let tx = web.cx.db.begin_write().await.unwrap();
    servers::Entity::insert(servers::ActiveModel {
        id: Set(id.into()),
        team_id: Set(team.map(Into::into)),
        name: Set(format!("Name of {id}")),
        kind: Set(ServerKind::Ssh),
        host: Set(Some("192.0.2.7".into())),
        status: Set("online".into()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn an_owner_chooses_the_server_that_receives_the_visitors() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let stranger = web.session(&other.owner).await;
        add(&web, "srv_b", Some(&team.id)).await;
        add(&web, "srv_c", Some(&other.id)).await;
        let (read, change) = ("GET /servers/srv_b/front", "PUT /servers/srv_b/front");

        let at_first = web.call(&owner, read, Value::Null).await.is(200);
        assert_eq!((&at_first["through"], &at_first["behind"]), (&Value::Null, &json!([])));
        let possible = at_first["possible"].to_string();
        assert!(possible.contains(LOCAL_SERVER) && !possible.contains("srv_c"), "{possible}");

        let through = json!({ "through": LOCAL_SERVER });
        for line in [read, change] {
            let answer = web.call(&stranger, line, through.clone()).await;
            assert!(answer.status == 403 || answer.status == 404, "{line}: {}", answer.status);
        }
        web.call(&owner, change, through).await.is(200);
        let after = web.call(&owner, read, Value::Null).await.is(200);
        assert_eq!(after["through"]["id"], LOCAL_SERVER);
        // The secret word between the two servers is never shown.
        let keys: Vec<_> = after.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["behind", "possible", "through"]);

        web.call(&owner, change, json!({ "through": null })).await.is(200);
        let back = web.call(&owner, read, Value::Null).await.is(200);
        assert_eq!(back["through"], Value::Null);
    })
    .await;
}
