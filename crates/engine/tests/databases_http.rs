//! The whole way of a database: from a request to `web`, over a job and a running `engine`, to a
//! real PostgreSQL with an app connected to it. This test needs Docker.

mod world;

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{Request, header},
};
use http_body_util::BodyExt;
use podnest_api::{EngineClient, app, guard};
use podnest_core::{Config, new_id};
use podnest_db::{
    entities::sessions,
    sea_orm::{ActiveValue::Set, EntityTrait},
};
use podnest_engine::{host::LocalHost, routes::Caddy, servers::Servers, start};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use world::{World, docker, run, runs};

struct Browser {
    web: Router,
    cookie: String,
}

impl Browser {
    async fn new(world: &World, config: &Config) -> Self {
        let token = guard::new_token("").unwrap();
        let now = world.cx.clock.now_ms();
        let tx = world.cx.db.begin_write().await.unwrap();
        sessions::Entity::insert(sessions::ActiveModel {
            id: Set(new_id("ses")),
            user_id: Set(world.team.owner.id.clone()),
            token_hash: Set(guard::hash_token(&token)),
            last_seen_at: Set(now),
            expires_at: Set(now + 3_600_000),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let web = app(world.cx.clone(), EngineClient::new(&config.engine_socket), config).0;
        Self { web, cookie: format!("{}={token}", guard::SESSION_COOKIE) }
    }

    async fn ask(&self, line: &str, body: Value) -> Value {
        let (method, path) = line.split_once(' ').unwrap();
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::COOKIE, &self.cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) })
            .unwrap();
        let answer = self.web.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(status, 200, "{line}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    /// Waits until engine has done what was asked.
    async fn becomes(&self, id: &str, state: &str) {
        for _ in 0..600 {
            let service = self.ask(&format!("GET /services/{id}"), Value::Null).await;
            let now = &service["database"];
            assert_ne!(now["state"], "failed", "{now}");
            if now["state"] == state {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let service = self.ask(&format!("GET /services/{id}"), Value::Null).await;
        panic!("it is still not {state}: {service}");
    }
}

/// What an app gets that asks for one row. `args` are for `docker run`.
fn app_reads(args: &[&str], url: &str) -> String {
    let app = ["postgres:17-alpine", "psql", "-XqAt", url, "-c", "SELECT v FROM t"];
    docker(&[&["run", "--rm"], args, &app].concat())
}

#[test]
fn from_a_request_to_a_running_database() {
    run(async {
        let world = World::new().await;
        let folder = tempfile::tempdir().unwrap();
        let config =
            Config { engine_socket: folder.path().join("engine.sock"), ..world.config.clone() };
        let host = Arc::new(LocalHost::from_env(&config).unwrap());
        let stop = CancellationToken::new();
        let work = world.work.clone();
        let look: start::Look = Arc::new(move |_| {
            let work = work.clone();
            Box::pin(async move { work.look().await })
        });
        let caddy = Caddy::new(config.caddy_socket.clone());
        let servers = Servers::new(world.cx.clone(), config.clone(), host.clone(), caddy);
        let engine = {
            let (config, stop) = (config.clone(), stop.clone());
            // Its loop opens the same database a second time, as the real program does.
            tokio::spawn(
                async move { start::run(&config, host, Arc::new(servers), look, stop).await },
            )
        };
        let browser = Browser::new(&world, &config).await;

        let name = new_id("shop").to_lowercase().replace('_', "-");
        let made = browser
            .ask(
                "POST /services",
                json!({
                    "environment_id": world.environment,
                    "kind": "database",
                    "name": name,
                    "database": { "engine": "postgres", "version": "17-alpine" },
                }),
            )
            .await;
        let id = made["id"].as_str().unwrap();
        let url = made["connection_url"].as_str().unwrap();
        browser.becomes(id, "running").await;
        let network = format!("podnest-{}", world.environment);
        let write = "CREATE TABLE t (v text); INSERT INTO t VALUES ('kept')";
        docker(&[
            "run",
            "--rm",
            "--network",
            &network,
            "postgres:17-alpine",
            "psql",
            "-Xq",
            url,
            "-c",
            write,
        ]);
        let inside = ["--network", network.as_str()];
        assert_eq!(app_reads(&inside, url), "kept");

        // Stopped and started again, with the same data.
        browser.ask(&format!("POST /services/{id}/stop"), Value::Null).await;
        browser.becomes(id, "stopped").await;
        for _ in 0..200 {
            if runs(&name) != Some(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_ne!(runs(&name), Some(true));
        browser.ask(&format!("POST /services/{id}/start"), Value::Null).await;
        browser.becomes(id, "running").await;
        assert_eq!(app_reads(&inside, url), "kept");

        // From the internet, with a certificate that the program checks.
        let public = format!("POST /databases/{id}/public-access");
        let port = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        browser.ask(&public, json!({ "enabled": true, "port": port })).await;
        browser.becomes(id, "running").await;
        // It has to be good for the address that the program uses.
        let certificate = format!("POST /databases/{id}/certificate");
        browser.ask(&certificate, json!({ "address": "127.0.0.1" })).await;
        browser.becomes(id, "running").await;
        let shown = browser.ask(&format!("GET /databases/{id}/connection"), Value::Null).await;
        assert!(shown["certificate_names"].as_array().unwrap().contains(&json!("127.0.0.1")));
        let file = folder.path().join("ca.pem");
        std::fs::write(&file, shown["certificate"].as_str().unwrap()).unwrap();
        let mount = format!("{}:/ca.pem:ro", file.display());
        let outside = |host: &str| {
            let address = url.replace(&format!("{name}:5432"), &format!("{host}:{port}"));
            format!("{address}?sslmode=verify-full&sslrootcert=/ca.pem")
        };
        let network = ["--network", "host", "-v", &mount];
        assert_eq!(app_reads(&network, &outside("127.0.0.1")), "kept");
        let wrong = std::process::Command::new("docker")
            .args(["run", "--rm"])
            .args(network)
            .args(["postgres:17-alpine", "psql", "-Xc", "SELECT 1", &outside("localhost")])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&wrong.stderr).into_owned();
        assert!(!wrong.status.success() && said.contains("does not match host name"), "{said}");

        browser.ask(&format!("DELETE /services/{id}"), Value::Null).await;
        for _ in 0..200 {
            if runs(&name).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(runs(&name), None);

        stop.cancel();
        engine.await.unwrap().unwrap();
        let label = format!("label=dev.podnest.environment={}", world.environment);
        for volume in docker(&["volume", "ls", "-q", "--filter", &label]).lines() {
            docker(&["volume", "rm", volume]);
        }
    });
}
