mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn a_person_chooses_what_happens_with_newer_versions() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = async |name: &str, source: Value| {
            let environment = &environments["items"][0]["id"];
            let new = json!({
                "environment_id": environment, "kind": "app", "name": name, "source": source,
            });
            let app = web.call(&owner, "POST /services", new).await.is(200);
            format!("/services/{}/image-updates", app["id"].as_str().unwrap())
        };
        let blog = new("Blog", json!({ "kind": "image", "repo": "ghost:6" })).await;
        let get =
            async |path: &str| web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        let off = json!({
            "mode": "off", "hour": null, "time_zone": null, "impossible": null, "state": "unknown",
            "image": null, "newest": null, "looked_at": null, "problem": null, "update_at": null,
            "held_back": null, "failed": false,
        });
        assert_eq!(get(&blog).await, off);

        let put = format!("PUT {blog}");
        let auto = json!({ "mode": "auto", "hour": 3, "time_zone": "Asia/Kolkata" });
        web.call(&owner, &put, auto.clone()).await.is(200);
        let now = get(&blog).await;
        assert_eq!((&now["mode"], &now["hour"]), (&json!("auto"), &json!(3)));
        assert!(now["update_at"].is_i64());
        assert_eq!(now["held_back"], "Nothing is live yet. Deploy the app once.");
        // An hour that is not used is not kept.
        web.call(&owner, &put, json!({ "mode": "tell", "hour": 3 })).await.is(200);
        assert_eq!(get(&blog).await["hour"], Value::Null);
        web.call(&owner, &put, json!({ "mode": "auto" })).await.fails(400, "invalid");
        web.call(&owner, &put, json!({ "mode": "off" })).await.is(200);
        assert_eq!(get(&blog).await, off);

        let code = new("Code", json!({ "kind": "github", "repo": "someone/shop" })).await;
        assert!(get(&code).await["impossible"].as_str().unwrap().contains("ready-made"));

        let member = web.session(&team.member).await;
        web.call(&member, &put, auto).await.fails(403, "forbidden");
    })
    .await;
}
