//! Whole deploys to a second server, over SSH. They need Docker.

mod machine;
mod world;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use machine::{CADDY, Machine, second_docker, there};
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        audit::empty_bin,
        compose::{ChangeCompose, CreateCompose, Stack},
        databases::{CreateDatabase, NewDatabase},
        deploy_times::{DeployTimes, QuietTime, SetDeployTimes, StartNow},
        deploys::{CreateDeploy, Rollback, StartApp, StopApp},
        domains::{ChangeDomain, ChangeParts, DeleteDomain, Part},
        fronts::SetFront,
        gate::SetLoginGate,
        moves::{MoveService, is_moving, left},
        ports::{SetPorts, WantedPort},
        servers::{AddServer, CheckServer, OFFLINE, ONLINE, UpdateServer},
        services::{BuildPlace, DeleteService, RestoreService},
        templates::{Definition, InstallTemplate, template_id},
        volumes::CreateVolume,
    },
};
use podnest_core::{Result as Answer, Secret};
use podnest_db::{
    entities::{domains, jobs, servers, service_servers, services, templates},
    kinds::{DeployState, JobKind, JobState},
    queue::{NewJob, enqueue},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    Engine, compose,
    databases::tunnel,
    host::Host,
    monitoring::Hosts,
    repair::{repair, repair_server},
    server_moves::{data::clean_up, end_old},
    servers::Places,
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::sleep,
};
use world::{App, World, docker, run, runs};

/// The cookie of somebody who may open the app.
const PASS: &str = "__Host-podnest_gate=good";

/// Answers like the gate of `web` does.
struct Web {
    address: String,
    service: Arc<Mutex<String>>,
}

impl Web {
    async fn start() -> Self {
        let service = Arc::<Mutex<String>>::default();
        let known = service.clone();
        let check = async move |headers: HeaderMap| {
            let is = |name: &str, value: &str| headers.get(name).is_some_and(|it| it == value);
            let host = headers.get("host").and_then(|host| host.to_str().ok()).unwrap_or_default();
            // With a port where the test does not ask at port 443.
            assert_eq!(host.split(':').next(), Some("shop.example.com"), "{headers:?}");
            assert!(is("x-forwarded-uri", "/"), "{headers:?}");
            assert!(headers.contains_key("x-forwarded-for"));
            let own = is("x-podnest-service", &known.lock().unwrap());
            if own && is("cookie", PASS) {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::UNAUTHORIZED
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let app = Router::new().route("/api/v1/gate/check", get(check));
        tokio::spawn(async { axum::serve(listener, app).await });
        Self { address, service }
    }

    fn answer_for(&self, service_id: &str) {
        service_id.clone_into(&mut self.service.lock().unwrap());
    }
}

struct Second {
    id: String,
    machine: Machine,
    places: Places,
    environment: String,
    web: Web,
    _folder: tempfile::TempDir,
}

impl Second {
    /// Adds it and has it checked, all through the queue like a person does.
    async fn join(world: &mut World, user: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let machine = Machine::with_places(folder.path()).await;
        Self::join_as(world, user, folder, machine).await
    }

    /// The same with a server that has another kind of processor.
    async fn join_another_kind(world: &mut World) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let machine = Machine::with_another_processor(folder.path()).await;
        Self::join_as(world, "root", folder, machine).await
    }

    async fn join_as(
        world: &mut World,
        user: &str,
        folder: tempfile::TempDir,
        (machine, mut places): (Machine, Places),
    ) -> Self {
        let web = Web::start().await;
        places.web.clone_from(&web.address);
        // Both share one Docker here. See `reach`.
        places.fronts.insert("127.0.0.1".into(), format!("{}:443", places.caddy));
        world.restart_with(places.clone());
        let key: Secret = machine.login(user).await.private_key;
        let port = machine.port.into();
        let add = AddServer::new(None, "Second", "127.0.0.1", port, user, Some(key)).unwrap();
        let id = world.act(add).await.id;
        world.act(CheckServer { id: id.clone() }).await;
        world.finish().await;
        let environment = world.environment.clone();
        let second = Self { id, machine, places, environment, web, _folder: folder };
        assert_eq!(second.status(world).await, ONLINE);
        second
    }

    /// Whether its SSH server has the socket open that leads to `web`.
    fn has_gate(&self) -> bool {
        docker(&["exec", &self.machine.name, "cat", "/proc/net/unix"]).contains("web.sock")
    }

    /// The name of the container that builds there.
    fn builder(&self) -> String {
        format!("podnest-buildkit-{}", self.id)
    }

    async fn status(&self, world: &World) -> String {
        let row = servers::Entity::find_by_id(&self.id).one(world.cx.db.read()).await;
        row.unwrap().unwrap().status
    }

    /// What a visitor of this server gets. Asked from there, because the ports of another Docker
    /// may not be open here.
    fn visit(&self, host: &str) -> String {
        self.try_visit(host, "").unwrap()
    }

    fn try_visit(&self, host: &str, cookie: &str) -> Result<String, String> {
        let format = format!(
            "{{{{(index .NetworkSettings.Networks {:?}).IPAddress}}}}",
            self.places.network
        );
        let address = there(&["inspect", "-f", &format, &self.places.caddy]).unwrap();
        let (name, url) = (format!("{host}:{address}"), format!("https://{host}/"));
        let cookie = format!("Cookie: {cookie}");
        let ask = ["wget", "-qO-", "-T", "10", "--no-check-certificate", "--header", &cookie, &url];
        let run = ["run", "--rm", "--network", &self.places.network, "--add-host", &name, CADDY];
        there(&[&run[..], &ask].concat())
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        there(&["rm", "-fv", &self.places.caddy, &self.builder()]).ok();
        there(&["volume", "rm", "-f", &self.builder()]).ok();
        let label = format!("label=dev.podnest.environment={}", self.environment);
        for id in there(&["ps", "-aq", "--filter", &label]).unwrap_or_default().split_whitespace() {
            there(&["rm", "-fv", id]).ok();
        }
        for volume in volumes_there(&self.environment) {
            there(&["volume", "rm", "-f", &volume]).ok();
        }
        there(&["network", "rm", &format!("podnest-{}", self.environment)]).ok();
        there(&["network", "rm", &self.places.network]).ok();
    }
}

/// No visitor finds `shop.apps.test` there, so the app is not told that this is its address.
#[test]
fn an_app_on_a_second_server_knows_only_a_domain_of_its_own() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app_on(&second.id, "shop").await;
        app.push_text("version one");
        let url_of = |deploy: &podnest_db::entities::deploys::Model| {
            assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
            let format = "{{range .Config.Env}}{{println .}}{{end}}";
            let env = there(&["inspect", "-f", format, &deploy.id]).unwrap();
            env.lines().find(|line| line.starts_with("PODNEST_URL=")).map(str::to_owned)
        };
        assert_eq!(url_of(&app.deploy().await), None);
        // Somebody led the name there by hand, and gave the domain settings.
        assert_eq!(second.visit("shop.apps.test"), "version one");
        app.domain("shop.apps.test").await;
        let id = domains::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap().id;
        let mut change = ChangeDomain::new(&id);
        change.port = Some(Some(1));
        world.act(change).await;
        world.finish().await;
        assert!(second.try_visit("shop.apps.test", "").is_err());
        world.act(DeleteDomain { id }).await;
        world.finish().await;
        app.domain("shop.example.com").await;
        app.push_text("version two");
        let url = url_of(&app.deploy().await);
        assert_eq!(url.as_deref(), Some("PODNEST_URL=https://shop.example.com"));
    });
}

#[test]
fn visitors_of_a_second_server_come_through_the_first() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app_on(&second.id, "shop").await;
        app.domain("shop.example.com").await;
        app.push_text("version one");
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        docker(&["network", "connect", &second.places.network, &world.caddy()]);
        let through = async |through: Option<&str>| {
            let through = through.map(str::to_owned);
            world.act(SetFront { server_id: second.id.clone(), through }).await;
            world.finish().await;
        };
        // Caddy makes the certificate just after it has the site.
        let visit = async || {
            for _ in 0..50 {
                if let Ok(answer) = world.visit("shop.example.com", "/").await {
                    return answer;
                }
                sleep(Duration::from_millis(200)).await;
            }
            panic!("no connection");
        };

        through(Some(LOCAL_SERVER)).await;
        assert_eq!(visit().await, (200, "version one".into()));
        // Its free address too.
        let free = world.visit("shop.apps.test", "/").await;
        assert!(free.is_ok_and(|answer| answer == (200, "version one".into())));

        app.push_text("version two");
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(visit().await, (200, "version two".into()));
        // A new site is known at once.
        let blog = world.app_on(&second.id, "blog").await;
        blog.push_text("a blog");
        assert_eq!(blog.deploy().await.state, DeployState::Ready);
        world.visit("blog.apps.test", "/").await.ok();
        sleep(Duration::from_secs(1)).await;
        assert_eq!(blog.visit("/").await, (200, "a blog".into()));

        // Another app at a path of the site: the server behind knows which one.
        let domain = domains::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap();
        let part = |parts| ChangeParts { id: domain.id.clone(), parts };
        let path = "/blog".to_owned();
        let one = Part { path, service_id: blog.id.clone(), port: None, strip: true };
        world.act(part(vec![one])).await;
        world.finish().await;
        let at_path = world.visit("shop.example.com", "/blog/").await.unwrap();
        assert_eq!(at_path, (200, "a blog".into()));
        assert_eq!(visit().await, (200, "version two".into()));
        world.act(part(Vec::new())).await;
        world.finish().await;

        // The login gate still stands before it.
        second.web.answer_for(&app.id);
        world.act(SetLoginGate { service_id: app.id.clone(), on: true }).await;
        world.finish().await;
        assert_eq!(visit().await.0, 401);
        let with = world.ask("GET", "shop.example.com", "/").header("Cookie", PASS);
        assert_eq!(with.send().await.unwrap().text().await.unwrap(), "version two");
        world.act(SetLoginGate { service_id: app.id.clone(), on: false }).await;
        world.finish().await;

        through(None).await;
        assert!(world.visit("shop.example.com", "/").await.map_or(true, |(code, _)| code != 200));
        assert_eq!(second.visit("shop.example.com"), "version two");
        docker(&["network", "disconnect", "-f", &second.places.network, &world.caddy()]);
    }));
}

#[test]
fn an_app_deploys_to_a_second_server() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app_on(&second.id, "shop").await;
        app.domain("shop.example.com").await;
        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(second.visit("shop.example.com"), "version one");
        // The image went over SSH, and the app runs there.
        assert!(there(&["ps", "--format", "{{.Names}}"]).unwrap().contains(&one.id));
        // Podnest's own server knows nothing of it.
        assert!(world.visit("shop.example.com", "/").await.map_or(true, |(code, _)| code != 200));

        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(second.visit("shop.example.com"), "version two");

        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert_eq!(second.visit("shop.example.com"), "version one");

        // A crash, or somebody who removes it by hand.
        there(&["rm", "-f", &one.id]).unwrap();
        // Not Podnest's own server: with one Docker for both, it would remove the app as a lost one.
        let started = repair_server(&world.engine, &second.id).await.unwrap().started;
        assert_eq!(started, std::slice::from_ref(&one.id));
        assert_eq!(second.visit("shop.example.com"), "version one");

        // A full disk or a power cut left only half of what Caddy saved.
        let saved = "/config/caddy/autosave.json";
        let cut = format!("head -c 300 {saved} >/tmp/half && cat /tmp/half >{saved}");
        there(&["exec", &second.places.caddy, "sh", "-c", &cut]).unwrap();
        there(&["restart", "-t", "0", &second.places.caddy]).unwrap();
        let start = Instant::now();
        while second.try_visit("shop.example.com", "") != Ok("version one".to_owned()) {
            assert!(start.elapsed() < Duration::from_secs(30), "the sites stay away");
            repair_server(&world.engine, &second.id).await.ok();
            sleep(Duration::from_millis(200)).await;
        }

        // The login gate closes it there too, and asks `web` back here.
        second.web.answer_for(&app.id);
        world.act(SetLoginGate { service_id: app.id.clone(), on: true }).await;
        world.finish().await;
        let closed = second.try_visit("shop.example.com", "").unwrap_err();
        assert!(closed.contains("401"), "{closed}");
        assert_eq!(second.try_visit("shop.example.com", PASS).unwrap(), "version one");

        // The connection breaks. While nobody can be asked, nobody gets in.
        second.machine.signal_connections("KILL");
        let start = Instant::now();
        while let Err(closed) = second.try_visit("shop.example.com", PASS) {
            assert!(closed.contains("502"), "{closed}");
            assert!(start.elapsed() < Duration::from_secs(60), "it stays closed");
        }
        assert!(second.try_visit("shop.example.com", "").is_err());

        assert!(second.has_gate());
        world.act(SetLoginGate { service_id: app.id.clone(), on: false }).await;
        world.finish().await;
        assert_eq!(second.visit("shop.example.com"), "version one");
        // What is off uses nothing.
        for _ in 0..50 {
            if !second.has_gate() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("the way to web is still open");
    }));
}

#[test]
fn a_port_is_open_only_on_the_second_server_itself() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app_on(&second.id, "game").await;
        app.push_text("hello");
        let row = app.deploy().await;
        assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
        // Only this server uses it, so nobody has to look for a free one.
        let port = std::net::TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        let ask = |network: &str, address: &str| {
            let ask = format!("wget -qO- -T 3 http://{address}:{port}/");
            there(&["run", "--rm", "--network", network, "busybox:1.37", "sh", "-c", &ask])
        };
        for local_only in [false, true] {
            let port = WantedPort {
                container: 8080,
                server: Some(port),
                local_only,
                ..Default::default()
            };
            world.act(SetPorts { service_id: app.id.clone(), ports: vec![port] }).await;
            world.finish().await;
            let start = Instant::now();
            while ask("host", "127.0.0.1").as_deref() != Ok("hello") {
                assert!(start.elapsed() < Duration::from_secs(30), "no answer");
                sleep(Duration::from_millis(200)).await;
            }
            let gateway = "$(ip route | awk '/default/ { print $3 }')";
            assert_eq!(ask("bridge", gateway).is_ok(), !local_only, "{local_only}");
        }
    }));
}

async fn may(world: &World, server: &str, roles: &[&str]) {
    let roles = roles.iter().map(|role| role.to_string()).collect();
    world.act(UpdateServer { id: server.into(), roles: Some(roles), ..Default::default() }).await;
}

#[test]
fn a_build_server_builds_for_podnests_own_server() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app("shop").await;
        app.set("build_on", json!("build_server")).await;
        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(app.visit("/").await, (200, "version one".into()));
        let log = world.log(&one.id).await;
        assert!(log.iter().any(|line| line.contains("Second builds this version")), "{log:?}");
        assert!(runs_there(&second.builder()));

        // A server that belongs to somebody else could give an image the name of another app.
        let lie = r#"mv /usr/bin/buildctl /usr/bin/real && cat >/usr/bin/buildctl <<'END'
#!/bin/sh
for one in "$@"; do
    shift
    case $one in --output=type=docker,name=*)
        one=--output=type=docker,name=podnest-app/other:live,compression=uncompressed
        echo "$one" >/tmp/lied;;
    esac
    set -- "$@" "$one"
done
exec /usr/bin/real "$@"
END
chmod +x /usr/bin/buildctl"#;
        there(&["exec", &second.builder(), "sh", "-c", lie]).unwrap();
        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(app.visit("/").await, (200, "version two".into()));
        there(&["exec", &second.builder(), "cat", "/tmp/lied"]).unwrap();
        assert_eq!(docker(&["images", "-q", "podnest-app/other:live"]), "");

        // A server that only runs apps says so.
        may(&world, &second.id, &["run"]).await;
        app.push_text("version three");
        let three = app.deploy().await;
        assert_eq!(three.state, DeployState::Failed);
        assert!(three.reason.unwrap().contains("no build server for this app"));
        assert_eq!(app.visit("/").await, (200, "version two".into()));

        // If Podnest's own server only runs apps, another one builds them all.
        may(&world, &second.id, &["build"]).await;
        may(&world, LOCAL_SERVER, &["run"]).await;
        app.set("build_on", json!("server")).await;
        let three = app.deploy().await;
        assert_eq!(three.state, DeployState::Ready, "{:?}", three.reason);
        let log = world.log(&three.id).await;
        assert!(log.iter().any(|line| line.contains("Second builds this version")), "{log:?}");
        assert_eq!(app.visit("/").await, (200, "version three".into()));

        let mut stack = Stack::new("services:\n  web:\n    build: .\n    init: true\n");
        let dockerfile = "FROM busybox:1.37\nCMD sleep 1000\n";
        stack.files.insert("Dockerfile".into(), dockerfile.into());
        let id = world.act(CreateCompose::new(&world.environment, "project", stack)).await.id;
        world.remember_images(&id);
        let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
        world.finish().await;
        let row = world.deploy(&deploy).await;
        assert_eq!((row.state, row.tries), (DeployState::Ready, 1), "{:?}", row.reason);
        let log = world.log(&deploy).await;
        assert!(log.iter().any(|line| line.contains("Second builds this version")), "{log:?}");
        assert_eq!(runs(&format!("{id}-web")), Some(true));

        // A project can also ask for it, although Podnest's own server builds again.
        may(&world, LOCAL_SERVER, &["run", "build"]).await;
        for (place, there) in [(BuildPlace::Server, false), (BuildPlace::BuildServer, true)] {
            let mut change = ChangeCompose::new(&id);
            change.build_on = Some(place);
            world.act(change).await;
            let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
            world.finish().await;
            let row = world.deploy(&deploy).await;
            assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
            let log = world.log(&deploy).await;
            let built_there = log.iter().any(|line| line.contains("Second builds this version"));
            assert_eq!(built_there, there, "{log:?}");
        }
    }));
}

#[test]
fn an_app_is_built_for_the_processor_of_its_server() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join_another_kind(&mut world).await;
        let app = world.app("shop").await;
        let tx = world.cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&app.id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.server_id = Set(second.id.clone());
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        // What Podnest's own server builds would not start there, so it builds its apps itself.
        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        let log = world.log(&one.id).await;
        assert!(log.iter().any(|line| line.contains("Second builds this version")), "{log:?}");

        may(&world, &second.id, &["run"]).await;
        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Failed);
        let reason = two.reason.unwrap();
        assert!(reason.contains("so what is built here would not start there"), "{reason}");
        assert!(reason.contains("ARM (arm64)") && reason.contains("Intel or AMD"), "{reason}");
        assert!(runs_there(&one.id));
    });
}

#[test]
fn nothing_moves_to_another_kind_of_processor() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join_another_kind(&mut world).await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        let (database, name) = postgres(&world).await;
        let started = |name: &str| docker(&["inspect", "-f", "{{.State.StartedAt}}", name]);
        let before = (started(&one.id), started(&name));
        for (id, hint) in [(&app.id, "would not start there"), (&database, "restore a backup")] {
            let error = moved(&world, id, &second.id).await.unwrap_err();
            assert!(error.contains("different kinds of processors"), "{error}");
            assert!(error.contains(hint), "{error}");
        }
        assert_eq!(server_of(&world, &app).await, LOCAL_SERVER);
        assert_eq!((started(&one.id), started(&name)), before, "nothing was stopped");
        docker(&["rm", "-fv", &name]);
    });
}

#[test]
fn a_build_server_that_is_lost_ends_only_the_deploy() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "deploy").await;
        let app = world.app("shop").await;
        app.push_text("version one");
        assert_eq!(app.deploy().await.state, DeployState::Ready);

        app.set("build_on", json!("build_server")).await;
        app.push(&[("Dockerfile", "FROM busybox:1.37\nRUN sleep 300\n")]);
        let id = app.queue().await;
        let other = world.app("other").await;
        let lose = async {
            let start = Instant::now();
            while !world.log(&id).await.iter().any(|line| line.contains("RUN sleep 300")) {
                assert!(start.elapsed() < Duration::from_secs(100), "the build does not begin");
                sleep(Duration::from_millis(200)).await;
            }
            // Podnest's own server builds one version at a time, but this one is not built there.
            other.push_text("other");
            let quick = other.queue().await;
            while world.deploy(&quick).await.state != DeployState::Ready {
                assert!(start.elapsed() < Duration::from_secs(150), "it holds up the others");
                sleep(Duration::from_millis(200)).await;
            }
            docker(&["kill", &second.machine.name]);
        };
        tokio::join!(world.finish(), lose);
        let lost = world.deploy(&id).await;
        assert_eq!(lost.state, DeployState::Failed);
        let reason = lost.reason.unwrap();
        assert!(reason.contains("The build server Second stopped answering"), "{reason}");
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        // It is back, and what the lost build left there does not disturb the next one.
        docker(&["start", &second.machine.name]);
        second.machine.wait().await;
        world.engine.servers.look().await.unwrap();
        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(app.visit("/").await, (200, "version two".into()));
    });
}

#[test]
fn a_lost_server_does_not_stop_the_others() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "deploy").await;
        let (here, away) = (world.app("here").await, world.app_on(&second.id, "away").await);
        away.push_text("away");
        away.domain("shop.example.com").await;
        assert_eq!(away.deploy().await.state, DeployState::Ready);
        // Without the root user, the way back to `web` works too.
        second.web.answer_for(&away.id);
        world.act(SetLoginGate { service_id: away.id.clone(), on: true }).await;
        world.finish().await;
        assert_eq!(second.try_visit("shop.example.com", PASS).unwrap(), "away");
        assert!(second.try_visit("shop.example.com", "").unwrap_err().contains("401"));

        docker(&["stop", "-t", "1", &second.machine.name]);
        for _ in 0..4 {
            world.engine.servers.look().await.unwrap();
            world.team.clock.advance(Duration::from_secs(30));
        }
        assert_eq!(second.status(&world).await, OFFLINE);
        // Deploys here go on, and the checks do not complain every minute.
        here.push_text("here");
        let deploy = here.deploy().await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        assert_eq!(here.visit("/").await, (200, "here".into()));
        repair(&world.engine).await.unwrap();
        // A deploy to the lost one ends with a reason.
        away.push_text("again");
        let failed = away.deploy().await;
        assert_eq!(failed.state, DeployState::Failed);
        assert!(failed.reason.unwrap().contains("127.0.0.1"));

        docker(&["start", &second.machine.name]);
        second.machine.wait().await;
        world.engine.servers.look().await.unwrap();
        assert_eq!(second.status(&world).await, ONLINE);
        assert_eq!(away.deploy().await.state, DeployState::Ready);
    });
}

/// Both servers would otherwise have the same container.
fn has_its_own_docker() -> bool {
    second_docker() != "/var/run/docker.sock"
}

fn runs_there(container: &str) -> bool {
    there(&["ps", "--format", "{{.Names}}"]).unwrap().lines().any(|name| name == container)
}

fn volumes_there(environment: &str) -> Vec<String> {
    let label = format!("label=dev.podnest.environment={environment}");
    let all = there(&["volume", "ls", "-q", "--filter", &label]).unwrap_or_default();
    all.split_whitespace().map(str::to_owned).collect()
}

fn volumes_here(environment: &str) -> Vec<String> {
    let label = format!("label=dev.podnest.environment={environment}");
    let all = docker(&["volume", "ls", "-q", "--filter", &label]);
    all.split_whitespace().map(str::to_owned).collect()
}

fn images_there(app: &App<'_>) -> String {
    there(&["images", "-q", &format!("podnest-app/{}", app.id)]).unwrap()
}

async fn move_to(world: &World, app: &App<'_>, server: &str) {
    world.act(MoveService::new(&app.id, server)).await;
    world.finish().await;
}

async fn server_of(world: &World, app: &App<'_>) -> String {
    let row = services::Entity::find_by_id(&app.id).one(world.cx.db.read()).await;
    row.unwrap().unwrap().server_id
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn an_app_moves_to_another_server_and_back() {
    assert!(has_its_own_docker());
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app("shop").await;
        app.domain("shop.example.com").await;
        app.push_text("version one");
        let one = app.deploy().await;
        app.push_text("version two");
        let two = app.deploy().await;

        move_to(&world, &app, &second.id).await;
        let log = world.log(&two.id).await.join("\n");
        assert_eq!(server_of(&world, &app).await, second.id, "{log}");
        assert_eq!(second.visit("shop.example.com"), "version two");
        // Visitors who still come to the old address find it too, also after a repair.
        docker(&["rm", "-f", &two.id]);
        repair(&world.engine).await.unwrap();
        assert_eq!(app.visit("/").await, (200, "version two".into()));

        // The gate closes both, and whoever deletes the app wants it gone everywhere.
        world.act(SetLoginGate { service_id: app.id.clone(), on: true }).await;
        world.finish().await;
        assert_ne!(app.visit("/").await.1, "version two");
        assert!(second.try_visit("shop.example.com", "").is_err());
        world.act(SetLoginGate { service_id: app.id.clone(), on: false }).await;
        world.act(DeleteService { id: app.id.clone() }).await;
        world.finish().await;
        repair(&world.engine).await.unwrap();
        assert_ne!(runs(&two.id), Some(true));
        world.act(RestoreService { id: app.id.clone() }).await;
        world.finish().await;
        repair(&world.engine).await.unwrap();
        assert_eq!(app.visit("/").await, (200, "version two".into()));
        assert_eq!(second.visit("shop.example.com"), "version two");

        // Back, while the old server still has everything.
        move_to(&world, &app, LOCAL_SERVER).await;
        assert_eq!(server_of(&world, &app).await, LOCAL_SERVER);
        assert_eq!(app.visit("/").await.1, "version two");
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        let log = world.log(&one.id).await.join("\n");
        assert_eq!(app.visit("/").await.1, "version one", "{log}");
        assert_eq!(second.visit("shop.example.com"), "version two");

        // A day later, nothing of it is left there.
        world.team.clock.advance(Duration::from_secs(24 * 60 * 60 + 1));
        end_old(&world.engine).await.unwrap();
        assert!(!runs_there(&two.id));
        assert!(second.try_visit("shop.example.com", "").is_err());
        assert_eq!(images_there(&app), "");
        assert!(left(world.cx.db.read(), &app.id).await.unwrap().is_empty());
        assert_eq!(app.visit("/").await.1, "version one");
    }));
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn the_next_deploy_goes_to_the_new_server_and_old_versions_are_gone() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app("shop").await;
        app.domain("shop.example.com").await;
        app.push_text("version one");
        let one = app.deploy().await;
        app.push_text("version two");
        let two = app.deploy().await;
        move_to(&world, &app, &second.id).await;
        app.push_text("version three");
        let three = app.deploy().await;
        assert_eq!(three.state, DeployState::Ready, "{:?}", three.reason);
        assert_eq!(second.visit("shop.example.com"), "version three");
        assert_eq!(app.visit("/").await.1, "version two");

        world.team.clock.advance(Duration::from_secs(24 * 60 * 60 + 1));
        end_old(&world.engine).await.unwrap();
        assert_eq!(runs(&two.id), None);
        assert!(app.visit_error().await);
        assert_eq!(world.deploy(&one.id).await.image, None);
        assert!(world.deploy(&two.id).await.image.is_some());
        // The one that moved can come back on the new server.
        world.act(Rollback { deploy_id: two.id.clone() }).await;
        world.finish().await;
        assert_eq!(second.visit("shop.example.com"), "version two");
    });
}

/// One app without data and one with a volume, because they move in different ways.
#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn an_app_moves_while_a_deploy_waits_for_its_time() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        for (name, domain, has_data) in
            [("shop", "shop.example.com", false), ("files", "files.example.com", true)]
        {
            let app = world.app(name).await;
            app.domain(domain).await;
            if has_data {
                world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
            }
            app.push_text("version one");
            app.deploy().await;
            // All day, but for the last hour of Sunday.
            let day = |days: &[u8], until: &str| QuietTime {
                days: days.to_vec(),
                from: "00:00".to_owned(),
                until: until.to_owned(),
            };
            let times = DeployTimes {
                time_zone: "UTC".to_owned(),
                quiet: vec![day(&[1, 2, 3, 4, 5, 6], "00:00"), day(&[7], "23:00")],
            };
            world.act(SetDeployTimes { service_id: app.id.clone(), times: Some(times) }).await;
            app.push_text("version two");
            let two = app.deploy().await;
            assert_eq!(two.state, DeployState::Queued);

            moved(&world, &app.id, &second.id).await.unwrap();
            assert_eq!(server_of(&world, &app).await, second.id);
            assert_eq!(second.visit(domain), "version one");
            let service_id = app.id.clone();
            world.act(StartNow { service_id, deploy_id: two.id.clone() }).await;
            world.finish().await;
            let two = world.deploy(&two.id).await;
            assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
            assert_eq!(second.visit(domain), "version two");
        }
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn a_stopped_app_moves_and_both_servers_follow_a_stop() {
    assert!(has_its_own_docker());
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app("shop").await;
        app.domain("shop.example.com").await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        move_to(&world, &app, &second.id).await;
        let log = world.log(&one).await.join("\n");
        assert_eq!(server_of(&world, &app).await, second.id, "{log}");
        repair(&world.engine).await.unwrap();
        assert!(!runs_there(&one));
        assert_ne!(runs(&one), Some(true));

        world.act(StartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(second.visit("shop.example.com"), "version one");
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        assert!(!runs_there(&one));
        assert_ne!(runs(&one), Some(true));
        assert_eq!(app.visit("/").await.0, 503);
        assert!(second.try_visit("shop.example.com", "").is_err());
    }));
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn a_version_that_is_on_both_servers_can_come_back() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        move_to(&world, &app, &second.id).await;
        app.push_text("version two");
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        move_to(&world, &app, LOCAL_SERVER).await;
        assert_eq!(app.visit("/").await.1, "version two");

        world.team.clock.advance(Duration::from_secs(24 * 60 * 60 + 1));
        end_old(&world.engine).await.unwrap();
        assert_eq!(images_there(&app), "");
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await.1, "version one");
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn an_app_that_does_not_work_there_stays() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        // As if it needed something that is only on the old server.
        let tx = world.cx.db.begin_write().await.unwrap();
        let mut row = one.clone().into_active_model();
        let mut settings = one.settings.0.clone();
        settings["start_command"] = json!("sleep 1000");
        settings["health_timeout_seconds"] = json!(3);
        row.settings = Set(Json(settings));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        move_to(&world, &app, &second.id).await;
        assert_eq!(server_of(&world, &app).await, LOCAL_SERVER);
        assert_eq!(runs(&one.id), Some(true));
        let log = world.log(&one.id).await.join("\n");
        assert!(!there(&["ps", "-a"]).unwrap().contains(&one.id), "{log}");
        assert!(log.contains("It stays on"), "{log}");

        // What a crash in the middle leaves behind goes with the next repair.
        world.act(MoveService::new(&app.id, &second.id)).await;
        world.work.look().await.unwrap();
        while !runs_there(&one.id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        repair(&world.engine).await.unwrap();
        assert!(runs_there(&one.id), "the move still needs it");
        world.work.kill();
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        service_servers::Entity::insert(service_servers::ActiveModel {
            id: Set("copy".into()),
            service_id: Set(app.id.clone()),
            server_id: Set(second.id.clone()),
            replicas: Set(1),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        repair(&world.engine).await.unwrap();
        assert!(runs_there(&one.id), "the app runs on both servers");
        let tx = world.cx.db.begin_write().await.unwrap();
        service_servers::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        repair(&world.engine).await.unwrap();
        assert!(!runs_there(&one.id));
        assert_eq!(images_there(&app), "");
        assert_eq!(runs(&one.id), Some(true));
    });
}

/// Whether the last move of a service worked, and why not.
async fn moved(world: &World, service_id: &str, server: &str) -> Result<(), String> {
    empty_bin(&world.cx).await.unwrap();
    world.act(MoveService::new(service_id, server)).await;
    end_of_move(world, service_id).await
}

async fn end_of_move(world: &World, service_id: &str) -> Result<(), String> {
    world.finish().await;
    let job = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(format!("switch:{service_id}")))
        .order_by_desc(jobs::Column::Id)
        .one(world.cx.db.read())
        .await
        .unwrap()
        .unwrap();
    if job.state == JobState::Done { Ok(()) } else { Err(job.error.unwrap_or_default()) }
}

/// Moves something while engine was interrupted in a restore of it. That one began after the move was
/// asked for, because nobody can ask for one during a restore.
async fn moved_half_restored(world: &World, service_id: &str, server: &str) -> Result<(), String> {
    world.act(MoveService::new(service_id, server)).await;
    let tx = world.cx.db.begin_write().await.unwrap();
    let job = NewJob {
        kind: JobKind::Restore,
        payload: json!({ "handler": "backups.restore" }),
        server_id: LOCAL_SERVER.to_owned(),
        group_key: Some(service_id.to_owned()),
        // Not in this test.
        run_at_ms: world.cx.clock.now_ms() + 3_600_000,
    };
    let id = enqueue(&tx, job).await.unwrap();
    let begun = jobs::ActiveModel { id: Set(id.clone()), tries: Set(1), ..Default::default() };
    begun.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    let result = end_of_move(world, service_id).await;
    let tx = world.cx.db.begin_write().await.unwrap();
    jobs::Entity::delete_by_id(id).exec(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    result
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn a_move_that_waits_for_another_keeps_no_place() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app("shop").await;
        let other = world.engine.moving.read().await;
        // It comes back, because it only looks whether it is its turn.
        move_to(&world, &app, &second.id).await;
        assert_eq!(server_of(&world, &app).await, LOCAL_SERVER);
        assert!(is_moving(world.cx.db.read(), &app.id).await.unwrap());
        drop(other);
        world.team.clock.advance(Duration::from_secs(61));
        world.finish().await;
        assert_eq!(server_of(&world, &app).await, second.id);
        assert!(!is_moving(world.cx.db.read(), &app.id).await.unwrap());
    });
}

async fn a_day_later(world: &World) {
    for _ in 0..25 {
        world.team.clock.advance(Duration::from_secs(60 * 60));
        empty_bin(&world.cx).await.unwrap();
    }
    end_old(&world.engine).await.unwrap();
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn data_is_only_removed_when_it_is_certain() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        // Its network gets addresses that are free here, where other tests run too.
        let first = world.app("first").await;
        first.push_text("first");
        assert_eq!(first.deploy().await.state, DeployState::Ready);

        // The same machine under another address.
        let key = Some(second.machine.login("root").await.private_key);
        let port = second.machine.port.into();
        let twin = AddServer::new(None, "Twin", "localhost", port, "root", key).unwrap();
        let twin = world.act(twin).await.id;
        world.act(CheckServer { id: twin.clone() }).await;
        world.finish().await;

        let app = world.app_on(&second.id, "shop").await;
        app.push_text("version one");
        world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
        let one = app.deploy().await.id;
        there(&["exec", &one, "touch", "/srv/uploads/cat"]).unwrap();
        let error = moved(&world, &app.id, &twin).await.unwrap_err();
        assert!(error.contains("same machine"), "{error}");
        there(&["exec", &one, "test", "-e", "/srv/uploads/cat"]).unwrap();

        // The move was saved, but the answer of the database got lost.
        moved(&world, &app.id, LOCAL_SERVER).await.unwrap();
        assert!(clean_up(&world.engine, &app.id, LOCAL_SERVER).await.unwrap());
        docker(&["exec", &one, "test", "-e", "/srv/uploads/cat"]);

        // Podnest was off for longer, so its database may be an older copy.
        world.team.clock.advance(Duration::from_secs(25 * 60 * 60));
        end_old(&world.engine).await.unwrap();
        assert_eq!(volumes_there(&world.environment).len(), 1);
        let error = moved(&world, &app.id, &second.id).await.unwrap_err();
        assert!(error.contains("which data is newer"), "{error}");
        assert_eq!(volumes_there(&world.environment).len(), 1);
        assert_eq!(runs(&one), Some(true));
        a_day_later(&world).await;
        assert!(volumes_there(&world.environment).is_empty());
    });
}

async fn postgres(world: &World) -> (String, String) {
    let name = format!("db-{}", podnest_core::new_id("t").to_lowercase().replace('_', "-"));
    let new = CreateDatabase::new(NewDatabase {
        environment_id: world.environment.clone(),
        server_id: LOCAL_SERVER.into(),
        name: name.clone(),
        engine: "postgres".into(),
        version: Some("17-alpine".into()),
        ..Default::default()
    });
    let id = world.act(new.unwrap()).await.id;
    world.finish().await;
    (id, name)
}

/// The numbers in the database, after one more is added.
fn add(on: impl Fn(&[&str]) -> String, name: &str, number: u32) -> String {
    let sql = format!(
        "CREATE TABLE IF NOT EXISTS t (v int); INSERT INTO t VALUES ({number}); \
         SELECT string_agg(v::text, ',' ORDER BY v) FROM t"
    );
    let psql = "psql -XqAt -h 127.0.0.1 -U \"$POSTGRES_USER\" -d \"$POSTGRES_DB\" -c \"$1\"";
    on(&["exec", name, "sh", "-c", &format!("PGPASSWORD=$POSTGRES_PASSWORD {psql}"), "sh", &sql])
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn a_database_moves_with_its_data_and_back() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let over = |args: &[&str]| there(args).unwrap();
        let (id, name) = postgres(&world).await;
        assert_eq!(add(docker, &name, 1), "1");

        moved(&world, &id, &second.id).await.unwrap();
        assert_eq!(runs(&name), None);
        assert_eq!(add(over, &name, 2), "1,2");
        // The old data is only a copy now, and nothing starts it.
        assert_eq!(volumes_here(&world.environment).len(), 1);
        repair(&world.engine).await.unwrap();
        assert_eq!(runs(&name), None);

        // What was written since comes back with it.
        moved(&world, &id, LOCAL_SERVER).await.unwrap();
        assert!(!runs_there(&name));
        assert_eq!(add(docker, &name, 3), "1,2,3");
        assert_eq!(volumes_there(&world.environment).len(), 1);
        a_day_later(&world).await;
        assert!(volumes_there(&world.environment).is_empty());
        assert!(left(world.cx.db.read(), &id).await.unwrap().is_empty());
        assert_eq!(add(docker, &name, 4), "1,2,3,4");
        docker(&["rm", "-f", &name]);
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn several_that_are_asked_for_at_once_all_move() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let over = |args: &[&str]| there(args).unwrap();
        let (database, name) = postgres(&world).await;
        assert_eq!(add(docker, &name, 1), "1");
        let mut apps = Vec::new();
        for app in ["shop", "blog"] {
            let app = world.app(app).await;
            app.push_text("hello");
            assert_eq!(app.deploy().await.state, DeployState::Ready);
            apps.push(app);
        }

        // As the page of a server does it: all are asked for before the first one begins.
        world.act(MoveService::new(&database, &second.id)).await;
        for app in &apps {
            world.act(MoveService::new(&app.id, &second.id)).await;
        }
        // One that waited too long for its turn comes back a minute later.
        for _ in 0..5 {
            world.finish().await;
            world.team.clock.advance(Duration::from_secs(61));
        }
        end_of_move(&world, &database).await.unwrap();
        for app in &apps {
            end_of_move(&world, &app.id).await.unwrap();
            assert_eq!(server_of(&world, app).await, second.id);
        }
        assert_eq!(add(over, &name, 2), "1,2");
        assert_eq!(runs(&name), None);
        there(&["rm", "-f", &name]).unwrap();
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn a_database_that_cannot_move_keeps_its_data() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let (id, name) = postgres(&world).await;
        assert_eq!(add(docker, &name, 1), "1");
        // Found out only after everything is copied.
        there(&["run", "-d", "--name", &name, "busybox:1.37", "sleep", "600"]).unwrap();
        let error = moved(&world, &id, &second.id).await.unwrap_err();
        assert!(error.contains("already named") || error.contains("old server"), "{error}");
        there(&["rm", "-f", &name]).unwrap();
        assert_eq!(add(docker, &name, 2), "1,2");
        assert!(volumes_there(&world.environment).is_empty());
        assert!(left(world.cx.db.read(), &id).await.unwrap().is_empty());

        // `engine` dies in the middle, and the queue has given up.
        world.act(MoveService::new(&id, &second.id)).await;
        world.work.look().await.unwrap();
        while volumes_there(&world.environment).is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
        world.work.kill();
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.restart_with(second.places.clone());
        end_old(&world.engine).await.unwrap();
        assert!(volumes_there(&world.environment).is_empty());
        world.work.look().await.unwrap();
        for _ in 0..300 {
            if runs(&name) == Some(true) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        sleep(Duration::from_secs(3)).await;
        assert_eq!(add(docker, &name, 3), "1,2,3");
        docker(&["rm", "-f", &name]);
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn an_app_moves_with_its_volumes_and_back() {
    assert!(has_its_own_docker());
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world, "root").await;
        let app = world.app("shop").await;
        app.domain("shop.example.com").await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
        app.push_text("version two");
        let two = app.deploy().await.id;
        let add = |text: &str| {
            let script = format!("echo {text} >> /srv/uploads/list; cat /srv/uploads/list");
            ["exec", &two, "sh", "-c", &script].map(String::from)
        };
        let here = |text: &str| docker(&add(text).each_ref().map(String::as_str));
        let over = |text: &str| there(&add(text).each_ref().map(String::as_str)).unwrap();
        assert_eq!(here("a"), "a");

        // Something is in the way there, which is found out only after the copy.
        there(&["run", "-d", "--name", &two, "busybox:1.37", "sleep", "600"]).unwrap();
        let error = moved(&world, &app.id, &second.id).await.unwrap_err();
        assert!(error.contains("old server"), "{error}");
        there(&["rm", "-f", &two]).unwrap();
        assert_eq!(app.visit("/").await.1, "version two");
        assert_eq!(here("b"), "a\nb");
        assert!(volumes_there(&world.environment).is_empty());

        // As an app that had the folder of a database and was not started again since.
        let volume = format!("{}:/data", volumes_here(&world.environment)[0]);
        let other = format!("other-{two}");
        docker(&["run", "-d", "--name", &other, "-v", &volume, "busybox:1.37", "sleep", "600"]);
        let error = moved(&world, &app.id, &second.id).await.unwrap_err();
        assert!(error.contains("still has its data open"), "{error}");
        assert_eq!(app.visit("/").await.1, "version two");
        docker(&["rm", "-f", &other]);

        let error = moved_half_restored(&world, &app.id, &second.id).await.unwrap_err();
        assert!(error.contains("being restored"), "{error}");
        assert_eq!(app.visit("/").await.1, "version two");
        assert!(volumes_there(&world.environment).is_empty());

        // A backup copies its files, and must find the app where it was until that is over.
        let copying = compose::lock(&app.id).await;
        let backup = async {
            while images_there(&app).is_empty() {
                sleep(Duration::from_millis(200)).await;
            }
            sleep(Duration::from_secs(3)).await;
            assert_eq!(runs(&two), Some(true));
            drop(copying);
        };
        let (done, ()) = tokio::join!(moved(&world, &app.id, &second.id), backup);
        done.unwrap();
        assert_eq!(second.visit("shop.example.com"), "version two");
        assert_eq!(over("c").trim(), "a\nb\nc");
        repair(&world.engine).await.unwrap();
        assert_eq!(runs(&two), None);
        assert_eq!(volumes_here(&world.environment).len(), 1);
        assert_eq!(world.deploy(&one).await.image, None);

        // A stopped one goes back with its data, and starts only when a person wants it.
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        moved(&world, &app.id, LOCAL_SERVER).await.unwrap();
        assert_ne!(runs(&two), Some(true));
        world.act(StartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await.1, "version two");
        assert_eq!(here("d"), "a\nb\nc\nd");
        a_day_later(&world).await;
        assert!(volumes_there(&world.environment).is_empty());
        assert!(!there(&["ps", "-a"]).unwrap().contains(&two));
        assert_eq!(here("e"), "a\nb\nc\nd\ne");
    }));
}

const PROJECT: &str = r#"
services:
  web:
    image: busybox:1.37
    init: true
    command: httpd -f -p 8000 -h /www
    volumes: [ "pages:/www", "./index.html:/www/index.html:ro" ]
    ports: [ "80:8000" ]
    depends_on: { setup: { condition: service_completed_successfully } }
  setup:
    image: busybox:1.37
    command: sh -c 'echo x >> /www/starts; chown 70:71 /www/starts; ln -sf starts /www/link'
    volumes: [ "pages:/www" ]
volumes: { pages: {} }
"#;

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn a_compose_project_moves_with_its_volumes() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let mut stack = Stack::new(PROJECT);
        stack.files.insert("index.html".into(), "hello".into());
        let id = world.act(CreateCompose::new(&world.environment, "shop", stack)).await.id;
        world.remember_images(&id);
        let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
        world.finish().await;
        let row = world.deploy(&deploy).await;
        assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
        let web = format!("{id}-web");
        let look =
            ["exec", &web, "sh", "-c", "cat /www/index.html /www/link; stat -c %u:%g /www/starts"];
        assert_eq!(docker(&look), "hellox\n70:71");

        let error = moved_half_restored(&world, &id, &second.id).await.unwrap_err();
        assert!(error.contains("being restored"), "{error}");
        assert_eq!(runs(&web), Some(true));

        moved(&world, &id, &second.id).await.unwrap();
        assert_eq!(runs(&web), None);
        // Its task ran once more, on the data from before.
        assert_eq!(there(&look).unwrap().trim(), "hellox\nx\n70:71");
        assert_eq!(second.visit("shop.apps.test"), "hello");
        repair(&world.engine).await.unwrap();
        podnest_engine::compose::repair(&world.engine).await.unwrap();
        assert_eq!(runs(&web), None);

        a_day_later(&world).await;
        assert!(volumes_here(&world.environment).is_empty());
        assert_eq!(docker(&["images", "-q", &format!("podnest-app/{id}")]), "");
        moved(&world, &id, LOCAL_SERVER).await.unwrap();
        assert_eq!(docker(&look), "hellox\nx\nx\n70:71");
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "hello");
    });
}

/// After an update that visitors do not notice, they reach a container by a name of its own.
#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn a_compose_project_moves_after_an_update() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        let file = |text: &str| {
            format!(
                "services:\n  web:\n    image: busybox:1.37\n    init: true\n    command: sh -c \
                 'mkdir /www; echo {text} > /www/index.html; httpd -f -h /www'\n    expose: [80]\n"
            )
        };
        let id = world
            .act(CreateCompose::new(&world.environment, "shop", Stack::new(file("one"))))
            .await
            .id;
        world.remember_images(&id);
        let deploy = async || {
            let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
            world.finish().await;
            let row = world.deploy(&deploy).await;
            assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
            row
        };
        deploy().await;
        let mut change = ChangeCompose::new(&id);
        change.compose = Some(file("two").into());
        world.act(change).await;
        let row = deploy().await;
        assert!(row.settings.0["doors"]["web"].is_string(), "{:?}", row.settings);

        moved(&world, &id, &second.id).await.unwrap();
        assert_eq!(second.visit("shop.apps.test"), "two");
        podnest_engine::compose::repair(&world.engine).await.unwrap();
        assert_eq!(second.visit("shop.apps.test"), "two");
    });
}

/// It counts its starts in its volume and shows them, with the password it was given.
fn blog() -> Definition {
    let compose = "services:\n  app:\n    image: busybox:1.37\n    init: true\n    \
         environment: [KEY]\n    volumes: [\"data:/data\"]\n    command:\n      - sh\n      - -c\n      \
         - 'mkdir -p /www; echo \"$$KEY\" >> /data/starts; cp /data/starts /www/index.html; \
         exec httpd -f -p 80 -h /www'\nvolumes: { data: {} }\n";
    let definition = json!({
        "slug": "blog", "name": "Blog", "version": "1",
        "source": { "collection": "dokploy", "path": "p", "commit": "c", "license": "MIT" },
        "variables": [{ "name": "HOST", "make": "domain" }, { "name": "KEY", "make": "password" }],
        "web": [{ "service": "app", "port": 80, "domain": "HOST" }],
        "compose": compose,
    });
    Definition::read(&definition.to_string()).unwrap()
}

#[test]
#[ignore = "needs PODNEST_TEST_SECOND_DOCKER"]
fn a_one_click_service_moves_with_its_data_and_back() {
    assert!(has_its_own_docker());
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "root").await;
        // The first start of `engine` fills the list, so that is done before.
        sleep(Duration::from_secs(1)).await;
        let template = blog();
        let tx = world.cx.db.begin_write().await.unwrap();
        templates::Entity::delete_many().exec(&*tx).await.unwrap();
        let row = templates::ActiveModel {
            id: Set(template_id(&template.slug)),
            slug: Set(template.slug.clone()),
            name: Set(template.name.clone()),
            version: Set(template.version.clone()),
            source: Set("https://example.com".into()),
            license: Set("MIT".into()),
            definition: Set(serde_json::to_string(&template).unwrap()),
            ..Default::default()
        };
        templates::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let mut install = InstallTemplate::new(&world.cx, "blog", &world.environment, "Blog");
        install.apps_domain = Some("apps.test".into());
        let id = world.act(install).await.id;
        world.remember_images(&id);
        world.finish().await;
        let web = format!("{id}-app");
        // The password of each start. It must be the same one everywhere.
        let starts = |text: String| {
            let all: Vec<_> = text.split_whitespace().map(String::from).collect();
            assert!(!all[0].is_empty() && all.iter().all(|one| *one == all[0]), "{all:?}");
            all.len()
        };
        let here = async || starts(world.visit("blog.apps.test", "/").await.unwrap().1);
        assert_eq!(here().await, 1);

        moved(&world, &id, &second.id).await.unwrap();
        assert_eq!(runs(&web), None);
        assert_eq!(starts(second.visit("blog.apps.test")), 2);
        // Only a copy of the data is left here, and nothing starts it.
        assert_eq!(volumes_here(&world.environment).len(), 1);
        repair(&world.engine).await.unwrap();
        podnest_engine::compose::repair(&world.engine).await.unwrap();
        assert_eq!(runs(&web), None);

        moved(&world, &id, LOCAL_SERVER).await.unwrap();
        assert!(!runs_there(&web));
        assert_eq!(here().await, 3);
        a_day_later(&world).await;
        assert!(volumes_there(&world.environment).is_empty());
        assert_eq!(here().await, 3);
    });
}

struct All(Arc<Engine>);

#[async_trait::async_trait]
impl Hosts for All {
    async fn host(&self, server_id: &str) -> Answer<Arc<dyn Host>> {
        self.0.servers.host(server_id).await
    }
}

/// Opens a tunnel and asks PostgreSQL for TLS. Returns the status of the tunnel and the answer.
async fn ask_through_tunnel(address: &str, path: &str) -> (String, Option<u8>) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let ask = format!(
        "GET {path} HTTP/1.1\r\nHost: engine\r\nConnection: upgrade\r\nUpgrade: tcp\r\n\r\n"
    );
    stream.write_all(ask.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let status = String::from_utf8(head).unwrap().split(' ').nth(1).unwrap().to_owned();
    if status != "101" {
        return (status, None);
    }
    stream.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await.unwrap();
    (status, Some(stream.read_u8().await.unwrap()))
}

#[test]
fn a_tunnel_reaches_a_database_on_a_second_server() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world, "deploy").await;
        let new = NewDatabase {
            environment_id: world.environment.clone(),
            server_id: second.id.clone(),
            name: "Far DB".into(),
            engine: "postgres".into(),
            version: Some("17-alpine".into()),
            ..Default::default()
        };
        let id = world.act(CreateDatabase::new(new).unwrap()).await.id;
        world.finish().await;

        let servers = Arc::new(All(world.engine.clone()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let routes = tunnel::routes(servers, Default::default());
        tokio::spawn(async { axum::serve(listener, routes).await });
        let (_, found) =
            podnest_actions::areas::databases::connection(world.cx.db.read(), &id).await.unwrap();
        assert_eq!(found.server_id, second.id);
        let path = |server: &str| {
            let (name, environment) = (&found.host, &world.environment);
            format!(
                "/servers/{server}/databases/{id}/tunnel?name={name}&environment_id={environment}&port=5432"
            )
        };
        let (status, answer) = ask_through_tunnel(&address, &path(&second.id)).await;
        assert_eq!((status.as_str(), answer), ("101", Some(b'N')));
        assert_eq!(ask_through_tunnel(&address, &path("srv_missing")).await.0, "404");

        docker(&["stop", "-t", "1", &second.machine.name]);
        let (status, _) = ask_through_tunnel(&address, &path(&second.id)).await;
        assert_eq!(status, "409");
    });
}
