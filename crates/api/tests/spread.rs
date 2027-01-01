//! Choosing the servers of an app. Whole deploys are tested in `crates/engine/tests/spread.rs`.

mod common;

use common::Web;
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        autoscale::{Choice, choose},
        deploys::set_stopped,
        spread,
    },
    testing::Team,
};
use podnest_db::{
    entities::{deploys, environments, servers, services},
    kinds::{DeployState, DeployTrigger, ServerKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
    values::Json,
};
use serde_json::json;

#[tokio::test]
async fn the_servers_of_an_app_are_chosen_and_listed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let db = &web.cx.db;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let new = json!({ "environment_id": environment, "kind": "app", "name": "Web" });
        let made = web.call(&owner, "POST /services", new).await.is(200);
        let app = made["id"].as_str().unwrap_or_else(|| panic!("{made}")).to_owned();
        let tx = db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("srv_b".into()),
            name: Set("Second".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("192.0.2.7".into())),
            status: Set("online".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let (list, change) =
            (format!("GET /services/{app}/servers"), format!("PUT /services/{app}/servers"));
        let own = web.call(&owner, &list, json!(null)).await.is(200);
        assert_eq!(own["items"].as_array().unwrap().len(), 1, "{own}");
        assert_eq!((&own["items"][0]["own"], &own["items"][0]["server_id"]), (&json!(true), &json!(LOCAL_SERVER)));

        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        web.call(&stranger, &change, json!({ "server_ids": ["srv_b"] })).await.is(404);
        web.call(&stranger, &list, json!(null)).await.is(404);
        web.call(&owner, &change, json!({ "server_ids": ["srv_b"] })).await.is(200);
        // So that the page of that server can list the app.
        let service = web.call(&owner, &format!("GET /services/{app}"), json!(null)).await.is(200);
        assert_eq!(service["copies_on"], json!(["srv_b"]), "{service}");
        let all = web.call(&owner, "GET /services", json!(null)).await.is(200);
        assert_eq!(all["items"][0]["copies_on"], json!(["srv_b"]), "{all}");
        let copy = &web.call(&owner, &list, json!(null)).await.is(200)["items"][1];
        assert_eq!(
            *copy,
            json!({ "server_id": "srv_b", "name": "Second", "own": false, "state": "starting", "problem": null })
        );

        let seen = spread::CopyState { state: spread::State::Failed, problem: Some("Why".into()), deploy_id: String::new(), seen_at: 0 };
        let tx = db.begin_write().await.unwrap();
        spread::save_states(&tx, &app, &[("srv_b".to_owned(), seen)].into()).await.unwrap();
        tx.commit().await.unwrap();
        let copy = &web.call(&owner, &list, json!(null)).await.is(200)["items"][1];
        assert_eq!((&copy["state"], &copy["problem"]), (&json!("failed"), &json!("Why")));

        let tx = db.begin_write().await.unwrap();
        set_stopped(&tx, &app, true).await.unwrap();
        tx.commit().await.unwrap();
        let copy = &web.call(&owner, &list, json!(null)).await.is(200)["items"][1];
        assert_eq!((&copy["state"], &copy["problem"]), (&json!("stopped"), &json!(null)));
    })
    .await;
}

#[tokio::test]
async fn a_person_sees_how_many_copies_run_now() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let db = &web.cx.db;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let new = json!({
            "environment_id": environment, "kind": "app", "name": "Web",
            "settings": { "most_copies": 5 }
        });
        let made = web.call(&owner, "POST /services", new).await.is(200);
        let app = made["id"].as_str().unwrap_or_else(|| panic!("{made}")).to_owned();
        let read = format!("GET /services/{app}/copies-now");
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;
        web.call(&stranger, &read, json!(null)).await.is(404);
        let now = web.call(&owner, &read, json!(null)).await.is(200);
        assert_eq!(now, json!({ "copies": null, "problem": null }));

        let tx = db.begin_write().await.unwrap();
        let settings = Json(json!({ "most_copies": 5 }));
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set("dep_1".into()),
            url_id: Set("dep1".into()),
            service_id: Set(app.clone()),
            number: Set(1),
            state: Set(DeployState::Ready),
            trigger: Set(DeployTrigger::Push),
            settings: Set(settings),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let live = Set(Some("dep_1".to_owned()));
        services::ActiveModel { id: Set(app.clone()), live_deploy_id: live, ..Default::default() }
            .update(&*tx)
            .await
            .unwrap();
        let choice = Choice { copies: 3, at_ms: 1, problem: Some("It is full.".into()) };
        choose(&tx, &app, &choice).await.unwrap();
        tx.commit().await.unwrap();
        let now = web.call(&owner, &read, json!(null)).await.is(200);
        assert_eq!(now, json!({ "copies": 3, "problem": "It is full." }));
    })
    .await;
}
