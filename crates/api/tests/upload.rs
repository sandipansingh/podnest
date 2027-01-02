//! Files from a computer, as `podnest up` sends them.

mod common;

use std::path::PathBuf;

use axum::body::Body;
use common::{Reply, Web, request};
use podnest_actions::{
    areas::deploys::{LARGEST_UPLOAD, uploads},
    testing::Team,
};
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    entities::api_keys,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

async fn app(web: &Web, owner: &str, team: &Team, source: Value) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "app", "name": "Web", "source": source,
    });
    web.call(owner, "POST /services", new).await.is(200)["id"].as_str().unwrap().to_owned()
}

/// `web` looks only at the start. `engine` unpacks it.
fn gzip(text: &str) -> Vec<u8> {
    [&[0x1f, 0x8b], text.as_bytes()].concat()
}

/// A key of the owner with only this permission.
async fn key(web: &Web, team: &Team, permission: &str) -> String {
    let token = guard::new_token("pod_").unwrap();
    let tx = web.cx.db.begin_write().await.unwrap();
    api_keys::Entity::insert(api_keys::ActiveModel {
        id: Set(new_id("key")),
        team_id: Set(team.id.clone()),
        user_id: Set(Some(team.owner.id.clone())),
        name: Set("ai".to_owned()),
        token_hash: Set(guard::hash_token(&token)),
        permissions: Set(Json(json!([permission]))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    token
}

/// `who` is a cookie, or the key of an AI.
async fn send(web: &Web, who: &str, path: &str, body: impl Into<Body>) -> Reply {
    let key = who.starts_with("pod_");
    let mut request = request(if key { "" } else { who }, &format!("POST {path}"), Value::Null);
    let headers = request.headers_mut();
    headers.insert("content-type", "application/gzip".parse().unwrap());
    if key {
        headers.insert("authorization", format!("Bearer {who}").parse().unwrap());
        headers.insert("x-podnest-client", "mcp".parse().unwrap());
    }
    *request.body_mut() = body.into();
    web.send(request).await
}

/// Everything that was saved.
fn saved(web: &Web) -> Vec<PathBuf> {
    let folders = std::fs::read_dir(uploads(web.folder.path())).into_iter().flatten();
    folders
        .flat_map(|folder| std::fs::read_dir(folder.unwrap().path()).unwrap())
        .map(|file| file.unwrap().path())
        .collect()
}

#[tokio::test]
async fn the_files_are_saved_for_the_new_deploy() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = app(&web, &owner, &team, json!({ "kind": "upload" })).await;
        let path = format!("/services/{id}/upload");
        let body = gzip("files");

        let plan = send(&web, &owner, &format!("{path}?plan=true"), body.clone()).await.is(200);
        assert!(plan.to_string().contains("Web"), "{plan}");
        assert!(saved(&web).is_empty());

        let made = send(&web, &owner, &path, body.clone()).await.is(200);
        let deploy = made["id"].as_str().unwrap();
        let file = uploads(web.folder.path()).join(&id).join(format!("{deploy}.tgz"));
        assert_eq!(saved(&web), std::slice::from_ref(&file));
        assert_eq!(std::fs::read(file).unwrap(), body);
        let shown = web.call(&owner, &format!("GET /deploys/{deploy}"), Value::Null).await.is(200);
        assert_eq!((&shown["state"], &shown["trigger"]), (&json!("queued"), &json!("manual")));
        assert_eq!(shown["commit_message"], "Files from a computer");

        let line = format!("POST /services/{id}/deploys");
        let commit = json!({ "commit_sha": "abcdef0123" });
        web.call(&owner, &line, commit).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn nothing_is_kept_of_an_upload_that_is_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = app(&web, &owner, &team, json!({ "kind": "upload" })).await;
        let path = format!("/services/{id}/upload");
        let reader = key(&web, &team, "deploys.read").await;
        let stranger = web.session(&Team::add(&web.cx, "other").await.owner).await;

        send(&web, "", &path, gzip("x")).await.fails(401, "signed_out");
        send(&web, &stranger, &path, gzip("x")).await.fails(404, "not_found");
        send(&web, &reader, &path, gzip("x")).await.fails(403, "forbidden");
        let audit = web.call(&owner, "GET /audit-events", Value::Null).await.is(200);
        assert!(audit.to_string().contains("deploys.upload"), "{audit}");
        for body in [&b""[..], b"\x1f", b"PK a zip file"] {
            send(&web, &owner, &path, body).await.fails(400, "invalid");
        }
        let broken = futures_util::stream::iter([Ok(gzip("x")), Err("the cable was pulled")]);
        send(&web, &owner, &path, Body::from_stream(broken)).await.fails(400, "invalid");
        assert!(saved(&web).is_empty(), "{:?}", saved(&web));

        let git = app(&web, &owner, &team, json!({ "kind": "github", "repo": "a/shop" })).await;
        send(&web, &owner, &format!("/services/{git}/upload"), gzip("x"))
            .await
            .fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_upload_ends_at_the_limit() {
    let folder = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/podnest.db", folder.path().display());
    let db = podnest_db::Db::connect(&url).await.unwrap();
    let (web, team) = Web::with_team(db).await;
    let owner = web.session(&team.owner).await;
    let id = app(&web, &owner, &team, json!({ "kind": "upload" })).await;
    let path = format!("/services/{id}/upload");

    let mut said = request(&owner, &format!("POST {path}"), Value::Null);
    said.headers_mut().insert("content-length", (LARGEST_UPLOAD + 1).into());
    assert!(web.send(said).await.fails(400, "invalid").contains("500 MB"));

    // Without saying it before. It never ends, so it must be stopped.
    let part = [&[0x1f, 0x8b][..], &vec![0; 8 * 1024 * 1024]].concat();
    let part = axum::body::Bytes::from(part);
    let endless = futures_util::stream::repeat_with(move || Ok::<_, String>(part.clone()));
    let reply = send(&web, &owner, &path, Body::from_stream(endless)).await;
    assert!(reply.fails(400, "invalid").contains("500 MB"));
    assert!(saved(&web).is_empty());
}

#[tokio::test]
async fn files_from_an_ai_wait_for_a_person() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = app(&web, &owner, &team, json!({ "kind": "upload" })).await;
        let token = key(&web, &team, "*").await;

        let path = format!("/services/{id}/upload");
        let waiting = send(&web, &token, &path, gzip("from an AI")).await.is(202);
        let list = web.call(&owner, &format!("GET /deploys?service_id={id}"), Value::Null).await;
        assert_eq!(list.is(200)["items"], json!([]));
        // Another upload does not change what is approved.
        send(&web, &token, &path, gzip("something else")).await.is(202);

        let line = format!("POST /plans/{}/approve", waiting["plan_id"].as_str().unwrap());
        web.call(&owner, &line, Value::Null).await.is(200);
        let list = web.call(&owner, &format!("GET /deploys?service_id={id}"), Value::Null).await;
        let deploy = list.is(200)["items"][0]["id"].as_str().unwrap().to_owned();
        let file = uploads(web.folder.path()).join(&id).join(format!("{deploy}.tgz"));
        assert_eq!(std::fs::read(file).unwrap(), gzip("from an AI"));

        // One waits. No more than five may, because each one keeps its files.
        for _ in 0..4 {
            send(&web, &token, &path, gzip("more")).await.is(202);
        }
        let said = send(&web, &token, &path, gzip("more")).await.fails(409, "conflict");
        assert!(said.contains("wait for approval"));
    })
    .await;
}
