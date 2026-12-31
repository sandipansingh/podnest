//! The disk space of an app, through the API.

mod common;

use axum::{body::Body, http::Request};
use common::Web;
use podnest_actions::{
    areas::disk::{Measured, save_measured},
    testing::Team,
};
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn a_team_chooses_a_size_and_sees_what_its_app_uses() {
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
        let (get, put) = (format!("GET /services/{id}/disk"), format!("PUT /services/{id}/disk"));

        let off = web.call(&owner, &get, Value::Null).await.is(200);
        assert_eq!((&off["watched"], &off["measured"]), (&Value::Null, &Value::Null));
        // Forgetting the field must not switch it off.
        assert!(web.call(&owner, &put, json!({})).await.status >= 400);
        let wish = json!({ "watched": { "alert_mb": 500, "stop_app": true } });
        for (line, body) in [(&get, Value::Null), (&put, wish.clone())] {
            let refused = web.call(&stranger, line, body).await;
            assert!([403, 404].contains(&refused.status), "{}", refused.text);
        }
        web.call(&owner, &put, wish.clone()).await.is(200);
        let on = web.call(&owner, &get, Value::Null).await.is(200);
        assert_eq!((&on["watched"], &on["measured"]), (&wish["watched"], &Value::Null));

        let volume = json!({ "name": "Uploads", "mount_path": "/data" });
        let line = format!("POST /services/{id}/volumes");
        let volume = web.call(&owner, &line, volume).await.is(200);
        let volume = volume["id"].as_str().unwrap();
        let tx = web.cx.db.begin_write().await.unwrap();
        let found = Measured {
            tried_at: 9,
            at: Some(7),
            container_bytes: 10,
            volumes: [(volume.into(), 30), ("vol_gone".into(), 500)].into(),
            problem: Some("Too many files.".into()),
            ..Measured::default()
        };
        save_measured(&tx, id, &found).await.unwrap();
        tx.commit().await.unwrap();
        let seen = web.call(&owner, &get, Value::Null).await.is(200);
        let uploads = json!([{ "id": volume, "name": "Uploads", "bytes": 30 }]);
        assert_eq!(
            seen["measured"],
            json!({ "at": 7, "total_bytes": 40, "container_bytes": 10, "volumes": uploads })
        );
        assert_eq!(seen["problem"], "Too many files.");

        // Such as a program that only collects numbers.
        let new = json!({ "team_id": team.id, "name": "Numbers", "permissions": ["usage.read"] });
        let key = web.call(&owner, "POST /api-keys", new).await.is(200);
        let request = Request::get(format!("/api/v1/services/{id}/disk"))
            .header("authorization", format!("Bearer {}", key["token"].as_str().unwrap()));
        let seen = web.send(request.body(Body::empty()).unwrap()).await.is(200);
        let unnamed = json!([{ "id": volume, "name": null, "bytes": 30 }]);
        assert_eq!(seen["measured"]["volumes"], unnamed);
        assert_eq!(seen["measured"]["total_bytes"], 40);
    })
    .await;
}
