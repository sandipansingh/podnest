//! The switch that lets Podnest look for new commits. How it looks is tested in `crates/engine`.

mod common;

use common::Web;
use podnest_actions::areas::git_polls::{Looked, save_looked};
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn an_app_shows_whether_podnest_looks_and_how_it_went() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = |source: Value| {
            json!({ "environment_id": environments["items"][0]["id"], "name": "Web",
                "kind": "app", "source": source })
        };
        let made = web.call(&owner, "POST /services", new(Value::Null)).await.is(200);
        let id = made["id"].as_str().unwrap();
        let (get, put) =
            (format!("GET /services/{id}/git-poll"), format!("PUT /services/{id}/git-poll"));
        let shown = web.call(&owner, &get, Value::Null).await.is(200);
        assert!(shown["cannot"].as_str().unwrap().contains("Git repository"), "{shown}");
        web.call(&owner, &put, json!({ "every_minutes": 5 })).await.is(409);

        let git = json!({ "kind": "git", "repo": "https://git.example/shop.git" });
        let made = web.call(&owner, "POST /services", new(git)).await.is(200);
        let id = made["id"].as_str().unwrap();
        let (get, put) =
            (format!("GET /services/{id}/git-poll"), format!("PUT /services/{id}/git-poll"));
        web.call(&owner, &put, json!({ "every_minutes": 1 })).await.is(400);
        web.call(&owner, &put, json!({ "every_minutes": 5 })).await.is(200);
        let looked = Looked {
            at: 7,
            place: "a place".into(),
            seen: None,
            fails: 1,
            problem: Some("It is away.".into()),
        };
        let tx = web.cx.db.begin_write().await.unwrap();
        save_looked(&tx, id, &looked).await.unwrap();
        tx.commit().await.unwrap();
        let on = json!({
            "cannot": null, "every_minutes": 5, "looked_at": 7, "problem": "It is away.",
        });
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), on);
        web.call(&owner, &put, json!({ "every_minutes": null })).await.is(200);
        let off =
            json!({ "cannot": null, "every_minutes": null, "looked_at": null, "problem": null });
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), off);
        web.call(&owner, "GET /services/svc_none/git-poll", Value::Null).await.is(404);
    })
    .await;
}
