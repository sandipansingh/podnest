mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn an_app_gets_the_servers_network_only_from_the_owner() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Home").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Assistant",
            "source": { "kind": "image", "repo": "homeassistant/home-assistant" },
        });
        let app = web.call(&owner, "POST /services", new).await.is(200)["id"].clone();
        let app = app.as_str().unwrap();
        let (get, put) = (
            format!("GET /services/{app}/host-network"),
            format!("PUT /services/{app}/host-network"),
        );
        let on = || json!({ "on": true });
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), json!({ "on": false }));
        // An app with an address does not fit.
        web.call(&owner, &put, on()).await.fails(409, "conflict");
        let settings = json!({ "settings": { "reach": "nobody", "stop_first": true } });
        web.call(&owner, &format!("PATCH /services/{app}"), settings).await.is(200);

        let admin = web.session(&team.admin).await;
        let refused = web.call(&admin, &put, on()).await;
        assert!(refused.status == 403 && refused.text.contains("servers.host_network"));
        let plan = web.call(&owner, &format!("{put}?plan=true"), on()).await.is(200);
        assert!(plan.to_string().contains("all teams"), "{plan}");
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), json!({ "on": false }));
        web.call(&owner, &put, on()).await.is(200);
        assert_eq!(web.call(&admin, &get, Value::Null).await.is(200), json!({ "on": true }));
        web.call(&admin, &put, json!({ "on": false })).await.is(200);
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), json!({ "on": false }));
    })
    .await;
}
