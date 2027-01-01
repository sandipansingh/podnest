//! Room on the disks and the number of versions that stay, through the API.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn people_choose_how_many_versions_stay_and_when_to_make_room() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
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
        let service = web.call(&owner, "POST /services", new).await.is(200);
        let id = service["id"].as_str().unwrap();

        // The whole install.
        let seen = web.call(&owner, "GET /make-room", Value::Null).await.is(200);
        assert_eq!(seen["rules"], json!({ "kept": 10, "automatic": true, "percent": 85 }));
        let server = &seen["servers"][0];
        assert_eq!((&server["working"], &server["last"]), (&json!(false), &Value::Null));
        let now = format!("POST /servers/{}/make-room", server["id"].as_str().unwrap());
        let rules = json!({ "kept": 3, "automatic": false, "percent": 70 });
        for (line, body) in [
            ("GET /make-room", Value::Null),
            ("PUT /make-room", rules.clone()),
            (&now, Value::Null),
        ] {
            let refused = web.call(&stranger, line, body).await;
            assert!([403, 404].contains(&refused.status), "{line} {}", refused.text);
        }
        let refused = web.call(&member, &now, Value::Null).await;
        assert!([403, 404].contains(&refused.status), "{}", refused.text);
        web.call(&owner, "PUT /make-room", rules.clone()).await.is(200);
        web.call(&owner, &now, Value::Null).await.is(200);
        let seen = web.call(&owner, "GET /make-room", Value::Null).await.is(200);
        assert_eq!((&seen["rules"], &seen["servers"][0]["working"]), (&rules, &json!(true)));
        assert_eq!(web.call(&owner, &now, Value::Null).await.status, 409);

        // One app.
        let line = format!("/services/{id}/kept-versions");
        let (get, put) = (format!("GET {line}"), format!("PUT {line}"));
        let seen = web.call(&owner, &get, Value::Null).await.is(200);
        assert_eq!(seen, json!({ "kept": null, "usual": 3 }));
        for (line, body) in [(&get, Value::Null), (&put, json!({ "kept": 5 }))] {
            let refused = web.call(&stranger, line, body).await;
            assert!([403, 404].contains(&refused.status), "{}", refused.text);
        }
        for wrong in [json!({}), json!({ "kept": 0 }), json!({ "kept": 51 })] {
            assert!(web.call(&owner, &put, wrong).await.status >= 400);
        }
        web.call(&owner, &put, json!({ "kept": 5 })).await.is(200);
        let seen = web.call(&owner, &get, Value::Null).await.is(200);
        assert_eq!(seen, json!({ "kept": 5, "usual": 3 }));
        web.call(&owner, &put, json!({ "kept": null })).await.is(200);
    })
    .await;
}
