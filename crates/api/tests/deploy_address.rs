//! The own addresses of deploys, with these tests in the place of Caddy. The test with a real
//! Caddy and a real app is in `tests/e2e/first_deploy.rs`.

mod common;

use axum::{
    body::Body,
    http::{HeaderMap, Request},
};
use common::Web;
use http_body_util::BodyExt;
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        backups::GO_BACK,
        deploys::Addresses,
        domains::{WILDCARD, Wildcard},
        gate::SetLoginGate,
    },
    run,
    testing::Team,
};
use podnest_core::Config;
use podnest_db::{
    entities::{deploys, jobs, services, settings},
    kinds::{DeployState, JobState},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};
use tower::ServiceExt;

struct World {
    web: Web,
    team: Team,
    owner: String,
    service: String,
}

impl World {
    async fn new(db: podnest_db::Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Shop",
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let service = web.call(&owner, "POST /services", new).await.is(200);
        let service = service["id"].as_str().unwrap().to_owned();
        Self { web, team, owner, service }
    }

    /// A deploy that was built, as `engine` leaves it. Returns its ID and its address.
    async fn ready(&self) -> (String, String) {
        let line = format!("POST /services/{}/deploys", self.service);
        let made = self.web.call(&self.owner, &line, json!({})).await.is(200);
        let id = made["id"].as_str().unwrap().to_owned();
        let row = self.row(&id).await;
        self.change(&id, deploys::Column::State, DeployState::Ready).await;
        self.change(&id, deploys::Column::Image, "podnest-app/shop:1").await;
        self.change(&id, deploys::Column::Settings, r#"{"port":3000}"#).await;
        (id, format!("shop-{}.apps.example.com", row.url_id))
    }

    async fn row(&self, id: &str) -> deploys::Model {
        deploys::Entity::find_by_id(id).one(self.web.cx.db.read()).await.unwrap().unwrap()
    }

    async fn change(
        &self,
        id: &str,
        column: deploys::Column,
        value: impl Into<podnest_db::sea_orm::Value>,
    ) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let change = deploys::Entity::update_many().col_expr(column, Expr::value(value));
        change.filter(deploys::Column::Id.eq(id)).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn go_live(&self, id: &str) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::LiveDeployId, Expr::value(id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// What `check` or `waking` tells Caddy.
    async fn ask(&self, path: &str, host: &str) -> (u16, HeaderMap, String) {
        let request = Request::get(format!("/api/v1/gate/{path}"))
            .header("host", host)
            .header("x-podnest-service", "by-address")
            .header("x-forwarded-method", "GET")
            .header("x-forwarded-uri", "/")
            .header("accept", "text/html")
            .body(Body::empty())
            .unwrap();
        let answer = self.web.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = answer.into_parts();
        let text = body.collect().await.unwrap().to_bytes();
        (parts.status.as_u16(), parts.headers, String::from_utf8(text.to_vec()).unwrap())
    }

    async fn wakes(&self) -> Vec<jobs::Model> {
        let all = jobs::Entity::find().all(self.web.cx.db.read()).await.unwrap();
        all.into_iter().filter(|job| job.payload.0["handler"] == "wake").collect()
    }

    /// Ends the open jobs, as `engine` would.
    async fn end_wakes(&self, state: JobState) {
        let now = self.web.cx.clock.now_ms();
        let tx = self.web.cx.db.begin_write().await.unwrap();
        for job in self.wakes().await {
            jobs::Entity::update_many()
                .col_expr(jobs::Column::State, Expr::value(state))
                .col_expr(jobs::Column::FinishedAt, Expr::value(now))
                .filter(jobs::Column::Id.eq(job.id))
                .exec(&*tx)
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn caddy_learns_where_a_deploy_runs() {
    both(|db| async move {
        let world = World::new(db).await;
        let (id, host) = world.ready().await;
        let (status, headers, _) = world.ask("check", &host).await;
        assert_eq!(status, 204);
        assert_eq!(headers["x-podnest-deploy"], id);
        assert_eq!(headers["x-podnest-port"], "3000");
        assert_eq!(headers["x-podnest-scheme"], "http");
        assert!(headers["x-podnest-environment"].to_str().unwrap().starts_with("env_"));

        let shown = world.web.call(&world.owner, &format!("GET /deploys/{id}"), Value::Null).await;
        assert_eq!(shown.is(200)["url"], format!("https://{host}"));
        let line = format!("GET /deploys?service_id={}", world.service);
        let list = world.web.call(&world.owner, &line, Value::Null).await.is(200);
        assert_eq!(list["items"][0]["url"], format!("https://{host}"));
    })
    .await;
}

#[tokio::test]
async fn capitals_in_the_settings_do_not_matter() {
    both(|db| async move {
        let world = World::new(db).await;
        let (id, host) = world.ready().await;
        let db = world.web.cx.db.read();
        let config = Config {
            apps_domain: Some("Apps.Example.com".into()),
            tls_internal: true,
            certificate_email: None,
            proxies: Vec::new(),
            ..Config::default()
        };
        let addresses = Addresses::load(db, &config, 0, []).await.unwrap();
        let (found, row) = addresses.find(db, &host).await.unwrap().unwrap();
        assert_eq!(row.id, id);
        assert_eq!(addresses.of(&found.service, &row), Some(host));
    })
    .await;
}

/// Each deploy would need a certificate of its own. Those are few, and everybody can read them.
#[tokio::test]
async fn public_addresses_wait_for_the_shared_certificate() {
    both(|db| async move {
        let world = World::new(db).await;
        let (_, host) = world.ready().await;
        let db = world.web.cx.db.read();
        let public = Config {
            apps_domain: Some("apps.example.com".into()),
            tls_internal: false,
            certificate_email: None,
            proxies: Vec::new(),
            ..Config::default()
        };
        let opens = async |now| {
            let addresses = Addresses::load(db, &public, now, []).await.unwrap();
            let found = addresses.find(db, &host).await.unwrap();
            assert_eq!(found.is_some(), addresses.domain(LOCAL_SERVER).is_some());
            found.is_some()
        };
        assert!(!opens(0).await, "nobody connected a DNS account");

        for (expires_at, open) in [(None, false), (Some(5_000), true)] {
            let tx = world.web.cx.db.begin_write().await.unwrap();
            settings::Entity::delete_many()
                .filter(settings::Column::Key.eq(WILDCARD))
                .exec(&*tx)
                .await
                .unwrap();
            let row = settings::ActiveModel {
                id: Set(podnest_core::new_id("set")),
                key: Set(WILDCARD.to_owned()),
                value: Set(Some(Json(json!(Wildcard { expires_at, ..Default::default() })))),
                ..Default::default()
            };
            settings::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(opens(4_999).await, open, "{expires_at:?}");
        }
        assert!(!opens(5_000).await, "it has run out");
    })
    .await;
}

#[tokio::test]
async fn an_address_without_a_ready_deploy_shows_why() {
    both(|db| async move {
        let world = World::new(db).await;
        let (id, host) = world.ready().await;
        let other_app = host.replace("shop-", "other-");
        for wrong in [&*other_app, "shop-aaaaaaaaaa.apps.example.com", "x.apps.example.com"] {
            for path in ["check", "waking"] {
                let (status, _, text) = world.ask(path, wrong).await;
                assert_eq!(status, 404, "{wrong}");
                assert!(text.contains("Nothing here"), "{text}");
            }
        }
        world.change(&id, deploys::Column::Image, None::<String>).await;
        for path in ["check", "waking"] {
            let (status, _, text) = world.ask(path, &host).await;
            assert_eq!(status, 410);
            assert!(text.contains("Expired"), "{text}");
        }
        let shown = world.web.call(&world.owner, &format!("GET /deploys/{id}"), Value::Null).await;
        assert_eq!(shown.is(200)["url"], Value::Null);

        world.change(&id, deploys::Column::State, DeployState::Building).await;
        assert_eq!(world.ask("check", &host).await.0, 404);
        assert!(world.wakes().await.is_empty());
        // In the bin.
        let line = format!("DELETE /services/{}", world.service);
        world.web.call(&world.owner, &line, Value::Null).await.is(200);
        world.change(&id, deploys::Column::State, DeployState::Ready).await;
        world.change(&id, deploys::Column::Image, "podnest-app/shop:1").await;
        let (status, _, text) = world.ask("check", &host).await;
        assert_eq!(status, 404);
        assert!(text.contains("Nothing here"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn whoever_opens_a_sleeping_deploy_wakes_it_once() {
    both(|db| async move {
        let world = World::new(db).await;
        let (id, host) = world.ready().await;
        let (status, headers, text) = world.ask("waking", &host).await;
        assert_eq!(status, 503);
        assert_eq!(headers["refresh"], "2");
        assert!(text.contains("Waking up"), "{text}");
        world.ask("waking", &host).await;
        let wakes = world.wakes().await;
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].payload.0["deploy_id"], *id);

        // It did not start: nobody waits for nothing, and it is not tried all the time.
        world.end_wakes(JobState::Failed).await;
        let (status, headers, text) = world.ask("waking", &host).await;
        assert_eq!(status, 503);
        assert!(!headers.contains_key("refresh"));
        assert!(text.contains("did not start"), "{text}");
        assert_eq!(world.wakes().await.len(), 1);

        // It was awake, and sleeps again.
        world.end_wakes(JobState::Done).await;
        assert_eq!(world.ask("waking", &host).await.0, 503);
        assert_eq!(world.wakes().await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_live_deploy_is_never_woken() {
    both(|db| async move {
        let world = World::new(db).await;
        let (id, host) = world.ready().await;
        world.go_live(&id).await;
        assert_eq!(world.ask("check", &host).await.0, 204);
        assert_eq!(world.ask("waking", &host).await.0, 502);
        assert!(world.wakes().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_app_that_keeps_visitors_out_has_no_other_way_in() {
    both(|db| async move {
        let world = World::new(db).await;
        let (id, host) = world.ready().await;
        let read = format!("GET /deploys/{id}");
        let url =
            async || world.web.call(&world.owner, &read, Value::Null).await.is(200)["url"].clone();
        let rules = [
            ("login", json!({ "username": "shop", "password": "a long password" }), Value::Null),
            ("allow_ips", json!(["10.0.0.1"]), json!([])),
            ("block_ips", json!(["10.0.0.1"]), json!([])),
            ("maintenance", json!(true), json!(false)),
        ];
        let line = format!("PATCH /services/{}/site-rules", world.service);
        for (name, on, off) in rules {
            world.web.call(&world.owner, &line, json!({ (name): on })).await.is(200);
            assert_eq!(url().await, Value::Null, "{name}");
            for path in ["check", "waking"] {
                let (status, headers, _) = world.ask(path, &host).await;
                assert_eq!(status, 404, "{name}");
                assert!(!headers.contains_key("x-podnest-deploy"), "{name}");
            }
            assert!(world.wakes().await.is_empty(), "{name}");
            world.web.call(&world.owner, &line, json!({ (name): off })).await.is(200);
            assert_eq!(url().await, format!("https://{host}"), "{name}");
            assert_eq!(world.ask("check", &host).await.0, 204, "{name}");
        }
    })
    .await;
}

/// An old version would write to the database that is being restored, or change its structure again.
#[tokio::test]
async fn nobody_opens_an_old_version_after_going_back_with_the_database() {
    both(|db| async move {
        let world = World::new(db).await;
        let (id, host) = world.ready().await;
        let read = format!("GET /deploys/{id}");
        let url =
            async || world.web.call(&world.owner, &read, Value::Null).await.is(200)["url"].clone();
        let closed = async |when: &str| {
            assert_eq!(url().await, Value::Null, "{when}");
            for path in ["check", "waking"] {
                assert_eq!(world.ask(path, &host).await.0, 404, "{when}");
            }
            assert!(world.wakes().await.is_empty(), "{when}");
        };
        let paused = 1_000;
        let pause = async |at: Option<i64>| {
            let tx = world.web.cx.db.begin_write().await.unwrap();
            let change = services::Entity::update_many();
            let change = change.col_expr(services::Column::AutoDeployPausedAt, Expr::value(at));
            change.exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        let tx = world.web.cx.db.begin_write().await.unwrap();
        let job = NewJob {
            kind: JobKind::Restore,
            payload: json!({
                "handler": GO_BACK, "service_id": world.service, "paused_at": paused,
            }),
            server_id: LOCAL_SERVER.into(),
            group_key: None,
            run_at_ms: 0,
        };
        enqueue(&tx, job).await.unwrap();
        tx.commit().await.unwrap();
        closed("while it goes back").await;

        pause(Some(paused)).await;
        let tx = world.web.cx.db.begin_write().await.unwrap();
        let done = jobs::Entity::update_many()
            .col_expr(jobs::Column::State, Expr::value(JobState::Done))
            .filter(jobs::Column::Kind.eq(JobKind::Restore));
        done.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        closed("until deploys are resumed").await;

        pause(None).await;
        assert_eq!(url().await, format!("https://{host}"));
        assert_eq!(world.ask("check", &host).await.0, 204);
    })
    .await;
}

#[tokio::test]
async fn an_app_says_why_its_deploys_are_paused() {
    both(|db| async move {
        let world = World::new(db).await;
        let read = format!("GET /services/{}", world.service);
        let why = async |at: Option<i64>| {
            let tx = world.web.cx.db.begin_write().await.unwrap();
            let change = services::Entity::update_many();
            let change = change.col_expr(services::Column::AutoDeployPausedAt, Expr::value(at));
            change.exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            let one = world.web.call(&world.owner, &read, Value::Null).await.is(200);
            let all = world.web.call(&world.owner, "GET /services", Value::Null).await.is(200);
            assert_eq!(all["items"][0]["auto_deploy_paused_why"], one["auto_deploy_paused_why"]);
            one["auto_deploy_paused_why"].clone()
        };
        assert_eq!(why(Some(1_000)).await, "from_the_start");
        world.ready().await;
        assert_eq!(why(Some(1_000)).await, "from_the_start");
        // Going back needs a version that was there before.
        assert_eq!(why(Some(i64::MAX)).await, "went_back");
        assert_eq!(why(None).await, Value::Null);
    })
    .await;
}

#[tokio::test]
async fn only_three_versions_of_a_team_wake_up_at_once() {
    both(|db| async move {
        let world = World::new(db).await;
        let mut hosts = vec![];
        for _ in 0..4 {
            hosts.push(world.ready().await.1);
        }
        for host in &hosts {
            let (status, headers, _) = world.ask("waking", host).await;
            assert_eq!((status, headers["refresh"].to_str().unwrap()), (503, "2"));
        }
        assert_eq!(world.wakes().await.len(), 3);
        world.end_wakes(JobState::Done).await;
        // The page of the fourth one asks again.
        world.ask("waking", &hosts[3]).await;
        assert_eq!(world.wakes().await.len(), 4);
    })
    .await;
}

#[tokio::test]
async fn a_stopped_app_wakes_for_nobody() {
    both(|db| async move {
        let world = World::new(db).await;
        let (one, host) = world.ready().await;
        let line = |what: &str| format!("POST /services/{}/{what}", world.service);
        // Nothing is live yet.
        for what in ["stop", "start", "restart"] {
            world.web.call(&world.owner, &line(what), Value::Null).await.fails(409, "conflict");
        }
        world.go_live(&world.ready().await.0).await;
        world.web.call(&world.owner, &line("start"), Value::Null).await.fails(409, "conflict");
        world.web.call(&world.owner, &line("restart"), Value::Null).await.is(200);
        world.web.call(&world.owner, &line("stop"), Value::Null).await.is(200);
        let app = format!("GET /services/{}", world.service);
        assert_eq!(world.web.call(&world.owner, &app, Value::Null).await.is(200)["stopped"], true);
        for path in ["check", "waking"] {
            let (status, headers, text) = world.ask(path, &host).await;
            assert_eq!(status, 503);
            assert!(!headers.contains_key("x-podnest-deploy"));
            assert!(text.contains("is stopped"), "{text}");
        }
        assert!(world.wakes().await.is_empty());
        world.web.call(&world.owner, &line("stop"), Value::Null).await.fails(409, "conflict");
        world.web.call(&world.owner, &line("restart"), Value::Null).await.fails(409, "conflict");

        // A member may restart, but not stop.
        let member = world.web.session(&world.team.member).await;
        world.web.call(&member, &line("start"), Value::Null).await.fails(403, "forbidden");
        world.web.call(&world.owner, &line("start"), Value::Null).await.is(200);
        world.web.call(&member, &line("restart"), Value::Null).await.is(200);
        assert_eq!(world.web.call(&member, &app, Value::Null).await.is(200)["stopped"], false);
        assert_eq!(world.ask("check", &host).await.1["x-podnest-deploy"], one);
    })
    .await;
}

#[tokio::test]
async fn the_login_gate_of_an_app_covers_its_deploys() {
    both(|db| async move {
        let world = World::new(db).await;
        let (id, host) = world.ready().await;
        let gate = SetLoginGate { service_id: world.service.clone(), on: true };
        run(&world.web.cx, &world.team.admin, gate).await.unwrap();
        for image in [Some("podnest-app/shop:1"), None] {
            world.change(&id, deploys::Column::Image, image.map(str::to_owned)).await;
            let (status, headers, text) = world.ask("check", &host).await;
            assert_eq!(status, 302, "{text}");
            assert!(!headers.contains_key("x-podnest-deploy"));
        }
    })
    .await;
}
