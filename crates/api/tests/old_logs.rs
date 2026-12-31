//! What people see of older logs. How they are saved is tested in `crates/engine`.

mod common;

use std::fs;

use common::{Web, request};
use podnest_actions::{
    areas::old_logs::{DAY_MS, STATE, SavedLine, folder_of, open_name},
    testing::Team,
};
use podnest_core::Stream;
use podnest_db::testing::both;
use serde_json::{Value, json};

async fn service(web: &Web, owner: &str, team: &Team, what: Value) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let mut new = json!({ "environment_id": environments["items"][0]["id"], "name": "Web" });
    new.as_object_mut().unwrap().extend(what.as_object().unwrap().clone());
    let made = web.call(owner, "POST /services", new).await.is(200);
    made["id"].as_str().unwrap().to_owned()
}

fn write(web: &Web, id: &str, lines: &[(i64, &str)]) {
    let folder = folder_of(web.folder.path(), id);
    fs::create_dir_all(&folder).unwrap();
    let text: String = lines
        .iter()
        .map(|(at_ms, text)| SavedLine {
            at_ms: *at_ms,
            source: "web".into(),
            stream: Stream::Out,
            deploy_id: None,
            text: (*text).to_owned(),
        })
        .map(|line| serde_json::to_string(&line).unwrap() + "\n")
        .collect();
    fs::write(folder.join(open_name(1)), text).unwrap();
}

fn texts(page: &Value) -> Vec<&str> {
    page["items"].as_array().unwrap().iter().map(|line| line["text"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn older_lines_are_found_until_they_are_too_old_or_cleared() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = service(&web, &owner, &team, json!({ "kind": "app" })).await;
        let path = format!("/services/{id}/old-logs");
        let read = async || web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        let list = async |query: &str| {
            web.call(&owner, &format!("GET {path}/lines?{query}"), Value::Null).await
        };
        let about = read().await;
        assert_eq!(
            (&about["on"], &about["days"], &about["bytes"]),
            (&json!(false), &json!(7), &json!(0))
        );
        assert_eq!(
            list("").await.is(200),
            json!({ "items": [], "next": null, "searched_to": null })
        );

        let set = json!({ "on": true, "days": 7 });
        assert_eq!(web.call(&owner, &format!("PUT {path}"), set).await.is(200)["on"], true);
        let now = web.cx.clock.now_ms();
        write(
            &web,
            &id,
            &[
                (now - 8 * DAY_MS, "too old"),
                (now - 2 * DAY_MS, "GET /cart 500"),
                (now - DAY_MS, "GET / 200"),
                (now - 10, "get /cart 200"),
            ],
        );
        assert!(read().await["bytes"].as_u64().unwrap() > 100);
        let all = ["get /cart 200", "GET / 200", "GET /cart 500"];
        assert_eq!(texts(&list("").await.is(200)), all);
        assert_eq!(texts(&list("search=Get%20/cart").await.is(200)), [all[0], all[2]]);
        assert_eq!(texts(&list(&format!("to={}", now - DAY_MS)).await.is(200)), all[1..]);
        let first = list("limit=2").await.is(200);
        assert_eq!(texts(&first), all[..2]);
        let next = first["next"].as_str().unwrap();
        assert_eq!(texts(&list(&format!("limit=2&after={next}")).await.is(200)), all[2..]);
        for wrong in ["after=x", "stream=x", &format!("search={}", "x".repeat(201))] {
            list(wrong).await.is(400);
        }

        // Fewer days count at once, before anything is deleted.
        let set = json!({ "on": false, "days": 1 });
        web.call(&owner, &format!("PUT {path}"), set).await.is(200);
        assert_eq!(texts(&list("").await.is(200)), all[..2]);
        // The clock of the app's server can be ahead, so the times say nothing here.
        write(&web, &id, &[(now + DAY_MS, "from tomorrow")]);
        assert_eq!(texts(&list("").await.is(200)), ["from tomorrow"]);
        web.call(&owner, &format!("DELETE {path}"), Value::Null).await.is(200);
        assert!(texts(&list("").await.is(200)).is_empty());
        assert_eq!(read().await["bytes"], 0);
        // `engine` has done it, and saves new lines.
        fs::write(folder_of(web.folder.path(), &id).join(STATE), r#"{"clears":1}"#).unwrap();
        assert_eq!(texts(&list("").await.is(200)), ["from tomorrow"]);
    })
    .await;
}

#[tokio::test]
async fn a_secret_of_today_is_hidden_in_lines_of_yesterday() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = service(&web, &owner, &team, json!({ "kind": "app" })).await;
        let now = web.cx.clock.now_ms();
        write(&web, &id, &[(now - DAY_MS, "key hunter2-hunter2")]);
        let var = json!({
            "name": "KEY", "value": "hunter2-hunter2", "secret": true
        });
        web.call(&owner, &format!("POST /services/{id}/env-vars"), var).await.is(200);
        let list = async |query: &str| {
            let line = format!("GET /services/{id}/old-logs/lines?{query}");
            web.call(&owner, &line, Value::Null).await.is(200)
        };
        assert_eq!(texts(&list("").await), ["key ***"]);
        assert!(texts(&list("search=hunter2-hun").await).is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_who_may_read_the_live_log_reads_the_older_one() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let (member, stranger) = (web.session(&team.member).await, web.session(&other.owner).await);
        let app = service(&web, &owner, &team, json!({ "kind": "app" })).await;
        let postgres = json!({ "kind": "database", "database": { "engine": "postgres" } });
        let orders = service(&web, &owner, &team, postgres).await;
        let now = web.cx.clock.now_ms();
        for id in [&app, &orders] {
            write(&web, id, &[(now, "a")]);
            for end in ["old-logs", "old-logs/lines"] {
                let line = format!("GET /services/{id}/{end}");
                web.call(&stranger, &line, Value::Null).await.is(404);
                // As for the live log: the one of a database can hold its data.
                let status = if *id == orders { 403 } else { 200 };
                web.call(&member, &line, Value::Null).await.is(status);
                web.call(&owner, &line, Value::Null).await.is(200);
            }
            let line = format!("PUT /services/{id}/old-logs");
            web.call(&member, &line, json!({ "on": true, "days": 7 })).await.is(403);
            web.call(&member, &format!("DELETE /services/{id}/old-logs"), Value::Null)
                .await
                .is(403);
        }

        let new = json!({ "team_id": team.id, "name": "AI", "permissions": ["*"], "for_ai": true });
        let made = web.call(&owner, "POST /api-keys", new).await.is(200);
        let ai = format!("Bearer {}", made["token"].as_str().unwrap());
        for (id, status) in [(&app, 200), (&orders, 403)] {
            let line = format!("GET /services/{id}/old-logs/lines");
            let mut ask = request("", &line, Value::Null);
            ask.headers_mut().insert("authorization", ai.parse().unwrap());
            web.send(ask).await.is(status);
        }
    })
    .await;
}
