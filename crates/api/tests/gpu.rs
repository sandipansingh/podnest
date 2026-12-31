mod common;

use common::Web;
use podnest_actions::{
    LOCAL_SERVER,
    areas::gpu::{self, GpuCard, ServerGpus},
};
use podnest_db::{entities::services, sea_orm::EntityTrait, testing::both};
use serde_json::{Value, json};

#[tokio::test]
async fn cards_are_shown_with_the_apps_that_use_them() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Model",
            "source": { "kind": "github", "repo": "someone/model" },
        });
        let app = web.call(&owner, "POST /services", new).await.is(200)["id"].clone();
        let app = app.as_str().unwrap();
        let of_app = format!("/services/{app}/gpus");
        let of_server = format!("/servers/{LOCAL_SERVER}/gpus");
        let get = async |path: &str| web.call(&owner, &format!("GET {path}"), Value::Null).await;

        let nothing = json!({ "looked_at": null, "driver": null, "problem": null, "cards": [] });
        assert_eq!(get(&of_server).await.is(200), nothing);
        assert_eq!(get(&of_app).await.is(200), json!({ "count": 0, "cards": [] }));
        web.call(&owner, &format!("PUT {of_app}"), json!({ "count": 1 })).await.is(200);
        web.call(&owner, &format!("PUT {of_app}"), json!({ "count": 17 }))
            .await
            .fails(400, "invalid");
        web.call(&owner, &format!("POST {of_server}/look"), Value::Null).await.is(200);

        let id = "GPU-aaaaaaaa-0000-0000-0000-000000000000";
        let card = GpuCard { id: Some(id.into()), name: "RTX".into(), bus: "0000:0a:00.0".into() };
        let found = ServerGpus {
            cards: vec![card],
            driver: Some("535.104.05".into()),
            problem: None,
            looked_at: 5,
        };
        let service =
            services::Entity::find_by_id(app).one(web.cx.db.read()).await.unwrap().unwrap();
        let tx = web.cx.db.begin_write().await.unwrap();
        gpu::save_found(&tx, LOCAL_SERVER, &found).await.unwrap();
        gpu::choose(&tx, &service, 1, &found).await.unwrap();
        tx.commit().await.unwrap();

        let card = json!({ "id": id, "name": "RTX", "bus": "0000:0a:00.0" });
        assert_eq!(get(&of_app).await.is(200), json!({ "count": 1, "cards": [card] }));
        let shown = get(&of_server).await.is(200);
        assert_eq!(shown["cards"][0]["apps"], json!([{ "id": app, "name": "Model" }]));
        assert_eq!((&shown["driver"], &shown["looked_at"]), (&json!("535.104.05"), &json!(5)));

        let member = web.session(&team.member).await;
        let put = format!("PUT {of_app}");
        web.call(&member, &put, json!({ "count": 0 })).await.fails(403, "forbidden");
        let look = format!("POST {of_server}/look");
        web.call(&member, &look, Value::Null).await.fails(403, "forbidden");
    })
    .await;
}
