//! A sample export of Dokploy moves over.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    entities::{api_keys, audit_events, projects, services, sources},
    sea_orm::{ActiveValue::Set, EntityTrait, PaginatorTrait},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

const SAMPLE: &str = include_str!("../src/routes/imports/dokploy/sample.dokploy");

fn sample(team: &Team) -> Value {
    json!({ "team_id": team.id, "export": SAMPLE, "passphrase": "corner shop sample" })
}

fn item<'a>(items: &'a Value, environment: &str, name: &str) -> &'a Value {
    let fits = |item: &&Value| item["environment"] == environment && item["name"] == name;
    items.as_array().unwrap().iter().find(fits).unwrap_or_else(|| panic!("no {name}: {items}"))
}

#[tokio::test]
async fn a_dokploy_export_moves_over_and_can_be_undone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;

        let plan = "POST /imports/dokploy?plan=true";
        let shown = web.call(&owner, plan, sample(&team)).await.is(200);
        assert_eq!(projects::Entity::find().count(db.read()).await.unwrap(), 0);
        let shown = &shown["change"]["after"]["items"];

        let done = web.call(&owner, "POST /imports/dokploy", sample(&team)).await.is(200);
        let one = format!("GET /imports/{}", done["id"].as_str().unwrap());
        let import = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!((&import["state"], &import["from"]), (&json!("done"), &json!("Dokploy")));
        let items = &import["items"];
        assert_eq!(items.as_array().unwrap().len(), shown.as_array().unwrap().len());
        for (item, shown) in items.as_array().unwrap().iter().zip(shown.as_array().unwrap()) {
            for field in ["name", "state", "address", "notes", "env_vars"] {
                assert_eq!(item[field], shown[field], "{item}");
            }
        }

        let made = item(items, "production", "Web");
        assert_eq!((&made["kind"], &made["state"]), (&json!("app"), &json!("new")));
        assert_eq!(made["env_vars"].as_array().unwrap().len(), 6);
        assert_eq!(item(items, "production", "Shop DB")["state"], "new");
        assert_eq!(item(items, "production", "Cache")["state"], "new");
        assert_eq!(item(items, "staging", "Web")["state"], "new");
        let stack = item(items, "production", "Analytics");
        assert_eq!((&stack["kind"], &stack["state"]), (&json!("compose"), &json!("new")));
        assert_eq!(stack["env_vars"], json!(["KEY"]));
        let rows = services::Entity::find().all(db.read()).await.unwrap();
        let web_row = rows.iter().find(|row| row.slug == made["address"]).unwrap();
        assert_eq!(web_row.settings.0["port"], 3000);
        assert_eq!(web_row.settings.0["memory_mb"], 1024);
        assert_eq!(sources::Entity::find().count(db.read()).await.unwrap(), 5);

        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let list = web.call(&owner, "GET /projects", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        let import = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!(import["state"], "undone");
        assert_eq!(&import["items"], items);
    })
    .await;
}

#[tokio::test]
async fn no_answer_and_no_record_holds_a_secret() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let shown = web.call(&owner, "POST /imports/dokploy?plan=true", sample(&team)).await;
        let done = web.call(&owner, "POST /imports/dokploy", sample(&team)).await;
        let line = format!("GET /imports/{}", done.json()["id"].as_str().unwrap());
        let read = web.call(&owner, &line, Value::Null).await;
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        for text in [shown.text, done.text, read.text, format!("{events:?}")] {
            // Every secret of the sample has this word in it.
            assert!(!text.contains("invented") && !text.contains("corner shop sample"), "{text}");
        }
    })
    .await;
}

#[tokio::test]
async fn it_says_what_is_wrong_with_a_file() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        for (field, value) in [
            ("passphrase", json!("not the right one")),
            ("export", json!("hello")),
            ("export", json!({ "format": "other" })),
        ] {
            let mut body = sample(&team);
            body[field] = value;
            let answer = web.call(&owner, "POST /imports/dokploy", body).await.is(400);
            assert_eq!(answer["error"]["field"], field, "{answer}");
        }
        assert_eq!(projects::Entity::find().count(db.read()).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn only_people_who_may_create_projects_can_import() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let stranger = web.session(&other.admin).await;
        // The check comes before the file is opened.
        let mut wrong = sample(&team);
        wrong["passphrase"] = "wrong".into();
        web.call(&stranger, "POST /imports/dokploy", wrong.clone()).await.fails(404, "not_found");
        web.call("", "POST /imports/dokploy", wrong).await.fails(401, "signed_out");

        let done = web.call(&owner, "POST /imports/dokploy", sample(&team)).await.is(200);
        let line = format!("GET /imports/{}", done["id"].as_str().unwrap());
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        web.call(&owner, "GET /imports/imp_none", Value::Null).await.fails(404, "not_found");
    })
    .await;
}

async fn new_key(web: &Web, team: &Team) -> String {
    let token = guard::new_token("pod_").unwrap();
    let tx = web.cx.db.begin_write().await.unwrap();
    api_keys::Entity::insert(api_keys::ActiveModel {
        id: Set(new_id("key")),
        team_id: Set(team.id.clone()),
        user_id: Set(Some(team.owner.id.clone())),
        name: Set("test".to_owned()),
        token_hash: Set(guard::hash_token(&token)),
        permissions: Set(Json(json!(["*"]))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    token
}

#[tokio::test]
async fn an_ai_waits_and_the_import_says_what_became_of_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let token = new_key(&web, &team).await;
        let mut request = common::request("", "POST /imports/dokploy", sample(&team));
        let headers = request.headers_mut();
        headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        headers.insert("x-podnest-client", "mcp".parse().unwrap());
        let waiting = web.send(request).await.is(202);
        assert_eq!(projects::Entity::find().count(db.read()).await.unwrap(), 0);

        let event = audit_events::Entity::find().all(db.read()).await.unwrap().pop().unwrap();
        let one = format!("GET /imports/{}", event.target_id.unwrap());
        assert_eq!(web.call(&owner, &one, Value::Null).await.is(200)["state"], "waiting");
        let reject = format!("POST /plans/{}/reject", waiting["plan_id"].as_str().unwrap());
        assert!(web.call(&owner, &reject, Value::Null).await.status < 300);
        assert_eq!(web.call(&owner, &one, Value::Null).await.is(200)["state"], "rejected");
    })
    .await;
}
