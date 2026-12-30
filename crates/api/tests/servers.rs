mod common;

use common::Web;
use podnest_actions::{LOCAL_SERVER, testing::Team};
use podnest_db::{
    entities::jobs,
    kinds::{JobKind, JobState},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
};
use serde_json::{Value, json};

async fn add(web: &Web, cookie: &str, team: Option<&Team>, host: &str) -> String {
    let new = json!({ "team_id": team.map(|team| &team.id), "name": "Second", "host": host });
    let done = web.call(cookie, "POST /servers", new).await.is(200);
    done["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_server_is_added_changed_deleted_and_brought_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = add(&web, &owner, Some(&team), "203.0.113.7").await;
        let one = format!("/servers/{id}");

        let server = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(server["host"], "203.0.113.7");
        assert_eq!((&server["port"], &server["username"]), (&json!(22), &json!("root")));
        assert_eq!(server["roles"], json!(["run", "build"]));
        assert_eq!(server["status"], "waiting");
        assert!(server["public_key"].as_str().unwrap().starts_with("ssh-ed25519 "));
        assert_eq!((&server["fingerprint"], &server["problem"]), (&Value::Null, &Value::Null));
        assert!(!server.to_string().contains("PRIVATE KEY"));

        let edit = json!({ "name": "Paris", "port": 2222, "builds_at_once": 3 });
        web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);
        let server = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!((&server["name"], &server["port"]), (&json!("Paris"), &json!(2222)));
        assert_eq!(server["builds_at_once"], 3);

        let done = web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        web.call(&owner, &format!("GET {one}"), Value::Null).await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let back = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(back["public_key"], server["public_key"]);
    })
    .await;
}

#[tokio::test]
async fn a_wrong_private_key_is_refused_and_not_repeated() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let new = json!({
            "team_id": team.id, "name": "Second", "host": "203.0.113.7",
            "private_key": "my-secret-text",
        });
        let answer = web.call(&owner, "POST /servers", new).await;
        assert!(!answer.text.contains("my-secret-text"));
        assert!(answer.fails(400, "invalid").contains("OpenSSH"));
    })
    .await;
}

#[tokio::test]
async fn a_check_is_ordered_and_its_problem_is_shown() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = add(&web, &owner, Some(&team), "203.0.113.7").await;
        let read = format!("GET /servers/{id}");
        web.call(&owner, &format!("POST /servers/{id}/check"), Value::Null).await.is(200);
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!((&server["checking"], &server["problem"]), (&json!(true), &Value::Null));

        let job = jobs::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap();
        assert_eq!((job.kind, &job.server_id), (JobKind::Check, &id));
        let finish = async |state: JobState, error: Option<&str>| {
            let mut job = job.clone().into_active_model();
            job.state = Set(state);
            job.error = Set(error.map(str::to_owned));
            let tx = web.cx.db.begin_write().await.unwrap();
            job.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        finish(JobState::Failed, Some("Port 80 is in use.")).await;
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(server["checking"], false);
        assert_eq!(server["problem"], "Port 80 is in use.");
        // An old reason must not stay when a later try worked.
        finish(JobState::Done, Some("Port 80 is in use.")).await;
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(server["problem"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn a_new_key_can_be_trusted() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let id = add(&web, &owner, Some(&team), "203.0.113.7").await;
        let line = format!("POST /servers/{id}/trust-new-key");
        let body = json!({ "fingerprint": "SHA256:FN1POMN0iIukYnqqF0RxL9mrDkhDJVxOkzgWxN+2eoc" });
        web.call(&member, &line, body.clone()).await.fails(403, "forbidden");
        web.call(&owner, &line, body.clone()).await.is(200);
        let local = format!("POST /servers/{LOCAL_SERVER}/trust-new-key");
        web.call(&owner, &local, body).await.fails(409, "conflict");
    })
    .await;
}

/// Everyone may put apps on a shared server, so they see it, but not how to reach it.
#[tokio::test]
async fn other_teams_see_only_the_name_of_a_shared_server() {
    both(|db| async move {
        let (web, first) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&first.owner).await, web.session(&other.owner).await);
        let shared = add(&web, &owner, None, "203.0.113.7").await;
        let private = add(&web, &owner, Some(&first), "203.0.113.8").await;

        let list = web.call(&stranger, "GET /servers", Value::Null).await.is(200);
        let ids: Vec<_> = list["items"].as_array().unwrap().iter().map(|one| &one["id"]).collect();
        assert_eq!(ids.len(), 2, "{list}");
        assert!(ids.contains(&&json!(LOCAL_SERVER)) && ids.contains(&&json!(shared)));
        assert!(!list.to_string().contains("203.0.113"), "{list}");

        let one = format!("GET /servers/{shared}");
        let seen = web.call(&stranger, &one, Value::Null).await.is(200);
        assert_eq!(seen["name"], "Second");
        for hidden in ["host", "port", "username", "public_key", "fingerprint", "problem"] {
            assert_eq!(seen[hidden], Value::Null, "{hidden}");
        }
        let seen = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!(seen["host"], "203.0.113.7");

        for line in ["GET", "DELETE", "PATCH"] {
            let body = if line == "PATCH" { json!({ "name": "Mine" }) } else { Value::Null };
            let call = async |id: &str| {
                web.call(&stranger, &format!("{line} /servers/{id}"), body.clone()).await
            };
            let (real, fake) = (call(&private).await, call("srv_none").await);
            assert_eq!((real.status, real.text), (404, fake.text), "{line}");
            let shared = call(&shared).await;
            assert!(line == "GET" || shared.status >= 400, "{line}");
        }
        let new = json!({ "name": "Mine", "host": "203.0.113.9" });
        assert!(web.call(&stranger, "POST /servers", new).await.status >= 400);
    })
    .await;
}
