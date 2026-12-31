mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};

fn gitlab(team: &Team) -> Value {
    json!({
        "team_id": team.id, "kind": "git", "provider": "gitlab", "name": "Our GitLab",
        "settings": { "url": "https://git.example.com", "token": "secret-token" },
    })
}

#[tokio::test]
async fn a_connection_is_saved_changed_and_deleted_without_showing_its_token() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let done = web.call(&owner, "POST /connections", gitlab(&team)).await.is(200);
        let one = format!("/connections/{}", done["id"].as_str().unwrap());

        let read = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!((&read["provider"], &read["kind"]), (&json!("gitlab"), &json!("git")));
        let settings = json!([
            { "name": "token", "secret": true, "value": null },
            { "name": "url", "secret": false, "value": "https://git.example.com" },
        ]);
        assert_eq!(read["settings"], settings);
        let list = web.call(&owner, "GET /connections", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([read]));

        let edit = json!({ "name": "GitLab", "settings": { "token": "another-token" } });
        web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);
        let move_it = json!({ "settings": { "url": "https://thief.example.com" } });
        web.call(&owner, &format!("PATCH {one}"), move_it).await.fails(400, "invalid");

        let done = web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        web.call(&owner, &format!("GET {one}"), Value::Null).await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let back = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!((&back["name"], &back["settings"]), (&json!("GitLab"), &settings));

        let history = web.call(&owner, "GET /audit-events", Value::Null).await;
        assert!(!history.text.contains("secret-token") && !history.text.contains("another-token"));
    })
    .await;
}

#[tokio::test]
async fn another_team_does_not_learn_that_a_connection_exists() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        let member = web.session(&team.member).await;
        let done = web.call(&owner, "POST /connections", gitlab(&team)).await.is(200);
        let id = done["id"].as_str().unwrap();
        for (line, body) in
            [("GET", Value::Null), ("DELETE", Value::Null), ("PATCH", json!({ "name": "Mine" }))]
        {
            let real =
                web.call(&stranger, &format!("{line} /connections/{id}"), body.clone()).await;
            let fake = web.call(&stranger, &format!("{line} /connections/con_none"), body).await;
            assert_eq!((real.status, &real.text), (404, &fake.text), "{line}");
        }
        let list = web.call(&stranger, "GET /connections", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        web.call(&stranger, "POST /connections", gitlab(&team)).await.fails(404, "not_found");
        web.call(&member, "POST /connections", gitlab(&team)).await.fails(403, "forbidden");
        let line = format!("DELETE /connections/{id}");
        web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn a_wrong_token_is_not_repeated() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let mut new = gitlab(&team);
        new["settings"]["token"] = json!(["secret-token"]);
        let answer = web.call(&owner, "POST /connections", new).await;
        assert!(!answer.text.contains("secret-token"), "{}", answer.text);
        answer.fails(400, "invalid");
        let mut new = gitlab(&team);
        new["settings"]["url"] = json!("not an address");
        let answer = web.call(&owner, "POST /connections", new).await;
        assert!(!answer.text.contains("secret-token"), "{}", answer.text);
        answer.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn providers_say_what_they_need() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let member = web.session(&team.member).await;
        web.call("", "GET /providers", Value::Null).await.fails(401, "signed_out");
        let all = web.call(&member, "GET /providers", Value::Null).await.is(200);
        let all = all["items"].as_array().unwrap();
        let hetzner = all.iter().find(|one| one["id"] == "hetzner").unwrap();
        assert_eq!((&hetzner["kind"], &hetzner["experimental"]), (&json!("clouds"), &json!(true)));
        let field = &hetzner["fields"][0];
        assert_eq!((&field["id"], &field["secret"]), (&json!("api_token"), &json!(true)));
    })
    .await;
}
