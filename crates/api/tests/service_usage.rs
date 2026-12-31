//! What an app used, through the API.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::{
    entities::usage_samples,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

#[tokio::test]
async fn only_the_team_of_an_app_sees_what_it_used() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Shop",
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let service = web.call(&owner, "POST /services", new).await.is(200);
        let id = service["id"].as_str().unwrap();
        for (service, at) in [(id, 1), (id, 2), ("svc_other", 3)] {
            let sample = usage_samples::ActiveModel {
                id: Set(format!("use_{at}")),
                server_id: Set(None),
                service_id: Set(Some(service.to_owned())),
                at: Set(at),
                cpu_milli: Set(at * 100),
                memory_bytes: Set(5),
                disk_bytes: Set(0),
                net_in: Set(7),
                net_out: Set(8),
                ..Default::default()
            };
            let insert = usage_samples::Entity::insert(sample);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        }
        let line = format!("GET /services/{id}/usage");
        let all = web.call(&owner, &line, Value::Null).await.is(200);
        let at: Vec<_> = all["items"].as_array().unwrap().iter().map(|one| &one["at"]).collect();
        assert_eq!(at, [&json!(2), &json!(1)]);
        assert_eq!(all["items"][0]["cpu_milli"], 200);

        let moves = format!("GET /services/{id}/move");
        let last = web.call(&owner, &moves, Value::Null).await.is(200);
        assert_eq!(last, json!({ "state": null, "server_id": null, "error": null }));
        for line in [&line, &moves] {
            let refused = web.call(&stranger, line, Value::Null).await;
            assert!([403, 404].contains(&refused.status), "{}", refused.text);
        }
        let gone = web.call(&owner, "GET /services/svc_other/usage", Value::Null).await;
        gone.fails(404, "not_found");
    })
    .await;
}
