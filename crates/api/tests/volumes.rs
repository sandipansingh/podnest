//! The volumes of an app through the API. What they do to its files is tested with real containers in
//! `crates/engine/tests/deploy.rs`.

mod common;

use common::Web;
use podnest_db::{entities::volumes, sea_orm::EntityTrait, testing::both};
use serde_json::{Value, json};

#[tokio::test]
async fn an_app_gets_changes_and_loses_a_volume() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Shop",
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let service = web.call(&owner, "POST /services", new.clone()).await.is(200);
        let id = service["id"].as_str().unwrap();
        let other = web.call(&owner, "POST /services", new).await.is(200);
        let other = other["id"].as_str().unwrap();
        let post = format!("POST /services/{id}/volumes");
        let list = format!("GET /services/{id}/volumes");
        let uploads = json!({ "name": "Uploads", "mount_path": "/app/uploads/" });

        web.call(&member, &post, uploads.clone()).await.fails(403, "forbidden");
        for path in ["/", "/etc", "uploads", "/app/../etc"] {
            let wrong = json!({ "name": "Wrong", "mount_path": path });
            web.call(&owner, &post, wrong).await.fails(400, "invalid");
        }
        let made = web.call(&owner, &post, uploads.clone()).await.is(200);
        let volume = made["id"].as_str().unwrap();
        let seen = json!({
            "id": volume, "name": "Uploads", "mount_path": "/app/uploads", "kind": "volume",
            "server_path": null, "read_only": false, "owner": null,
        });
        assert_eq!(web.call(&member, &list, Value::Null).await.is(200)["items"], json!([seen]));
        web.call(&owner, &post, uploads.clone()).await.fails(409, "conflict");
        let same_place = json!({ "name": "Other", "mount_path": "/app/uploads" });
        web.call(&owner, &post, same_place.clone()).await.fails(409, "conflict");
        // Another app has its own.
        let elsewhere = format!("POST /services/{other}/volumes");
        web.call(&owner, &elsewhere, uploads).await.is(200);

        // Nobody reaches it through another app.
        for method in ["GET", "PATCH", "DELETE"] {
            let line = format!("{method} /services/{other}/volumes/{volume}");
            web.call(&owner, &line, json!({ "name": "Mine" })).await.fails(404, "not_found");
        }
        let line = |method: &str| format!("{method} /services/{id}/volumes/{volume}");
        let edit = json!({ "name": "Pictures", "mount_path": "/app/pictures" });
        let changed = web.call(&owner, &line("PATCH"), edit).await.is(200);
        let now = web.call(&owner, &line("GET"), Value::Null).await.is(200);
        assert_eq!(
            (&now["name"], &now["mount_path"]),
            (&json!("Pictures"), &json!("/app/pictures"))
        );
        for nobody in ["node", "1000:", "-1"] {
            let wrong = json!({ "owner": nobody });
            web.call(&owner, &line("PATCH"), wrong).await.fails(400, "invalid");
        }
        let undo = |done: &Value| {
            format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap())
        };
        web.call(&owner, &undo(&changed), Value::Null).await.is(200);
        assert_eq!(web.call(&owner, &line("GET"), Value::Null).await.is(200), seen);

        // Who owns its files.
        let given = web.call(&owner, &line("PATCH"), json!({ "owner": "1000" })).await.is(200);
        let now = web.call(&owner, &line("GET"), Value::Null).await.is(200);
        assert_eq!((&now["owner"], &now["name"]), (&json!("1000:1000"), &json!("Uploads")));
        web.call(&owner, &undo(&given), Value::Null).await.is(200);
        assert_eq!(web.call(&owner, &line("GET"), Value::Null).await.is(200), seen);

        // The bin keeps it, but not its place.
        let deleted = web.call(&owner, &line("DELETE"), Value::Null).await.is(200);
        assert_eq!(web.call(&owner, &list, Value::Null).await.is(200)["items"], json!([]));
        web.call(&owner, &line("GET"), Value::Null).await.fails(404, "not_found");
        let bin = web.call(&owner, "GET /bin", Value::Null).await.is(200);
        assert_eq!(
            (&bin["items"][0]["id"], &bin["items"][0]["kind"]),
            (&json!(volume), &json!("volume"))
        );
        let new = web.call(&owner, &post, same_place).await.is(200);
        let restore = format!("POST /bin/{volume}/restore");
        web.call(&owner, &restore, Value::Null).await.fails(409, "conflict");
        web.call(&owner, &undo(&new), Value::Null).await.is(200);
        web.call(&owner, &restore, Value::Null).await.is(200);
        assert_eq!(web.call(&owner, &line("GET"), Value::Null).await.is(200), seen);
        web.call(&owner, &undo(&deleted), Value::Null).await.fails(409, "conflict");
        let rows = volumes::Entity::find().all(web.cx.db.read()).await.unwrap();
        assert_eq!(rows.len(), 3);
    })
    .await;
}
