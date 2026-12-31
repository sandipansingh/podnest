//! Messages of Git hosts, and what a connection can see. Whole pushes are tested in
//! `crates/engine/tests/git.rs`.

mod common;

use std::sync::LazyLock;

use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rsa::KeySize,
    signature::RsaKeyPair,
};
use axum::{body::Body, http::Request};
use base64::{Engine, prelude::BASE64_STANDARD};
use common::{Reply, Web};
use hmac::{Hmac, KeyInit, Mac};
use podnest_actions::testing::Team;
use podnest_core::new_id;
use podnest_db::{
    entities::{audit_events, connections, environments, jobs, sources},
    kinds::ConnectionKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
};
use serde_json::{Value, json};
use sha2::Sha256;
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
    podnest_integrations::network::allow_this_machine();
    let id = new_id("con");
    let place = format!("connections:{id}");
    let sealed = web.cx.secrets.seal(settings.to_string().as_bytes(), &place).unwrap();
    let row = connections::ActiveModel {
        id: Set(id.clone()),
        team_id: Set(team.id.clone()),
        kind: Set(ConnectionKind::Git),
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
        "kind": "github", "connection_id": connection, "repo": "acme/shop", "branch": "main",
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
