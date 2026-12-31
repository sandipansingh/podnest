mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};

async fn app(web: &Web, owner: &str, team: &Team) -> (String, String) {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let environment = &environments["items"][0];
    assert_eq!(environment["kind"], "production");
    let new = json!({
        "environment_id": environment["id"],
        "kind": "app",
        "name": "Web",
        "source": { "kind": "github", "repo": "someone/shop" },
        "settings": { "port": 3000 },
    });
    let made = web.call(owner, "POST /services", new).await.is(200);
    (project, made["id"].as_str().unwrap().to_owned())
}

#[tokio::test]
async fn an_app_is_made_and_deployed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (project, id) = app(&web, &owner, &team).await;
        let service = web.call(&owner, &format!("GET /services/{id}"), Value::Null).await.is(200);
        assert_eq!(service["project_id"], *project);
        assert_eq!(service["settings"]["port"], 3000);
        assert_eq!(service["settings"]["health_path"], "/");
        assert_eq!(service["source"]["repo"], "someone/shop");

        let deploys = format!("POST /services/{id}/deploys");
        let first = web.call(&owner, &deploys, json!({})).await.is(200);
        web.call(&owner, &deploys, json!({})).await.is(200);
        let line = format!("GET /deploys?service_id={id}");
        let list = web.call(&owner, &line, Value::Null).await.is(200);
        let states: Vec<_> =
            list["items"].as_array().unwrap().iter().map(|d| &d["state"]).collect();
        assert_eq!(states, ["queued", "canceled"]);
        let line = format!("GET /deploys/{}", first["id"].as_str().unwrap());
        let deploy = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!((&deploy["number"], &deploy["live"]), (&json!(1), &json!(false)));
    })
    .await;
}

#[tokio::test]
async fn secret_values_never_come_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (_, id) = app(&web, &owner, &team).await;
        let path = format!("/services/{id}/env-vars");
        let secret = json!({ "name": "KEY", "value": "hunter2" });
        let made = web.call(&owner, &format!("POST {path}"), secret).await.is(200);
        let open = json!({
            "name": "MODE", "value": "dark", "secret": false, "scope_type": "project",
        });
        web.call(&owner, &format!("POST {path}"), open).await.is(200);
        let one = format!("GET {path}/{}", made["id"].as_str().unwrap());
        for line in [format!("GET {path}"), one, "GET /audit-events".to_owned()] {
            let text = web.call(&owner, &line, Value::Null).await.text;
            assert!(!text.contains("hunter2"), "{line}: {text}");
        }
        let list = web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        let items = list["items"].as_array().unwrap();
        assert_eq!((&items[0]["name"], &items[0]["value"]), (&json!("KEY"), &Value::Null));
        assert_eq!(
            (&items[1]["value"], &items[1]["scope_type"]),
            (&json!("dark"), &json!("project"))
        );

        let member = web.session(&team.member).await;
        let new = json!({ "name": "X", "value": "y" });
        let answer = web.call(&member, &format!("POST {path}"), new).await;
        assert!(answer.fails(403, "forbidden").contains("env_vars.create"));
    })
    .await;
}

#[tokio::test]
async fn another_team_sees_none_of_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let (_, id) = app(&web, &owner, &team).await;
        let deploy = web.call(&owner, &format!("POST /services/{id}/deploys"), json!({})).await;
        let deploy = deploy.is(200)["id"].as_str().unwrap().to_owned();
        let stranger = web.session(&other.owner).await;
        for line in ["GET /environments", "GET /services", "GET /deploys"] {
            let list = web.call(&stranger, line, Value::Null).await.is(200);
            assert_eq!(list["items"], json!([]), "{line}");
        }
        for (line, body) in [
            (format!("GET /services/{id}"), Value::Null),
            (format!("PATCH /services/{id}"), json!({ "name": "x" })),
            (format!("DELETE /services/{id}"), Value::Null),
            (format!("GET /services/{id}/env-vars"), Value::Null),
            (format!("POST /services/{id}/env-vars"), json!({ "name": "A", "value": "b" })),
            (format!("POST /services/{id}/deploys"), json!({})),
            (format!("POST /services/{id}/resume"), json!({ "publish_newest": true })),
            (format!("GET /deploys/{deploy}"), Value::Null),
            (format!("POST /deploys/{deploy}/cancel"), Value::Null),
            (format!("POST /deploys/{deploy}/rollback"), json!({})),
            (format!("POST /deploys/{deploy}/rollback"), json!({ "with_database": true })),
        ] {
            web.call(&stranger, &line, body).await.fails(404, "not_found");
        }
        // Its own team is told why it cannot go back yet.
        let line = format!("POST /deploys/{deploy}/rollback");
        let back = web.call(&owner, &line, json!({ "with_database": true })).await;
        let message = back.fails(409, "conflict");
        assert!(message.contains("was ready"), "{message}");
    })
    .await;
}
