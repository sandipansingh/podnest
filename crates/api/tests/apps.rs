mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::{
    entities::deploys,
    sea_orm::{ActiveModelTrait, ActiveValue::Set},
    testing::both,
    values::Json,
};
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
async fn many_env_vars_are_saved_together_or_not_at_all() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (_, id) = app(&web, &owner, &team).await;
        let path = format!("/services/{id}/env-vars");
        let names = async || {
            let list = web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
            let items = list["items"].as_array().unwrap().clone();
            items.iter().map(|one| one["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        web.call(&owner, &format!("POST {path}"), json!({ "name": "B", "value": "1" }))
            .await
            .is(200);
        let line = format!("POST {path}/paste");
        let vars = json!([{ "name": "A", "value": "hunter2" }, { "name": "B", "value": "2" }]);
        let answer = web.call(&owner, &line, json!({ "vars": vars })).await;
        assert!(answer.fails(409, "conflict").contains("B is already set here."));
        let all = json!({ "vars": vars, "replace": true });
        let look = web.call(&owner, &format!("{line}?plan=true"), all.clone()).await.is(200);
        assert_eq!(look["change"]["after"]["replaced"], json!(["B"]));
        assert_eq!(names().await, ["B"]);
        web.call(&owner, &line, all).await.is(200);
        assert_eq!(names().await, ["A", "B"]);
        let text = web.call(&owner, "GET /audit-events", Value::Null).await.text;
        assert!(!text.contains("hunter2"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn what_the_code_names_and_nobody_set_is_listed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let (_, id) = app(&web, &owner, &team).await;
        let missing = format!("GET /services/{id}/missing-env-vars");
        let missing = async || web.call(&owner, &missing, Value::Null).await.is(200);
        let nothing = json!({ "file": null, "names": [] });
        assert_eq!(missing().await, nothing);

        let deploy = async |found: Option<Value>| {
            let line = format!("POST /services/{id}/deploys");
            let made = web.call(&owner, &line, json!({})).await.is(200);
            let row = deploys::ActiveModel {
                id: Set(made["id"].as_str().unwrap().to_owned()),
                expected_env: Set(found.map(Json)),
                ..Default::default()
            };
            let tx = db.begin_write().await.unwrap();
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        let names = ["KEY", "PORT", "MODE", "PODNEST_URL", "NODE_ENV", "MAIL"];
        deploy(Some(json!({ "file": ".env.example", "names": names }))).await;
        // One that did not read the code yet, or that only went back.
        deploy(None).await;
        let set = json!({ "name": "MODE", "value": "dark", "scope_type": "project" });
        web.call(&owner, &format!("POST /services/{id}/env-vars"), set).await.is(200);
        let left = json!({ "file": ".env.example", "names": ["KEY", "MAIL"] });
        assert_eq!(missing().await, left);
        // The file is gone.
        deploy(Some(json!({ "file": null, "names": [] }))).await;
        assert_eq!(missing().await, nothing);
    })
    .await;
}

#[tokio::test]
async fn a_value_can_stay_in_a_secret_store() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (_, id) = app(&web, &owner, &team).await;
        let connection = json!({
            "team_id": team.id, "kind": "secrets", "provider": "vault", "name": "Safe",
            "settings": { "url": "https://vault.example.com", "token": "hunter2" },
        });
        let connection = web.call(&owner, "POST /connections", connection).await.is(200);
        let path = format!("/services/{id}/env-vars");
        let store = json!({ "connection_id": connection["id"], "path": "shop/live#KEY" });
        let new = json!({ "name": "KEY", "store": store });
        let made = web.call(&owner, &format!("POST {path}"), new).await.is(200);
        let one = format!("{path}/{}", made["id"].as_str().unwrap());
        let read = async || web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        let var = read().await;
        assert_eq!((&var["store"], &var["secret"]), (&store, &json!(true)));
        assert_eq!(var["value"], Value::Null);

        let change = json!({ "value": "typed" });
        web.call(&owner, &format!("PATCH {one}"), change).await.is(200);
        assert_eq!(read().await.get("store"), None);
        web.call(&owner, &format!("PATCH {one}"), json!({ "store": store })).await.is(200);
        assert_eq!(read().await["store"], store);

        let neither = web.call(&owner, &format!("POST {path}"), json!({ "name": "X" })).await;
        neither.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_deploy_shows_the_message_it_was_started_with() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (_, id) = app(&web, &owner, &team).await;
        let start = format!("POST /services/{id}/deploys");
        for message in [json!("  Release 4.2\n\nFrom our CI "), json!("  "), Value::Null] {
            web.call(&owner, &start, json!({ "message": message })).await.is(200);
        }
        let list = web.call(&owner, &format!("GET /deploys?service_id={id}"), Value::Null).await;
        let items = list.is(200)["items"].clone();
        let shown: Vec<_> =
            items.as_array().unwrap().iter().map(|one| &one["commit_message"]).collect();
        assert_eq!(shown, [&Value::Null, &Value::Null, &json!("Release 4.2\n\nFrom our CI")]);

        // By the last one, `engine` would look for uploaded files.
        for message in ["ä".repeat(1001), "a\0b".to_owned(), "Files from a computer".to_owned()] {
            let answer = web.call(&owner, &start, json!({ "message": message })).await;
            answer.fails(400, "invalid");
        }
        web.call(&owner, &start, json!({ "message": "ä".repeat(1000) })).await.is(200);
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
            (format!("GET /services/{id}/missing-env-vars"), Value::Null),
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
