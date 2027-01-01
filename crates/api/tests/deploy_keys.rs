//! The deploy key of an app. How it is used is tested in `crates/engine`.

mod common;

use common::Web;
use podnest_actions::areas::deploy_keys::remember_host;
use podnest_db::testing::both;
use serde_json::{Value, json};

const HOST: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

#[tokio::test]
async fn an_app_shows_only_the_public_half_of_its_key() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = |repo: &str| {
            json!({ "environment_id": environments["items"][0]["id"], "name": "Web",
                "kind": "app", "source": { "kind": "git", "repo": repo } })
        };
        let made = web.call(&owner, "POST /services", new("https://git.example/a.git")).await;
        let path = format!("/services/{}/deploy-key", made.is(200)["id"].as_str().unwrap());
        let shown = web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        assert!(shown["cannot"].as_str().unwrap().contains("SSH address"), "{shown}");
        web.call(&owner, &format!("POST {path}"), Value::Null).await.is(409);

        let repo = "git@git.example:acme/shop.git";
        let made = web.call(&owner, "POST /services", new(repo)).await.is(200);
        let id = made["id"].as_str().unwrap();
        let path = format!("/services/{id}/deploy-key");
        let read = async || web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        assert_eq!(read().await, json!({ "cannot": null, "key": null }));
        for line in [format!("POST {path}"), format!("DELETE {path}")] {
            web.call(&member, &line, Value::Null).await.is(403);
        }

        let made = web.call(&owner, &format!("POST {path}"), Value::Null).await.is(200);
        let public = made["public_key"].as_str().unwrap();
        assert!(public.starts_with("ssh-ed25519 "), "{made}");
        let key = read().await["key"].clone();
        assert_eq!(key["public_key"], public);
        assert_eq!((&key["repo"], &key["fits"]), (&json!(repo), &json!(true)));
        assert!(key["fingerprint"].as_str().unwrap().starts_with("SHA256:"), "{key}");
        assert_eq!(key["server_fingerprint"], Value::Null);
        // Nothing else of it leaves, also not sealed.
        assert_eq!(key.as_object().unwrap().len(), 6, "{key}");

        remember_host(&web.cx, id, public, HOST).await.unwrap();
        let server = read().await["key"]["server_fingerprint"].clone();
        assert!(server.as_str().unwrap().starts_with("SHA256:"), "{server}");
        let forget = format!("POST {path}/forget-server");
        web.call(&member, &forget, Value::Null).await.is(403);
        web.call(&owner, &forget, Value::Null).await.is(200);
        web.call(&owner, &forget, Value::Null).await.is(409);

        let other = json!({ "source": { "kind": "git", "repo": "git@git.example:acme/b.git" } });
        web.call(&owner, &format!("PATCH /services/{id}"), other).await.is(200);
        assert_eq!(read().await["key"]["fits"], false);
        web.call(&owner, &format!("DELETE {path}"), Value::Null).await.is(200);
        assert_eq!(read().await["key"], Value::Null);
        web.call(&owner, "GET /services/svc_none/deploy-key", Value::Null).await.is(404);
    })
    .await;
}
