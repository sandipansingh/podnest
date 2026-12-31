mod common;

use std::time::{Duration, Instant};

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::{
    Db,
    entities::sandbox_runs,
    kinds::SandboxRunState,
    sea_orm::{ActiveModelTrait, ActiveValue::Set},
    testing::both,
};
use serde_json::{Value, json};

fn id(answer: &Value) -> String {
    answer["id"].as_str().unwrap().to_owned()
}

/// Takes the part of `engine`.
async fn finish(db: &Db, run: &str, output: &str) {
    let tx = db.begin_write().await.unwrap();
    let row = sandbox_runs::ActiveModel {
        id: Set(run.to_owned()),
        state: Set(SandboxRunState::Done),
        output: Set(Some(output.to_owned())),
        ..Default::default()
    };
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_sandbox_from_start_to_end() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let stranger = web.session(&other.owner).await;
        let new = json!({ "team_id": team.id });
        web.call(&owner, "POST /sandboxes", new.clone()).await.fails(409, "conflict");

        let mut rules = web.call(&owner, "GET /sandbox-settings", Value::Null).await.is(200);
        assert_eq!(rules["enabled"], false);
        rules["enabled"] = json!(true);
        for who in [&member, &stranger] {
            let refused = web.call(who, "PUT /sandbox-settings", rules.clone()).await;
            assert!([403, 404].contains(&refused.status));
        }
        web.call(&owner, "PUT /sandbox-settings", rules).await.is(200);
        web.call(&member, "POST /sandboxes", new.clone()).await.fails(403, "forbidden");
        web.call(&stranger, "POST /sandboxes", new.clone()).await.fails(404, "not_found");
        let sandbox = id(&web.call(&owner, "POST /sandboxes", new).await.is(200));
        let at = format!("/sandboxes/{sandbox}");
        let shown = web.call(&member, &format!("GET {at}"), Value::Null).await.is(200);
        assert_eq!((&shown["state"], &shown["internet"]), (&json!("waiting"), &json!(false)));

        let command = json!({ "command": "ls" });
        let run = web.call(&owner, &format!("POST {at}/commands"), command.clone()).await.is(200);
        let run = id(&run);
        let one = format!("GET {at}/runs/{run}");
        // It waits for engine, but not for ever.
        let start = Instant::now();
        let open = web.call(&owner, &format!("{one}?wait=1"), Value::Null).await.is(200);
        assert_eq!(open["state"], "waiting");
        assert!(start.elapsed() >= Duration::from_secs(1));
        let asked = format!("{one}?wait=20");
        let (answer, ()) = tokio::join!(web.call(&owner, &asked, Value::Null), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            finish(&db, &run, "a.txt").await;
        });
        assert_eq!(answer.is(200)["output"], "a.txt");

        let file = json!({ "path": "a.txt", "content": "hello" });
        web.call(&owner, &format!("POST {at}/files"), file).await.is(200);
        let path = json!({ "path": "a.txt" });
        let read = web.call(&owner, &format!("POST {at}/files/read"), path).await.is(200);
        finish(&db, &id(&read), "hello").await;
        let runs = web.call(&member, &format!("GET {at}/runs"), Value::Null).await.is(200);
        // A file is only in its own run.
        assert_eq!(
            (&runs["items"][0]["kind"], &runs["items"][0]["output"]),
            (&json!("read"), &Value::Null)
        );
        assert_eq!(runs["items"][2]["output"], "a.txt");
        let read = format!("GET {at}/runs/{}", id(&read));
        assert_eq!(web.call(&member, &read, Value::Null).await.is(200)["output"], "hello");

        for line in [format!("GET {at}"), format!("GET {at}/runs"), one, format!("DELETE {at}")] {
            web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        }
        let refused = web.call(&stranger, &format!("POST {at}/commands"), command).await;
        refused.fails(404, "not_found");
        let list = web.call(&stranger, "GET /sandboxes", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        web.call(&member, &format!("DELETE {at}"), Value::Null).await.fails(403, "forbidden");
        web.call(&owner, &format!("DELETE {at}"), Value::Null).await.is(200);
        let shown = web.call(&owner, &format!("GET {at}"), Value::Null).await.is(200);
        assert_eq!(shown["state"], "ending");
    })
    .await;
}
