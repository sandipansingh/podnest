//! Messages of Git hosts, and what a connection can see. Whole pushes are tested in
//! `crates/engine/tests/git.rs`.

mod common;

use std::{net::UdpSocket, sync::LazyLock};

use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rsa::KeySize,
    signature::RsaKeyPair,
};
use axum::{body::Body, http::Request};
use base64::{Engine, prelude::BASE64_STANDARD};
use common::{Reply, Web};
use hmac::{Hmac, KeyInit, Mac};
use podnest_actions::{
    Actor,
    areas::{connections::read_settings, git::renames, repo_ids},
    testing::Team,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{audit_events, connections, environments, jobs, sources},
    kinds::{ConnectionKind, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
};
use serde_json::{Value, json};
use sha2::Sha256;
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

const COMMIT: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";

static KEY: LazyLock<String> = LazyLock::new(|| {
    let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = AsDer::<Pkcs8V1Der>::as_der(&key).unwrap();
    let text = BASE64_STANDARD.encode(der.as_ref());
    format!("-----BEGIN PRIVATE KEY-----\n{text}\n-----END PRIVATE KEY-----\n")
});

/// Saves a connection without the action, because that refuses the address of this machine.
async fn connect(web: &Web, team: &Team, provider: &str, settings: Value) -> String {
    connect_as(web, team, ConnectionKind::Git, provider, settings).await
}

async fn connect_as(
    web: &Web,
    team: &Team,
    kind: ConnectionKind,
    provider: &str,
    settings: Value,
) -> String {
    podnest_integrations::network::allow_this_machine();
    let id = new_id("con");
    let place = format!("connections:{id}");
    let sealed = web.cx.secrets.seal(settings.to_string().as_bytes(), &place).unwrap();
    let row = connections::ActiveModel {
        id: Set(id.clone()),
        team_id: Set(team.id.clone()),
        kind: Set(kind),
        provider: Set(provider.into()),
        name: Set(provider.into()),
        settings_sealed: Set(sealed.into()),
        status: Set("unchecked".into()),
    };
    let tx = web.cx.db.begin_write().await.unwrap();
    connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn github(web: &Web, team: &Team, app: &str, secret: &str) -> String {
    let settings = json!({ "app_id": app, "private_key": *KEY, "hook_secret": secret });
    connect(web, team, "github", settings).await
}

/// An app that follows `main` of `acme/shop`.
async fn follow(web: &Web, team: &Team, connection: Option<&str>) -> String {
    follow_as(web, team, "github", connection).await
}

async fn follow_as(web: &Web, team: &Team, kind: &str, connection: Option<&str>) -> String {
    let owner = web.session(&team.owner).await;
    let project = web.new_project(&owner, team, "Shop").await;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project))
        .one(web.cx.db.read())
        .await
        .unwrap()
        .unwrap()
        .id;
    let source = json!({
        "kind": kind, "connection_id": connection, "repo": "acme/shop", "branch": "main",
    });
    let new = json!({
        "environment_id": environment, "kind": "app", "name": "Shop", "source": source,
    });
    let done = web.call(&owner, "POST /services", new).await.is(200);
    done["id"].as_str().unwrap().to_owned()
}

fn push(repo: &str, branch: &str) -> String {
    json!({
        "ref": format!("refs/heads/{branch}"), "after": COMMIT,
        "repository": { "full_name": repo },
        "head_commit": { "id": COMMIT, "message": "a change\n\nand why" },
    })
    .to_string()
}

fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

async fn deliver(web: &Web, app: &str, secret: &str, body: String) -> Reply {
    let request = Request::post("/api/v1/hooks/github")
        .header("x-github-event", "push")
        .header("x-github-hook-installation-target-id", app)
        .header("x-hub-signature-256", sign(secret, body.as_bytes()));
    web.send(request.body(Body::from(body)).unwrap()).await
}

async fn waiting(web: &Web) -> Vec<Value> {
    let rows = jobs::Entity::find().all(web.cx.db.read()).await.unwrap();
    rows.into_iter().map(|row| row.payload.0).filter(|p| p["handler"] == "git.push").collect()
}

#[tokio::test]
async fn a_signed_push_waits_for_engine_once() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let connection = github(&web, &team, "4711", "s3cret").await;
        let service = follow(&web, &team, Some(&connection)).await;
        for _ in 0..2 {
            // GitHub itself does not care about upper and lower case.
            let answer = deliver(&web, "4711", "s3cret", push("Acme/Shop", "main")).await;
            assert_eq!(answer.is(200), json!({ "accepted": true }));
        }
        let job = json!({
            "handler": "git.push", "service_id": service, "branch": "main", "commit": COMMIT,
            "message": "a change", "tries": 0,
        });
        let open: Vec<_> = jobs::Entity::find()
            .filter(jobs::Column::State.eq(podnest_db::kinds::JobState::Waiting))
            .all(web.cx.db.read())
            .await
            .unwrap();
        let open: Vec<_> = open.into_iter().map(|row| row.payload.0).collect();
        assert_eq!(open, [job]);
        let history = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("git.push"))
            .all(web.cx.db.read())
            .await
            .unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].team_id.as_deref(), Some(&*team.id));

        for (repo, branch) in [("acme/shop", "next"), ("acme/other", "main")] {
            let answer = deliver(&web, "4711", "s3cret", push(repo, branch)).await;
            assert_eq!(answer.is(200), json!({ "accepted": false }), "{repo} {branch}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_renamed_repository_goes_on_deploying() {
    podnest_integrations::network::allow_this_machine();
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let host = MockServer::start().await;
        let settings = json!({ "url": host.uri(), "token": "x", "hook_secret": "s3cret" });
        let connection = connect(&web, &team, "gitea", settings).await;
        let app = follow_as(&web, &team, "git", Some(&connection)).await;
        let named = async |id: u64, name: &str| {
            let answer = ResponseTemplate::new(200).set_body_json(json!({ "full_name": name }));
            let at = path(format!("/api/v1/repositories/{id}"));
            Mock::given(at).respond_with(answer).mount(&host).await;
        };
        let send = async |id: u64, name: &str| {
            let mut body: Value = serde_json::from_str(&push(name, "main")).unwrap();
            body["repository"]["id"] = json!(id);
            let body = body.to_string();
            let request = Request::post(format!("/api/v1/hooks/git/{connection}"))
                .header("x-gitea-event", "push")
                .header("x-gitea-signature", &sign("s3cret", body.as_bytes())[7..]);
            let answer = web.send(request.body(Body::from(body)).unwrap()).await.is(200);
            answer["accepted"] == true
        };
        let repo = async || {
            let source = sources::Entity::find().filter(sources::Column::ServiceId.eq(&app));
            source.one(web.cx.db.read()).await.unwrap().unwrap().repo.unwrap()
        };
        named(42, "acme/shop").await;
        assert!(send(42, "acme/shop").await);
        // The host does not say so.
        assert!(!send(42, "evil/shop").await);
        host.reset().await;
        assert!(!send(42, "evil/shop").await);
        assert_eq!(repo().await, "acme/shop");

        named(42, "acme/store").await;
        assert!(!send(42, "evil/shop").await);
        assert_eq!(repo().await, "acme/shop");
        assert!(send(42, "acme/store").await);
        assert_eq!(repo().await, "acme/store");

        // Neither can a message prepare a later one for a repository of somebody else.
        named(7, "evil/shop").await;
        assert!(send(7, "acme/store").await);
        assert!(!send(7, "evil/shop").await);
        assert_eq!(repo().await, "acme/store");
        // And no name that would be refused in the settings of an app.
        host.reset().await;
        named(42, "-x/shop").await;
        assert!(!send(42, "-x/shop").await);
        assert_eq!(repo().await, "acme/store");
    })
    .await;
}

#[tokio::test]
async fn a_new_name_reaches_every_app_of_the_team_and_can_be_undone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let connection = github(&web, &team, "4711", "s3cret").await;
        let private = follow(&web, &team, Some(&connection)).await;
        // A public one, which needs no connection, and one of another team.
        let public = follow(&web, &team, None).await;
        let others = Team::add(&web.cx, "Others").await;
        let foreign = follow(&web, &others, None).await;
        let row = connections::Entity::find_by_id(&connection).one(web.cx.db.read()).await;
        let row = row.unwrap().unwrap();
        let seen = async |number: &str, name: &str| {
            let ask = async || Some(name.to_owned());
            renames::seen(&web.cx, &Actor::system("git"), &row, number, name, ask).await.unwrap();
        };
        let repo = async |service: &str| {
            let source = sources::Entity::find().filter(sources::Column::ServiceId.eq(service));
            source.one(web.cx.db.read()).await.unwrap().unwrap().repo.unwrap()
        };
        // Nothing is known about it yet, so this could be any other repository.
        seen("42", "acme/store").await;
        seen("42", "acme/shop").await;
        assert_eq!(repo(&private).await, "acme/shop");

        seen("42", "acme/store").await;
        for service in [&private, &public] {
            assert_eq!(repo(service).await, "acme/store");
        }
        assert_eq!(repo(&foreign).await, "acme/shop");
        let event = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("git.follow_rename"))
            .one(web.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.team_id.as_deref(), Some(&*team.id));

        // Another repository that now has the old name is none of theirs, and neither is a stranger.
        seen("43", "acme/shop").await;
        seen("44", "acme/other").await;
        assert_eq!(repo(&private).await, "acme/store");

        let owner = web.session(&team.owner).await;
        let path = format!("POST /audit-events/{}/undo", event.id);
        web.call(&owner, &path, json!({})).await.is(200);
        assert_eq!(repo(&private).await, "acme/shop");
    })
    .await;
}

#[tokio::test]
async fn only_the_repository_that_an_app_came_from_takes_it_to_a_new_name() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let connection = github(&web, &team, "4711", "s3cret").await;
        let app = follow(&web, &team, Some(&connection)).await;
        let id = async |repo: &str| {
            repo_ids::of(web.cx.db.read(), &app, &connection, repo).await.unwrap()
        };
        repo_ids::remember(&web.cx, &app, &connection, "acme/shop", "42").await.unwrap();
        let row = connections::Entity::find_by_id(&connection).one(web.cx.db.read()).await;
        let row = row.unwrap().unwrap();
        let seen = async |number: &str, name: &str| {
            let ask = async || Some(name.to_owned());
            renames::seen(&web.cx, &Actor::system("git"), &row, number, name, ask).await.unwrap();
        };
        let repo = async || {
            let source = sources::Entity::find().filter(sources::Column::ServiceId.eq(&app));
            source.one(web.cx.db.read()).await.unwrap().unwrap().repo.unwrap()
        };
        // Another one has the name now, and then gets a new one.
        seen("7", "acme/shop").await;
        seen("7", "evil/shop").await;
        assert_eq!(repo().await, "acme/shop");

        seen("42", "acme/shop").await;
        seen("42", "acme/store").await;
        assert_eq!(repo().await, "acme/store");
        assert_eq!(id("acme/store").await.as_deref(), Some("42"));
        assert_eq!(id("acme/shop").await, None);

        let event = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("git.follow_rename"))
            .one(web.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let owner = web.session(&team.owner).await;
        let path = format!("POST /audit-events/{}/undo", event.id);
        web.call(&owner, &path, json!({})).await.is(200);
        assert_eq!(repo().await, "acme/shop");
        assert_eq!(id("acme/shop").await.as_deref(), Some("42"));
    })
    .await;
}

#[tokio::test]
async fn a_message_that_is_not_signed_right_is_refused_the_same_way() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let connection = github(&web, &team, "4711", "s3cret").await;
        follow(&web, &team, Some(&connection)).await;
        let no_secret = json!({ "app_id": "4712", "private_key": *KEY });
        connect(&web, &team, "github", no_secret).await;
        let good = push("acme/shop", "main");

        let mut answers = vec![
            deliver(&web, "4711", "a guess", good.clone()).await,
            deliver(&web, "4711", "", good.clone()).await,
            // An app that nobody connected, and one without a hook secret.
            deliver(&web, "9999", "s3cret", good.clone()).await,
            deliver(&web, "4712", "", good.clone()).await,
        ];
        let hooks = ["/hooks/github", "/hooks/git/con_none", &format!("/hooks/git/{connection}")];
        for hook in hooks {
            let request = Request::post(format!("/api/v1{hook}")).header("x-github-event", "push");
            answers.push(web.send(request.body(Body::from(good.clone())).unwrap()).await);
        }
        // Signed, but for another text.
        let request = Request::post("/api/v1/hooks/github")
            .header("x-github-event", "push")
            .header("x-github-hook-installation-target-id", "4711")
            .header("x-hub-signature-256", sign("s3cret", b"{}"));
        answers.push(web.send(request.body(Body::from(good)).unwrap()).await);
        let first = answers[0].text.clone();
        for answer in answers {
            assert_eq!(answer.text, first);
            answer.fails(400, "invalid");
        }
        assert!(waiting(&web).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_message_that_is_too_large_is_not_read() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        github(&web, &team, "4711", "s3cret").await;
        let message = deliver(&web, "4711", "s3cret", " ".repeat(10 * 1024 * 1024 + 1)).await;
        assert!(message.fails(400, "invalid").contains("larger than 10 MB"));
    })
    .await;
}

#[tokio::test]
async fn a_push_only_reaches_the_team_of_its_connection() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        github(&web, &team, "4711", "s3cret").await;
        // A public repository needs no connection.
        let mine = follow(&web, &team, None).await;
        let theirs = follow(&web, &other, None).await;
        let answer = deliver(&web, "4711", "s3cret", push("acme/shop", "main")).await;
        assert_eq!(answer.is(200), json!({ "accepted": true }));
        let jobs = waiting(&web).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["service_id"], json!(mine));
        assert_ne!(jobs[0]["service_id"], json!(theirs));

        // Someone knows the number of the app, but their secret is another one.
        github(&web, &other, "4711", "of the others").await;
        deliver(&web, "4711", "of the others", push("acme/shop", "main")).await.is(200);
        let reached: Vec<_> =
            waiting(&web).await.into_iter().map(|job| job["service_id"].clone()).collect();
        assert_eq!(reached.iter().filter(|id| **id == json!(mine)).count(), 1, "{reached:?}");
        assert_eq!(reached.iter().filter(|id| **id == json!(theirs)).count(), 1, "{reached:?}");
    })
    .await;
}

/// Another repository has the same name there.
#[tokio::test]
async fn a_github_of_their_own_says_nothing_about_public_repositories() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let settings = json!({
            "url": "https://github.example.com", "app_id": "4711", "private_key": *KEY,
            "hook_secret": "s3cret",
        });
        let own = connect(&web, &team, "github", settings).await;
        follow(&web, &team, None).await;
        let there = follow(&web, &team, Some(&own)).await;
        deliver(&web, "4711", "s3cret", push("acme/shop", "main")).await.is(200);
        let jobs = waiting(&web).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["service_id"], json!(there));
    })
    .await;
}

#[tokio::test]
async fn a_service_that_follows_tags_or_is_in_the_bin_is_left_alone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let connection = github(&web, &team, "4711", "s3cret").await;
        let tags = follow(&web, &team, Some(&connection)).await;
        let row = sources::Entity::find().filter(sources::Column::ServiceId.eq(&tags));
        let mut row = row.one(web.cx.db.read()).await.unwrap().unwrap().into_active_model();
        row.tag_pattern = Set(Some("v*".into()));
        let tx = web.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let deleted = follow(&web, &team, Some(&connection)).await;
        let owner = web.session(&team.owner).await;
        web.call(&owner, &format!("DELETE /services/{deleted}"), Value::Null).await.is(200);
        let answer = deliver(&web, "4711", "s3cret", push("acme/shop", "main")).await;
        assert_eq!(answer.is(200), json!({ "accepted": false }));
        assert!(waiting(&web).await.is_empty());
    })
    .await;
}

/// The status of a connection, and when its host last sent a message.
async fn state_of_connection(web: &Web, cookie: &str, id: &str) -> (Value, Option<i64>) {
    let shown = web.call(cookie, &format!("GET /connections/{id}"), Value::Null).await.is(200);
    let list = web.call(cookie, "GET /connections", Value::Null).await.is(200);
    let of_list = list["items"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap();
    assert_eq!(*of_list, shown);
    (shown["status"].clone(), shown["last_message_at"].as_i64())
}

#[tokio::test]
async fn a_connection_shows_when_its_host_last_sent_a_message() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let connection = github(&web, &team, "4711", "s3cret").await;
        let other = github(&web, &team, "4712", "s3cret").await;
        let owner = web.session(&team.owner).await;
        assert_eq!(
            state_of_connection(&web, &owner, &connection).await,
            (json!("unchecked"), None)
        );

        // Anyone can send a message that is signed wrong.
        deliver(&web, "4711", "wrong", push("acme/shop", "main")).await;
        assert_eq!(
            state_of_connection(&web, &owner, &connection).await,
            (json!("unchecked"), None)
        );

        // No app follows this repository, but the message did arrive.
        let before = web.cx.clock.now_ms();
        deliver(&web, "4711", "s3cret", push("acme/shop", "main")).await.is(200);
        let (status, at) = state_of_connection(&web, &owner, &connection).await;
        assert_eq!(status, "ok");
        assert!((before..=web.cx.clock.now_ms()).contains(&at.unwrap()));
        assert_eq!(state_of_connection(&web, &owner, &other).await, (json!("unchecked"), None));
    })
    .await;
}

#[tokio::test]
async fn a_connection_says_whether_its_host_accepts_it() {
    podnest_integrations::network::allow_this_machine();
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let host = MockServer::start().await;
        let settings = json!({ "url": host.uri(), "token": "hunter2" });
        let id = connect(&web, &team, "gitlab", settings).await;
        let owner = web.session(&team.owner).await;
        let repos = format!("GET /connections/{id}/repos");
        // A host that is away for a while says nothing about the token.
        for (code, status) in
            [(503, "unchecked"), (200, "ok"), (401, "failing"), (503, "failing"), (200, "ok")]
        {
            host.reset().await;
            let answer = ResponseTemplate::new(code).set_body_json(json!([]));
            Mock::given(method("GET")).respond_with(answer).mount(&host).await;
            web.call(&owner, &repos, Value::Null).await;
            assert_eq!(
                state_of_connection(&web, &owner, &id).await,
                (json!(status), None),
                "{code}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn a_connection_can_be_tried() {
    podnest_integrations::network::allow_this_machine();
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let host = MockServer::start().await;
        let owner = web.session(&team.owner).await;
        let settings = json!({ "url": host.uri(), "token": "hunter2" });
        let id = connect(&web, &team, "gitlab", settings).await;
        let test = format!("GET /connections/{id}/test");
        for (code, ok, status) in [(200, true, "ok"), (401, false, "failing")] {
            host.reset().await;
            let answer = ResponseTemplate::new(code).set_body_json(json!([]));
            Mock::given(method("GET")).respond_with(answer).mount(&host).await;
            let tested = web.call(&owner, &test, Value::Null).await.is(200);
            assert_eq!(tested["ok"], ok);
            assert_eq!(tested["problem"].as_str().is_some(), !ok, "{tested}");
            assert!(!tested.to_string().contains("hunter2"), "{tested}");
            assert_eq!(state_of_connection(&web, &owner, &id).await.0, json!(status));
        }
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &test, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_registry_lists_the_versions_of_an_image() {
    podnest_integrations::network::allow_this_machine();
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let host = MockServer::start().await;
        let owner = web.session(&team.owner).await;
        let (address, name) = (host.address().to_string(), "dana");
        let settings = json!({ "address": address, "username": name, "password": "hunter2" });
        let id = connect_as(&web, &team, ConnectionKind::Registry, "plain", settings).await;
        let ask = ResponseTemplate::new(401).insert_header("www-authenticate", "Basic realm=x");
        let good = || header("authorization", "Basic ZGFuYTpodW50ZXIy");
        Mock::given(path("/v2/acme/shop/tags/list"))
            .and(good())
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "tags": ["1.9", "1.10"] })),
            )
            .mount(&host)
            .await;
        Mock::given(path("/v2/"))
            .and(good())
            .respond_with(ResponseTemplate::new(200))
            .mount(&host)
            .await;
        Mock::given(method("GET")).respond_with(ask).mount(&host).await;
        let tags = format!("GET /connections/{id}/image-tags?image={address}/acme/shop:1.9");
        let found = web.call(&owner, &tags, Value::Null).await.is(200);
        assert_eq!(found, json!({ "tags": ["1.10", "1.9"] }));
        let tags = format!("GET /connections/{id}/image-tags?image=ghcr.io/acme/shop");
        web.call(&owner, &tags, Value::Null).await.fails(400, "invalid");
        let tested =
            web.call(&owner, &format!("GET /connections/{id}/test"), Value::Null).await.is(200);
        assert_eq!(tested["ok"], true, "{tested}");
    })
    .await;
}

#[tokio::test]
async fn a_connection_shows_its_repositories_and_branches() {
    podnest_integrations::network::allow_this_machine();
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let host = MockServer::start().await;
        let branches = "/api/v4/projects/acme%2Fshop/repository/branches";
        for (address, answer) in [
            (
                "/api/v4/projects",
                json!([
                    { "path_with_namespace": "acme/Zoo", "default_branch": null },
                    { "path_with_namespace": "acme/shop", "default_branch": "main" },
                ]),
            ),
            (branches, json!([{ "name": "main", "commit": { "id": COMMIT } }])),
        ] {
            Mock::given(method("GET"))
                .and(path(address))
                .and(header("private-token", "hunter2"))
                .respond_with(ResponseTemplate::new(200).set_body_json(answer))
                .mount(&host)
                .await;
        }
        let settings = json!({ "url": host.uri(), "token": "hunter2" });
        let id = connect(&web, &team, "gitlab", settings).await;
        let owner = web.session(&team.owner).await;
        let repos = format!("GET /connections/{id}/repos");
        let list = web.call(&owner, &repos, Value::Null).await.is(200);
        let all = json!([
            { "name": "acme/shop", "default_branch": "main" },
            { "name": "acme/Zoo", "default_branch": null },
        ]);
        assert_eq!(list["items"], all);
        let branches = format!("GET /connections/{id}/branches?repo=acme%2Fshop");
        let list = web.call(&owner, &branches, Value::Null).await.is(200);
        assert_eq!(list["items"], json!([{ "name": "main", "commit_sha": COMMIT }]));

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        for line in [&repos, &branches] {
            web.call(&stranger, line, Value::Null).await.fails(404, "not_found");
            web.call("", line, Value::Null).await.fails(401, "signed_out");
        }
    })
    .await;
}

#[tokio::test]
async fn a_list_from_a_host_has_an_end() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let host = MockServer::start().await;
        // Every page is full and large, so this list never ends by itself.
        let item = json!({ "full_name": "acme/shop", "name": "main", "commit": { "id": COMMIT },
            "default_branch": "main", "empty": false, "description": "x".repeat(80_000) });
        let page = ResponseTemplate::new(200).set_body_json(vec![item; 100]);
        Mock::given(path("/api/v1/user/repos")).respond_with(page.clone()).mount(&host).await;
        let branches = "/api/v1/repos/acme/shop/branches";
        Mock::given(path(branches)).respond_with(page).mount(&host).await;
        let settings = json!({ "url": host.uri(), "token": "t0ken" });
        let id = connect(&web, &team, "gitea", settings).await;
        let owner = web.session(&team.owner).await;
        for (place, what) in
            [("/api/v1/user/repos", "repos"), (branches, "branches?repo=acme%2Fshop")]
        {
            let line = format!("GET /connections/{id}/{what}");
            let refused = web.call(&owner, &line, Value::Null).await.fails(409, "conflict");
            assert!(refused.contains("too long"), "{refused}");
            let asked = host.received_requests().await.unwrap();
            let pages = asked.iter().filter(|asked| asked.url.path() == place).count();
            assert!((2..=9).contains(&pages), "{pages} pages of 8 MB");
        }
    })
    .await;
}

#[tokio::test]
async fn a_slow_host_is_asked_twice_at_once_for_a_team() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let host = MockServer::start().await;
        let slow = ResponseTemplate::new(200)
            .set_body_json(json!([]))
            .set_delay(std::time::Duration::from_secs(20));
        Mock::given(method("GET")).respond_with(slow).mount(&host).await;
        let settings = json!({ "url": host.uri(), "token": "t0ken" });
        let id = connect(&web, &team, "gitea", settings).await;
        let owner = web.session(&team.owner).await;
        let repos = format!("GET /connections/{id}/repos");
        let branches = format!("GET /connections/{id}/branches?repo=acme%2Fshop");
        let waiting = async {
            tokio::join!(
                web.call(&owner, &repos, Value::Null),
                web.call(&owner, &branches, Value::Null)
            )
        };
        let more = async {
            while host.received_requests().await.unwrap().len() < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            for line in [&repos, &branches] {
                web.call(&owner, line, Value::Null).await.fails(429, "too_many");
            }
        };
        tokio::select! {
            _ = waiting => panic!("the host is slow"),
            () = more => {}
        }
    })
    .await;
}

/// A message from this address, passed on by Caddy.
fn message(app: &str, from: &str, body: Body) -> Request<Body> {
    let mut request = Request::post("/api/v1/hooks/github")
        .header("x-github-event", "push")
        .header("x-github-hook-installation-target-id", app)
        .header("x-forwarded-for", from)
        .body(body)
        .unwrap();
    let caddy: std::net::SocketAddr = "10.0.0.2:4000".parse().unwrap();
    request.extensions_mut().insert(axum::extract::ConnectInfo(caddy));
    request
}

/// Sends this much, and then nothing more without ending.
fn stuck(bytes: usize) -> Body {
    use futures_util::{StreamExt, stream};
    let start = stream::iter((bytes > 0).then(|| Ok::<_, std::io::Error>(vec![b' '; bytes])));
    Body::from_stream(start.chain(stream::pending()))
}

#[tokio::test]
async fn slow_strangers_do_not_block_a_push() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        // The room for messages is shared by all tests here, so this app has its own number.
        let app = new_id("app");
        let connection = github(&web, &team, &app, "s3cret").await;
        follow(&web, &team, Some(&connection)).await;
        let mut strangers = tokio::task::JoinSet::new();
        for number in 0..20 {
            // Many that send nothing, and one with as much as it can.
            let body = if number < 10 { stuck(0) } else { stuck(9 << 20) };
            let from =
                if number < 10 { format!("203.0.113.{number}") } else { "198.51.100.7".into() };
            let (web, request) = (web.router.clone(), message(&app, &from, body));
            strangers.spawn(async move { tower::ServiceExt::oneshot(web, request).await });
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let start = std::time::Instant::now();
        deliver(&web, &app, "s3cret", push("acme/shop", "main")).await.is(200);
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "{:?}", start.elapsed());
        strangers.abort_all();
    })
    .await;
}

#[tokio::test]
async fn a_large_message_does_not_tell_which_apps_exist() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        github(&web, &team, "4711", "s3cret").await;
        let mut answers = Vec::new();
        for (number, app) in ["4711", "9999"].into_iter().enumerate() {
            for body in [Body::from(vec![b' '; (10 << 20) + 1]), Body::from("{}")] {
                answers.push(web.send(message(app, &format!("192.0.2.{number}"), body)).await);
            }
        }
        for answer in &answers {
            assert_eq!((answer.status, &answer.text), (400, &answers[0].text));
        }
    })
    .await;
}

/// The part of the address that comes back from GitHub.
async fn start(web: &Web, cookie: &str, team: &Team) -> (Url, Value) {
    let line = format!("GET /git/github/new?team_id={}&organization=acme-inc", team.id);
    let form = web.call(cookie, &line, Value::Null).await.is(200);
    let manifest = serde_json::from_str(form["manifest"].as_str().unwrap()).unwrap();
    (form["action"].as_str().unwrap().parse().unwrap(), manifest)
}

fn state_of(action: &Url) -> String {
    let state = action.query_pairs().find(|(name, _)| name == "state");
    state.unwrap().1.into_owned()
}

#[tokio::test]
async fn connecting_github_starts_with_a_form() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (action, manifest) = start(&web, &owner, &team).await;
        assert_eq!(action.host_str(), Some("github.com"));
        assert_eq!(action.path(), "/organizations/acme-inc/settings/apps/new");
        let ours = "https://deploy.example.com";
        assert_eq!(manifest["hook_attributes"]["url"], format!("{ours}/api/v1/hooks/github"));
        assert_eq!(manifest["redirect_url"], format!("{ours}/connect/github"));
        assert_eq!(manifest["public"], false);
        assert_eq!(manifest["default_permissions"]["contents"], "read");
        assert_eq!(manifest["default_permissions"]["pull_requests"], "write");
        let name = manifest["name"].as_str().unwrap();
        assert!(name.starts_with("Podnest acme-inc ") && name.len() <= 34, "{name}");
        // GitHub takes each name only once, also after the first app is gone.
        let (_, again) = start(&web, &owner, &team).await;
        assert_ne!(again["name"], manifest["name"]);

        let member = web.session(&team.member).await;
        let line = format!("GET /git/github/new?team_id={}", team.id);
        web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        let trick = format!("{line}&organization=..%2F..%2Fevil");
        web.call(&owner, &trick, Value::Null).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn only_who_started_can_finish_connecting_github() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let state = state_of(&start(&web, &owner, &team).await.0);
        let line = "POST /git/github/finish";
        // The state is right in none of these, so GitHub is never asked.
        let other = web.session(&Team::add(&web.cx, "other").await.owner).await;
        let body = json!({ "code": "abc", "state": state });
        web.call(&other, line, body.clone()).await.fails(400, "invalid");
        web.call("", line, body.clone()).await.fails(401, "signed_out");
        let forged = json!({ "code": "abc", "state": format!("{state}x") });
        web.call(&owner, line, forged).await.fails(400, "invalid");
        web.call(&owner, &format!("{line}?plan=true"), body.clone()).await.fails(409, "conflict");
        // An hour later the code is worth nothing. The session is new, as it lasts a minute here.
        team.clock.advance(std::time::Duration::from_secs(3601));
        let owner = web.session(&team.owner).await;
        let message = web.call(&owner, line, body).await.fails(400, "invalid");
        assert!(message.contains("too long"), "{message}");
        assert!(connections::Entity::find().all(web.cx.db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn finishing_saves_the_app_of_github() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        // Connections refuse this machine's address 127.0.0.1, so it has to be the other one.
        let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
        socket.connect("192.0.2.1:9").unwrap();
        let ip = socket.local_addr().unwrap().ip();
        let listener = std::net::TcpListener::bind((ip, 0)).unwrap();
        let host = MockServer::builder().listener(listener).start().await;
        Mock::given(method("POST"))
            .and(path("/api/v3/app-manifests/abc/conversions"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 4711, "owner": { "login": "acme" }, "pem": *KEY,
                "webhook_secret": "s3cret", "html_url": "https://github.com/apps/podnest-acme",
            })))
            .up_to_n_times(1)
            .mount(&host)
            .await;
        let started = json!({
            "team_id": team.id, "user_id": team.owner.id, "url": host.uri(),
            "until": web.cx.clock.now_ms() + 60_000,
        });
        let sealed = web.cx.secrets.seal(started.to_string().as_bytes(), "github_app:state");
        let owner = web.session(&team.owner).await;
        let finish = json!({ "code": "abc", "state": sealed.unwrap() });
        let done = web.call(&owner, "POST /git/github/finish", finish.clone()).await;
        assert!(!done.text.contains("s3cret") && !done.text.contains("PRIVATE KEY"));
        let id = done.is(200)["id"].as_str().unwrap().to_owned();

        let read = web.call(&owner, &format!("GET /connections/{id}"), Value::Null).await;
        assert!(!read.text.contains("s3cret") && !read.text.contains("PRIVATE KEY"));
        let read = read.is(200);
        assert_eq!((&read["provider"], &read["name"]), (&json!("github"), &json!("GitHub acme")));
        let install = json!({
            "name": "install_url", "secret": false,
            "value": "https://github.com/apps/podnest-acme/installations/new",
        });
        assert!(read["settings"].as_array().unwrap().contains(&install), "{read}");
        // Its messages count from now on.
        let answer = deliver(&web, "4711", "s3cret", push("acme/shop", "main")).await;
        assert_eq!(answer.is(200), json!({ "accepted": false }));

        let message = web.call(&owner, "POST /git/github/finish", finish).await;
        assert!(message.fails(400, "invalid").contains("connect GitHub again"));
    })
    .await;
}

#[tokio::test]
async fn a_deploy_hook_starts_a_deploy_until_it_is_deleted() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = follow(&web, &team, None).await;
        let owner = web.session(&team.owner).await;
        let hooks = format!("/services/{service}/deploy-hooks");
        let new = json!({ "name": "Our CMS" });
        // Nothing is made for a plan, so there is no address to show.
        let plan = web.call(&owner, &format!("POST {hooks}?plan=true"), new.clone()).await;
        assert!(!plan.text.contains("/hooks/deploy/"), "{}", plan.text);
        let made = web.call(&owner, &format!("POST {hooks}"), new).await.is(200);
        let url = made["url"].as_str().unwrap();
        let token = url.strip_prefix("https://deploy.example.com/api/v1/hooks/deploy/").unwrap();
        assert!(token.len() > 40);

        let list = web.call(&owner, &format!("GET {hooks}"), Value::Null).await;
        assert!(!list.text.contains(token));
        let hook = json!({ "id": made["id"], "name": "Our CMS", "last_used_at": null,
            "may_choose": false });
        assert_eq!(list.is(200)["items"], json!([hook]));

        // Of two calls only the last one deploys, because it has the newest settings.
        let call = format!("POST /hooks/deploy/{token}");
        for _ in 0..2 {
            let answer = web.call("", &call, Value::Null).await.is(200);
            assert_eq!(answer, json!({ "accepted": true }));
        }
        let deploys = format!("GET /deploys?service_id={service}");
        let all = web.call(&owner, &deploys, Value::Null).await.is(200)["items"].clone();
        let states: Vec<_> = all.as_array().unwrap().iter().map(|one| &one["state"]).collect();
        assert_eq!(states, ["queued", "canceled"], "{all}");
        assert_eq!((&all[0]["trigger"], &all[0]["commit_sha"]), (&json!("api"), &Value::Null));
        let list = web.call(&owner, &format!("GET {hooks}"), Value::Null).await.is(200);
        assert!(list["items"][0]["last_used_at"].is_i64());

        let one = format!("DELETE {hooks}/{}", made["id"].as_str().unwrap());
        let gone = web.call(&owner, &one, Value::Null).await.is(200);
        let wrong = web.call("", "POST /hooks/deploy/guess", Value::Null).await;
        let dead = web.call("", &call, Value::Null).await;
        assert_eq!(dead.text, wrong.text);
        dead.fails(404, "not_found");

        // Undo brings the same address back.
        let undo = format!("POST /audit-events/{}/undo", gone["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        web.call("", &call, Value::Null).await.is(200);
        let history = web.call(&owner, "GET /audit-events", Value::Null).await;
        assert!(!history.text.contains(token));
    })
    .await;
}

/// A service that runs an image, and a deploy hook of it.
async fn image_with_hook(web: &Web, team: &Team, image: &str) -> (String, String, String) {
    let service = follow(web, team, None).await;
    let owner = web.session(&team.owner).await;
    let source = json!({ "source": { "kind": "image", "repo": image } });
    web.call(&owner, &format!("PATCH /services/{service}"), source).await.is(200);
    let (hook, call) = new_hook(web, team, &service).await;
    (service, hook, call)
}

async fn new_hook(web: &Web, team: &Team, service: &str) -> (String, String) {
    let owner = web.session(&team.owner).await;
    let hooks = format!("POST /services/{service}/deploy-hooks");
    let made = web.call(&owner, &hooks, json!({ "name": "CI" })).await.is(200);
    let path = made["url"].as_str().unwrap().split_once("/api/v1").unwrap().1.to_owned();
    (made["id"].as_str().unwrap().to_owned(), format!("POST {path}"))
}

#[tokio::test]
async fn a_deploy_hook_chooses_the_version_only_if_a_person_allows_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (service, hook, call) = image_with_hook(&web, &team, "ghcr.io/acme/shop:v1").await;
        let owner = web.session(&team.owner).await;
        let one = format!("/services/{service}");
        let image = async || {
            let service = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
            service["source"]["repo"].as_str().unwrap().to_owned()
        };
        let newest = async || {
            let list = format!("GET /deploys?service_id={service}");
            web.call(&owner, &list, Value::Null).await.is(200)["items"][0].clone()
        };

        // Everyone may say what it is.
        let message = json!({ "message": "Release 1 " });
        web.call("", &call, message).await.is(200);
        assert_eq!(newest().await["commit_message"], "Release 1");
        // What another program sends means nothing.
        web.call("", &call, json!({ "tag": "v9", "event": "post" })).await.is(200);
        assert_eq!(newest().await["number"], 2);

        let v2 = json!({ "tag": "v2", "message": "Release 2" });
        let refused = web.call("", &call, v2.clone()).await;
        assert!(refused.fails(409, "conflict").contains("may not choose"));
        assert_eq!(
            (newest().await["number"].clone(), image().await),
            (json!(2), "ghcr.io/acme/shop:v1".into())
        );

        let edit = format!("PUT {one}/deploy-hooks/{hook}");
        let member = web.session(&team.member).await;
        let on = json!({ "may_choose": true });
        web.call(&member, &edit, on.clone()).await.fails(403, "forbidden");
        let done = web.call(&owner, &edit, on).await.is(200);
        let list = format!("GET {one}/deploy-hooks");
        let list = async || web.call(&owner, &list, Value::Null).await.is(200)["items"].clone();
        assert_eq!(list().await[0]["may_choose"], true);

        web.call("", &call, v2.clone()).await.is(200);
        assert_eq!(newest().await["commit_message"], "Release 2");
        // It stays, so the next deploy does not go back to the old one.
        assert_eq!(image().await, "ghcr.io/acme/shop:v2");
        for tag in ["evil/shop", "v3@sha256:abcd", "a b"] {
            web.call("", &call, json!({ "tag": tag })).await.fails(400, "invalid");
        }
        let both = json!({ "tag": "v3", "commit": COMMIT });
        web.call("", &call, both).await.fails(400, "invalid");
        assert_eq!(image().await, "ghcr.io/acme/shop:v2");

        // A hook that comes back may do what it could before.
        let delete = format!("DELETE {one}/deploy-hooks/{hook}");
        let gone = web.call(&owner, &delete, Value::Null).await.is(200);
        let undo = async |event: &Value| {
            let line =
                format!("POST /audit-events/{}/undo", event["audit_event_id"].as_str().unwrap());
            web.call(&owner, &line, Value::Null).await.is(200);
        };
        undo(&gone).await;
        assert_eq!(list().await[0]["may_choose"], true);
        undo(&done).await;
        assert_eq!(list().await[0]["may_choose"], false);
        web.call("", &call, v2).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_deploy_hook_can_name_a_commit() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = follow(&web, &team, None).await;
        let owner = web.session(&team.owner).await;
        let (hook, call) = new_hook(&web, &team, &service).await;
        let edit = format!("PUT /services/{service}/deploy-hooks/{hook}");
        web.call(&owner, &edit, json!({ "may_choose": true })).await.is(200);
        web.call("", &call, json!({ "commit": COMMIT })).await.is(200);
        let list = format!("GET /deploys?service_id={service}");
        let list = web.call(&owner, &list, Value::Null).await.is(200);
        assert_eq!(list["items"][0]["commit_sha"], COMMIT);
        web.call("", &call, json!({ "commit": "main" })).await.fails(400, "invalid");
        // Code from Git has no tag of an image.
        web.call("", &call, json!({ "tag": "v2" })).await.fails(400, "invalid");

        // The hook of one service under the address of another.
        let other = follow(&web, &Team::add(&web.cx, "other").await, None).await;
        let wrong = format!("PUT /services/{other}/deploy-hooks/{hook}");
        web.call(&owner, &wrong, json!({ "may_choose": true })).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn docker_hub_deploys_only_for_the_tag_of_the_app() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (_, _, call) = image_with_hook(&web, &team, "acme/shop:v1").await;
        for (tag, accepted) in [("latest", false), ("v1", true), ("v1.2", false)] {
            let body = json!({ "push_data": { "tag": tag }, "repository": { "name": "shop" } });
            let answer = web.call("", &call, body).await.is(200);
            assert_eq!(answer, json!({ "accepted": accepted }), "{tag}");
        }
    })
    .await;
}

#[tokio::test]
async fn deploy_hooks_belong_to_the_people_who_may_change_the_service() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = follow(&web, &team, None).await;
        let other = Team::add(&web.cx, "other").await;
        let theirs = follow(&web, &other, None).await;
        let owner = web.session(&team.owner).await;
        let line = |service: &str| format!("POST /services/{service}/deploy-hooks");
        let new = json!({ "name": "CMS" });
        let made = web.call(&owner, &line(&service), new.clone()).await.is(200);
        let id = made["id"].as_str().unwrap();

        let member = web.session(&team.member).await;
        web.call(&member, &line(&service), new.clone()).await.fails(403, "forbidden");
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line(&service), new.clone()).await.fails(404, "not_found");
        let list = format!("GET /services/{service}/deploy-hooks");
        web.call(&stranger, &list, Value::Null).await.fails(404, "not_found");
        // The hook of one service under the address of another.
        let delete = format!("DELETE /services/{theirs}/deploy-hooks/{id}");
        web.call(&stranger, &delete, Value::Null).await.fails(404, "not_found");
        web.call(&owner, &line(&service), json!({ "name": " " })).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_webhook_is_created_at_the_host_and_gets_a_secret() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let settings = json!({ "url": "https://git.example.com", "token": "hunter2" });
        let connection = connect(&web, &team, "gitea", settings).await;
        let owner = web.session(&team.owner).await;
        let route = format!("POST /connections/{connection}/webhooks");
        let new = json!({ "repo": "acme/shop" });

        // Others may not, and a plan changes nothing.
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        assert_ne!(web.call(&stranger, &route, new.clone()).await.status, 200);
        let reader = web.session(&team.member).await;
        assert_eq!(web.call(&reader, &route, new.clone()).await.status, 403);
        web.call(&owner, &format!("{route}?plan=true"), new.clone()).await.is(200);
        assert_eq!(web.call(&owner, &route, json!({ "repo": " " })).await.status, 400);
        assert!(webhook_jobs(&web).await.is_empty());

        // The place of `engine`, which the host refuses.
        let engine = async {
            loop {
                if let Some(job) = webhook_jobs(&web).await.pop() {
                    let mut job = job.into_active_model();
                    job.state = Set(JobState::Failed);
                    job.error = Set(Some("Gitea answered: no".into()));
                    let tx = web.cx.db.begin_write().await.unwrap();
                    job.update(&*tx).await.unwrap();
                    tx.commit().await.unwrap();
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        let (answer, ()) = tokio::join!(web.call(&owner, &route, new), engine);
        assert!(answer.text.contains("Gitea answered: no"), "{}", answer.text);

        let saved = web.call(&owner, &format!("GET /connections/{connection}"), Value::Null).await;
        let saved = saved.is(200).to_string();
        assert!(saved.contains("hook_secret"), "{saved}");
        let row = connections::Entity::find_by_id(&connection).one(web.cx.db.read()).await;
        let settings = read_settings(&web.cx.secrets, &row.unwrap().unwrap()).unwrap();
        let secret = settings["hook_secret"].expose();
        assert_eq!(secret.len(), 48);
        // It is nowhere to be seen.
        let events = audit_events::Entity::find().all(web.cx.db.read()).await.unwrap();
        let jobs = webhook_jobs(&web).await;
        assert!(!format!("{events:?}{jobs:?}{saved}{}", answer.text).contains(secret));

        let github = github(&web, &team, "4711", "s3cret").await;
        let route = format!("POST /connections/{github}/webhooks");
        let answer = web.call(&owner, &route, json!({ "repo": "acme/shop" })).await;
        assert!(answer.text.contains("GitLab, Gitea and Forgejo"), "{}", answer.text);
    })
    .await;
}

async fn webhook_jobs(web: &Web) -> Vec<jobs::Model> {
    let all = jobs::Entity::find().all(web.cx.db.read()).await.unwrap();
    all.into_iter().filter(|job| job.payload.0["handler"] == "git.webhook").collect()
}
