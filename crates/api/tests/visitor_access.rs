//! Who may visit the apps of an environment or project, through the API.

mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn a_choice_is_read_and_changed_and_an_app_says_where_it_comes_from() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let all = web.call(&owner, &line, Value::Null).await.is(200);
        let environment = all["items"][0]["id"].as_str().unwrap().to_owned();
        let new = json!({ "environment_id": environment, "kind": "app", "name": "Web" });
        let app = web.call(&owner, "POST /services", new).await.is(200);
        let app = app["id"].as_str().unwrap().to_owned();
        let get = async |path: String| {
            web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200)
        };
        let of_app = async || get(format!("/services/{app}/visitor-access")).await;
        let of_project = format!("/projects/{project}/visitor-access");
        let of_environment = format!("PUT /environments/{environment}/visitor-access");
        let nothing = json!({
            "project": null, "environments": [{ "environment_id": environment, "access": null }],
        });
        assert_eq!(get(of_project.clone()).await, nothing);
        assert_eq!(of_app().await, json!({ "shared": null, "environment_id": null }));

        let password = json!({
            "access": "password", "username": "guest", "password": "correct horse",
        });
        web.call(&owner, &format!("PUT {of_project}"), password).await.is(200);
        let guest = json!({ "access": "password", "username": "guest" });
        assert_eq!(get(of_project.clone()).await["project"], guest);
        assert_eq!(of_app().await, json!({ "shared": guest, "environment_id": null }));

        web.call(&owner, &of_environment, json!({ "access": "sign_in" })).await.is(200);
        let sign_in = json!({ "access": "sign_in", "username": null });
        let shared = json!({ "shared": sign_in, "environment_id": environment });
        assert_eq!(of_app().await, shared);
        // The app's own switch is still off.
        assert_eq!(get(format!("/services/{app}/login-gate")).await["on"], false);

        for (body, field) in [
            (json!({ "access": "password", "username": "a" }), "password"),
            (json!({ "access": "password", "password": "correct horse" }), "username"),
            (json!({ "access": "password", "username": "a", "password": "short" }), "password"),
            (json!({ "access": "open", "username": "a" }), "access"),
        ] {
            let refused = web.call(&owner, &of_environment, body).await.is(400);
            assert_eq!(refused["error"]["field"], field);
        }
    })
    .await;
}
