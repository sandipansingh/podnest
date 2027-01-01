//! Whole deploys of one app to three servers. How visitors are shared is in `spread_routes.rs`.
//!
//! They need two more Dockers, see `more_dockers`, because the same container has the same name on
//! every server.

mod machine;
mod world;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::TcpListener,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use machine::{CADDY, Elsewhere, IMAGE, Machine, more_dockers};
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        audit::{BinKind, KEPT_MS, PurgeItem},
        backups::GO_BACK,
        copies::ChangeEnvironment,
        deploys::{RestartApp, Rollback, StartApp, StopApp, WAKE},
        environments::CreateEnvironment,
        make_room::Rules,
        moves::MoveService,
        ports::{SetPorts, WantedPort},
        servers::{AddServer, CheckServer},
        services::DeleteService,
        spread::{CopyState, Spread, State, ask, is_leaving, keys, states},
    },
};
use podnest_core::Secret;
use podnest_db::{
    entities::{environments, jobs, services},
    kinds::DeployState,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::EntityTrait,
    testing::both,
};
use podnest_engine::{
    make_room::make_room, purge::try_again, repair::repair, servers::Places, spread::look,
};
use serde_json::json;
use tokio::time::sleep;
use world::{App, SITE, World, docker, make_room_rules, run, runs};

struct Server {
    id: String,
    machine: Machine,
    elsewhere: Elsewhere,
    caddy: String,
    network: String,
    environments: Vec<String>,
}

impl Server {
    /// Two more servers, added and checked like a person does.
    async fn two(world: &mut World, folder: &Path) -> [Self; 2] {
        let elsewhere = more_dockers();
        assert!(elsewhere.len() >= 2, "this test needs PODNEST_TEST_MORE_DOCKERS");
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let shared = [format!("{0}:{0}", folder.display())];
        let place = |name: &str| folder.join(name).join("{host}").to_str().unwrap().to_owned();
        let name = format!("podnest-test-{port}");
        let hosts = ["127.0.0.2", "127.0.0.3"];
        let places = Places {
            caddy: format!("{name}-caddy"),
            network: format!("{name}-network"),
            run: place("run"),
            data: place("data"),
            gate: place("gate"),
            web: "127.0.0.1:1".into(),
            ports: format!("-p {port}:443"),
            check_ports: String::new(),
            fronts: hosts
                .iter()
                .zip(&elsewhere)
                .map(|(host, there)| ((*host).to_owned(), format!("{}:{port}", there.address)))
                .collect(),
        };
        world.restart_with(places.clone());
        let mut servers = Vec::new();
        for (host, elsewhere) in hosts.into_iter().zip(elsewhere) {
            for image in [IMAGE, CADDY] {
                if elsewhere.docker(&["image", "inspect", image]).is_err() {
                    elsewhere.docker(&["pull", "-q", image]).unwrap();
                }
            }
            let machine = Machine::start_at(host, &elsewhere.socket, &[], &shared).await;
            let key: Secret = machine.login("root").await.private_key;
            let add = AddServer::new(None, host, host, machine.port.into(), "root", Some(key));
            let id = world.act(add.unwrap()).await.id;
            world.act(CheckServer { id: id.clone() }).await;
            servers.push(Self {
                id,
                machine,
                elsewhere,
                caddy: places.caddy.clone(),
                network: places.network.clone(),
                environments: vec![world.environment.clone()],
            });
        }
        world.finish().await;
        servers.try_into().ok().unwrap()
    }

    /// `None` if it has no such container.
    fn runs(&self, container: &str) -> Option<bool> {
        let state = self.elsewhere.docker(&["inspect", "-f", "{{.State.Running}}", container]);
        state.ok().map(|state| state == "true")
    }

    fn images(&self, app: &App<'_>) -> usize {
        let name = format!("podnest-app/{}", app.id);
        self.elsewhere.docker(&["images", "-q", &name]).unwrap().lines().count()
    }

    /// Its SSH and its Caddy are gone, and nothing is left but the app that nobody can reach.
    fn go_away(&self) {
        docker(&["stop", "-t", "1", &self.machine.name]);
        self.elsewhere.docker(&["stop", "-t", "1", &self.caddy]).unwrap();
    }

    async fn come_back(&self) {
        docker(&["start", &self.machine.name]);
        self.elsewhere.docker(&["start", &self.caddy]).unwrap();
        self.machine.wait().await;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let run = |args: &[&str]| self.elsewhere.docker(args).unwrap_or_default();
        run(&["rm", "-fv", &self.caddy]);
        for environment in &self.environments {
            let label = format!("label=dev.podnest.environment={environment}");
            for id in run(&["ps", "-aq", "--filter", &label]).split_whitespace() {
                run(&["rm", "-fv", id]);
            }
            run(&["network", "rm", &format!("podnest-{environment}")]);
        }
        run(&["network", "rm", &self.network]);
    }
}

/// One more environment in the project of the world.
async fn staging(world: &World) -> String {
    let home = environments::Entity::find_by_id(&world.environment).one(world.cx.db.read()).await;
    let project = home.unwrap().unwrap().project_id;
    let id = world.act(CreateEnvironment::new(project, "staging")).await.id;
    world.more.lock().unwrap().push(id.clone());
    id
}

async fn seen(world: &World, app: &App<'_>) -> BTreeMap<String, CopyState> {
    states(world.cx.db.read(), &app.id).await.unwrap()
}

/// What visitors get now. Each copy gets some of them.
async fn answers(app: &App<'_>) -> BTreeSet<String> {
    let mut answers = BTreeSet::new();
    for _ in 0..30 {
        let (status, text) = app.visit("/").await;
        answers.insert(format!("{status} {}", text.trim()));
    }
    answers
}

async fn until_answers(app: &App<'_>, wanted: &[&str]) {
    let wanted: BTreeSet<String> = wanted.iter().map(|text| format!("200 {text}")).collect();
    let start = Instant::now();
    loop {
        let now = answers(app).await;
        if now == wanted {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{now:?}, not {wanted:?}");
    }
}

/// Makes each copy of a version say where it is.
fn name_copies(servers: &[Server; 2], deploy: &str) {
    let say = |name: &str| format!("echo {name} > /app/www/index.html");
    docker(&["exec", deploy, "sh", "-c", &say("own")]);
    for (server, name) in servers.iter().zip(["b", "c"]) {
        server.elsewhere.docker(&["exec", deploy, "sh", "-c", &say(name)]).unwrap();
    }
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn a_copy_that_does_not_answer_does_not_hold_up_other_apps() {
    run(async {
        let mut world = World::new().await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let app = world.app("shop").await;
        app.push_text("version one");
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        world.act(Spread::new(&app.id, [&servers[0].id])).await;
        world.finish().await;
        let other = world.app("other").await;
        other.push_text("hello");

        let slow = SITE.replace("CMD ", "CMD sleep 5; ");
        assert_ne!(slow, SITE);
        app.push(&[("Dockerfile", &slow), ("www/index.html", "version two")]);
        let two = app.queue().await;
        let look = async || {
            world.work.look().await.unwrap();
            sleep(Duration::from_millis(100)).await;
        };
        while servers[0].runs(&two) != Some(true) {
            look().await;
        }
        servers[0].elsewhere.docker(&["pause", &two]).unwrap();
        let id = other.queue().await;
        let start = Instant::now();
        while world.deploy(&id).await.state != DeployState::Ready {
            assert!(start.elapsed() < Duration::from_secs(40), "it waits for the copy");
            look().await;
        }
        assert_eq!(world.deploy(&two).await.state, DeployState::Checking);
        servers[0].elsewhere.docker(&["unpause", &two]).unwrap();
        world.finish().await;
        assert_eq!(world.deploy(&two).await.state, DeployState::Ready);
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn an_app_runs_on_three_servers() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let folder = tempfile::tempdir().unwrap();
        let mut servers = Server::two(&mut world, folder.path()).await;
        let staging = staging(&world).await;
        servers.iter_mut().for_each(|server| server.environments.push(staging.clone()));
        let [b, c] = &servers;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);

        // Copies of the version that is live already.
        world.act(Spread::new(&app.id, [&b.id, &c.id])).await;
        world.finish().await;
        let states = seen(&world, &app).await;
        assert!(states.len() == 2, "{states:?}");
        assert!(states.values().all(|copy| copy.state == State::Running), "{states:?}");
        // Each copy knows its own server. Here a server is named like its address.
        for (server, name) in servers.iter().zip(["127.0.0.2", "127.0.0.3"]) {
            let env = ["exec", &one.id, "printenv", "PODNEST_SERVER"];
            assert_eq!(server.elsewhere.docker(&env).unwrap(), name);
        }
        name_copies(&servers, &one.id);
        until_answers(&app, &["own", "b", "c"]).await;

        // A deploy loses no visitor, and all copies change with it.
        let end = Arc::new(AtomicBool::new(false));
        let visits = async {
            let mut answers = BTreeMap::<String, u32>::new();
            while !end.load(Ordering::Relaxed) {
                let (status, text) = app.visit("/").await;
                *answers.entry(format!("{status} {}", text.trim())).or_default() += 1;
            }
            answers
        };
        app.push_text("version two");
        let deploy = async {
            let two = app.deploy().await;
            sleep(Duration::from_secs(1)).await;
            end.store(true, Ordering::Relaxed);
            two
        };
        let (two, visits) = tokio::join!(deploy, visits);
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert!(visits.keys().all(|answer| answer.starts_with("200 ")), "{visits:?}");
        assert_eq!(answers(&app).await, ["200 version two".to_owned()].into());
        assert!(servers.iter().all(|server| server.runs(&two.id) == Some(true)));
        // The old one finishes its requests, also when repair looks meanwhile.
        repair(&world.engine).await.unwrap();
        assert!(servers.iter().all(|server| server.runs(&one.id) == Some(true)));
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert!(servers.iter().all(|server| server.runs(&one.id) == Some(false)));

        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert!(servers.iter().all(|server| server.runs(&one.id) == Some(true)));
        name_copies(&servers, &one.id);
        until_answers(&app, &["own", "b", "c"]).await;

        // Who opens the address of an old version gets it from the app's own server.
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert!(
            runs(&two.id) == Some(false)
                && servers.iter().all(|it| it.runs(&two.id) == Some(false))
        );
        let tx = world.cx.db.begin_write().await.unwrap();
        let visit = NewJob {
            kind: JobKind::Wake,
            payload: json!({ "handler": WAKE, "deploy_id": two.id }),
            server_id: LOCAL_SERVER.into(),
            group_key: None,
            run_at_ms: 0,
        };
        enqueue(&tx, visit).await.unwrap();
        tx.commit().await.unwrap();
        world.finish().await;
        assert_eq!(runs(&two.id), Some(true));
        assert!(servers.iter().all(|server| server.runs(&two.id) == Some(false)));

        // Somebody removes one by hand.
        b.elsewhere.docker(&["rm", "-f", &one.id]).unwrap();
        until_answers(&app, &["own", "c"]).await;
        look(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(b.runs(&one.id), Some(true));

        // The copies follow the app to another environment, which has a network of its own.
        world.act(ChangeEnvironment { service_id: app.id.clone(), environment_id: staging }).await;
        world.finish().await;
        name_copies(&servers, &one.id);
        until_answers(&app, &["own", "b", "c"]).await;

        // Back to one server.
        world.act(Spread::new(&app.id, [&c.id])).await;
        world.finish().await;
        world.act(Spread::new(&app.id, Vec::<String>::new())).await;
        world.finish().await;
        until_answers(&app, &["own"]).await;
        assert!(seen(&world, &app).await.is_empty());
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        for server in &servers {
            assert_eq!((server.runs(&one.id), server.runs(&two.id)), (None, None));
            assert_eq!(server.images(&app), 0);
        }
        assert!(keys(&world.engine.cx, world.engine.cx.db.read()).await.unwrap().is_empty());
        until_answers(&app, &["own"]).await;
    }));
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn a_lost_server_gets_the_newest_version_when_it_is_back() {
    run(async {
        let mut world = World::new().await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let [b, c] = &servers;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        world.act(Spread::new(&app.id, [&b.id, &c.id])).await;
        world.finish().await;
        name_copies(&servers, &one.id);
        until_answers(&app, &["own", "b", "c"]).await;

        b.go_away();
        until_answers(&app, &["own", "c"]).await;
        look(&world.engine).await.unwrap();
        assert_eq!(seen(&world, &app).await[&b.id].state, State::Away);

        // The others go on without it.
        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        let log = world.log(&two.id).await.join("\n");
        assert!(log.contains("127.0.0.2 does not answer"), "{log}");
        assert!(log.contains("It answers on 127.0.0.3"), "{log}");
        until_answers(&app, &["version two"]).await;

        // It comes back with the old version, which nobody may see.
        b.come_back().await;
        assert_eq!(b.runs(&one.id), Some(true));
        sleep(Duration::from_secs(4)).await;
        assert_eq!(answers(&app).await, ["200 version two".to_owned()].into());
        look(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(b.runs(&two.id), Some(true));
        name_copies(&servers, &two.id);
        until_answers(&app, &["own", "b", "c"]).await;
        repair(&world.engine).await.unwrap();
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!(b.runs(&one.id), Some(false));

        // The server works, but nobody lets visitors in.
        c.elsewhere.docker(&["stop", "-t", "1", &c.caddy]).unwrap();
        look(&world.engine).await.unwrap();
        let copy = seen(&world, &app).await.remove(&c.id).unwrap();
        assert_eq!(copy.state, State::Failed);
        assert!(copy.problem.unwrap().contains("port 443 of 127.0.0.3"));
        c.elsewhere.docker(&["start", &c.caddy]).unwrap();
        until_answers(&app, &["own", "b", "c"]).await;
        look(&world.engine).await.unwrap();
        assert_eq!(seen(&world, &app).await[&c.id].state, State::Running);

        // It loses its copy while it is away. The app leaves it when it is back.
        b.go_away();
        world.act(Spread::new(&app.id, [&c.id])).await;
        world.finish().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!(b.runs(&two.id), Some(true));
        assert!(is_leaving(world.cx.db.read(), &app.id).await.unwrap());
        b.come_back().await;
        world.team.clock.advance(Duration::from_secs(5 * 60 + 1));
        world.finish().await;
        assert_eq!(b.runs(&two.id), None);
        assert!(!is_leaving(world.cx.db.read(), &app.id).await.unwrap());
    });
}

/// Gives up all versions that may go, as if the disk of this server was full whatever is on it.
async fn clean(world: &World, server_id: &str) {
    while make_room(&world.engine, server_id, false).await.unwrap().versions > 0 {}
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn a_full_disk_on_one_server_costs_no_server_what_it_needs() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let [b, c] = &servers;
        let app = world.app("shop").await;
        app.push_text("version 1");
        let mut all = vec![app.deploy().await];
        world.act(Spread::new(&app.id, [&b.id, &c.id])).await;
        world.finish().await;
        for number in 2..=4 {
            app.push_text(&format!("version {number}"));
            all.push(app.deploy().await);
            assert_eq!(all[number - 1].state, DeployState::Ready);
        }
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        let image = |number: usize| all[number - 1].image.clone().unwrap();
        let own = || [1, 2, 3, 4].map(|it| !docker(&["images", "-q", &image(it)]).is_empty());
        let on = |server: &Server| {
            let has = |it| server.elsewhere.docker(&["images", "-q", &image(it)]).unwrap();
            [1, 2, 3, 4].map(|it| !has(it).is_empty())
        };
        assert_eq!((own(), on(b), on(c)), ([true; 4], [true; 4], [true; 4]));

        // The disk of one copy is full while the other server is away.
        make_room_rules(&world.cx, Rules { percent: 0, ..Rules::default() }).await;
        c.go_away();
        clean(&world, &b.id).await;
        let last_two = [false, false, true, true];
        assert_eq!((own(), on(b)), (last_two, last_two));
        assert!(b.runs(&all[3].id) == Some(true) && c.runs(&all[3].id) == Some(true));

        // It goes on when it is back, and gives up the same versions.
        c.come_back().await;
        until_answers(&app, &["version 4"]).await;
        clean(&world, &c.id).await;
        assert_eq!(on(c), last_two);
        clean(&world, LOCAL_SERVER).await;
        assert_eq!((own(), on(b), on(c)), (last_two, last_two, last_two));

        // Each server can start the live version again from what it has.
        for server in &servers {
            server.elsewhere.docker(&["rm", "-f", &all[3].id]).unwrap();
        }
        look(&world.engine).await.unwrap();
        world.finish().await;
        assert!(servers.iter().all(|server| server.runs(&all[3].id) == Some(true)));
        name_copies(&servers, &all[3].id);
        until_answers(&app, &["own", "b", "c"]).await;

        // And all of them can go back.
        world.act(Rollback { deploy_id: all[2].id.clone() }).await;
        world.finish().await;
        assert!(servers.iter().all(|server| server.runs(&all[2].id) == Some(true)));
        name_copies(&servers, &all[2].id);
        until_answers(&app, &["own", "b", "c"]).await;
    }));
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn a_version_that_does_not_work_on_one_server_does_not_go_live() {
    run(async {
        let mut world = World::new().await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let [b, _] = &servers;
        let mail = world.app("mail").await;
        mail.push_text("mail");
        assert_eq!(mail.deploy().await.state, DeployState::Ready);
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        world.act(Spread::new(&app.id, [&b.id])).await;
        world.finish().await;

        // It needs another app, which is only on the app's own server. With the dot, because this
        // nslookup otherwise adds the domain of the computer's network, such as GitHub's.
        let needs = SITE.replace("CMD ", "CMD nslookup mail. >/dev/null || exit 3; ");
        assert_ne!(needs, SITE);
        app.push(&[("Dockerfile", &needs), ("www/index.html", "version two")]);
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Failed);
        let reason = two.reason.unwrap();
        assert!(reason.starts_with("On 127.0.0.2: "), "{reason}");
        until_answers(&app, &["version one"]).await;
        assert_eq!((runs(&two.id), b.runs(&two.id)), (None, None));
        assert_eq!(b.runs(&one.id), Some(true));
        assert_eq!(b.images(&app), 1);

        // On one server it works. A new copy of it then gets no visitors, and says why.
        world.act(Spread::new(&app.id, Vec::<String>::new())).await;
        world.finish().await;
        let three = app.deploy().await;
        assert_eq!(three.state, DeployState::Ready, "{:?}", three.reason);
        world.act(Spread::new(&app.id, [&b.id])).await;
        world.finish().await;
        let copy = seen(&world, &app).await.remove(&b.id).unwrap();
        assert_eq!(copy.state, State::Failed);
        assert!(copy.problem.unwrap().contains("stopped right after it started"));
        assert_eq!(b.runs(&three.id), None);
        until_answers(&app, &["version two"]).await;
        // It is not tried again and again.
        look(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(b.runs(&three.id), None);
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn copies_stop_and_start_with_their_app() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let [b, c] = &servers;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        world.act(Spread::new(&app.id, [&b.id, &c.id])).await;
        world.finish().await;
        until_answers(&app, &["version one"]).await;
        let both_run =
            |deploy: &str, is: bool| servers.iter().all(|server| server.runs(deploy) == Some(is));

        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        assert!(both_run(&one.id, false));
        // Nothing wakes them, whoever looks.
        look(&world.engine).await.unwrap();
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert!(both_run(&one.id, false));
        assert_ne!(app.visit("/").await.0, 200);

        // One that was out of reach at that time stops later.
        b.elsewhere.docker(&["start", &one.id]).unwrap();
        repair(&world.engine).await.unwrap();
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert!(both_run(&one.id, false));

        world.act(StartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert!(both_run(&one.id, true));
        assert_eq!(seen(&world, &app).await.len(), 2);
        name_copies(&servers, &one.id);
        until_answers(&app, &["own", "b", "c"]).await;

        // A restart is one for all of them.
        let started = |server: &Server| {
            let format = "{{.State.StartedAt}}";
            server.elsewhere.docker(&["inspect", "-f", format, &one.id]).unwrap()
        };
        let before = [started(b), started(c)];
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert!(both_run(&one.id, true));
        assert!(before[0] != started(b) && before[1] != started(c));
        name_copies(&servers, &one.id);
        until_answers(&app, &["own", "b", "c"]).await;

        // While the app goes back with its database, nobody starts a copy that could write to it.
        let tx = world.cx.db.begin_write().await.unwrap();
        let back = NewJob {
            kind: JobKind::Restore,
            payload: json!({ "handler": GO_BACK, "service_id": app.id }),
            server_id: LOCAL_SERVER.into(),
            group_key: None,
            run_at_ms: i64::MAX,
        };
        let back = enqueue(&tx, back).await.unwrap();
        tx.commit().await.unwrap();
        b.elsewhere.docker(&["rm", "-f", &one.id]).unwrap();
        look(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(b.runs(&one.id), None);
        // Not even if it is asked for.
        let service = services::Entity::find_by_id(&app.id).one(world.cx.db.read()).await;
        let tx = world.cx.db.begin_write().await.unwrap();
        ask(&world.cx, &tx, &service.unwrap().unwrap()).await.unwrap();
        tx.commit().await.unwrap();
        world.finish().await;
        assert_eq!(b.runs(&one.id), None);
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_by_id(&back).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        look(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(b.runs(&one.id), Some(true));
    }));
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn leaving_a_server_removes_nothing_that_a_move_needs() {
    run(async {
        let mut world = World::new().await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let [b, c] = &servers;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await;
        let none = Vec::<String>::new;
        let is_leaving = async || is_leaving(world.cx.db.read(), &app.id).await.unwrap();

        // The app moves to a server at the moment when its copy leaves it.
        world.act(Spread::new(&app.id, [&b.id])).await;
        world.finish().await;
        world.act(Spread::new(&app.id, none())).await;
        world.finish().await;
        world.act(MoveService::new(&app.id, &b.id)).await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert!(!is_leaving().await);
        assert_eq!((b.runs(&one.id), b.images(&app)), (Some(true), 1));

        // Visitors still come to a server that the app moved away from. A copy that leaves it takes
        // nothing away from them.
        world.act(MoveService::new(&app.id, &c.id)).await;
        world.finish().await;
        assert_eq!((b.runs(&one.id), c.runs(&one.id)), (Some(true), Some(true)));
        world.act(Spread::new(&app.id, [&b.id])).await;
        world.finish().await;
        world.act(Spread::new(&app.id, none())).await;
        world.finish().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!((b.runs(&one.id), b.images(&app)), (Some(true), 1));
        assert!(is_leaving().await);
        world.team.clock.advance(Duration::from_secs(25 * 60 * 60));
        world.finish().await;
        assert_eq!((b.runs(&one.id), b.images(&app)), (None, 0));
        assert!(!is_leaving().await);
        assert_eq!(c.runs(&one.id), Some(true));
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn emptying_the_bin_removes_an_app_from_all_of_its_servers() {
    run(async {
        let mut world = World::new().await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let [b, c] = &servers;
        let (gone, stay) = (world.app("gone").await, world.app("stay").await);
        let mut deploys = Vec::new();
        for app in [&gone, &stay] {
            app.push_text("version one");
            deploys.push(app.deploy().await.id);
            world.act(Spread::new(&app.id, [&b.id, &c.id])).await;
        }
        world.finish().await;
        gone.push_text("version two");
        assert_eq!(gone.deploy().await.state, DeployState::Ready);
        world.act(DeleteService { id: gone.id.clone() }).await;
        world.finish().await;
        // In the bin it can still come back.
        assert_eq!((b.images(&gone), c.images(&gone)), (2, 2));

        // One of the servers is away when the bin is emptied.
        b.go_away();
        world.team.clock.advance(Duration::from_millis(KEPT_MS as u64));
        let row = services::Entity::find_by_id(&gone.id).one(world.cx.db.read()).await;
        let deleted_at = row.unwrap().unwrap().deleted_at.unwrap();
        let bin = PurgeItem { kind: BinKind::Service, id: gone.id.clone(), deleted_at };
        world.act(bin).await;
        world.finish().await;
        assert_eq!((b.images(&gone), c.images(&gone)), (2, 0));
        assert_eq!(c.runs(&deploys[0]), None);

        b.come_back().await;
        world.team.clock.advance(Duration::from_secs(60 * 60));
        try_again(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!((b.images(&gone), b.runs(&deploys[0])), (0, None));
        for server in &servers {
            assert_eq!((server.images(&stay), server.runs(&deploys[1])), (1, Some(true)));
        }
    });
}

#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn each_server_runs_as_many_copies_as_the_app_has() {
    run(async {
        let mut world = World::new().await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let [b, _] = &servers;
        let app = world.app("shop").await;
        app.set("copies", json!(2)).await;
        app.push_text("hello");
        let one = app.deploy().await;
        world.act(Spread::new(&app.id, [&b.id])).await;
        world.finish().await;
        let second = format!("{}-2", one.id);
        assert_eq!((b.runs(&one.id), b.runs(&second)), (Some(true), Some(true)));
        assert_eq!(seen(&world, &app).await[&b.id].state, State::Running);
        let say = |name: &str| format!("echo {name} > /app/www/index.html");
        let every = [("own", &one.id), ("own2", &second)];
        for (name, container) in every {
            docker(&["exec", container, "sh", "-c", &say(name)]);
        }
        for (name, container) in [("b", &one.id), ("b2", &second)] {
            b.elsewhere.docker(&["exec", container, "sh", "-c", &say(name)]).unwrap();
        }
        until_answers(&app, &["own", "own2", "b", "b2"]).await;

        // Only the one that is gone is made again.
        b.elsewhere.docker(&["rm", "-f", &second]).unwrap();
        until_answers(&app, &["own", "own2", "b"]).await;
        look(&world.engine).await.unwrap();
        world.finish().await;
        until_answers(&app, &["own", "own2", "b", "hello"]).await;

        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!((b.runs(&one.id), b.runs(&second)), (Some(false), Some(false)));
        world.act(Spread::new(&app.id, Vec::<String>::new())).await;
        world.finish().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!((b.runs(&one.id), b.runs(&second)), (None, None));
        assert_eq!(b.images(&app), 0);
    });
}

/// Another program may have the same port there, and the page only names the app's own server.
#[test]
#[ignore = "needs PODNEST_TEST_MORE_DOCKERS"]
fn only_the_own_server_opens_the_ports_of_an_app() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let folder = tempfile::tempdir().unwrap();
        let servers = Server::two(&mut world, folder.path()).await;
        let app = world.app("shop").await;
        let port = TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        let port = WantedPort { container: 8080, server: Some(port), ..Default::default() };
        world.act(SetPorts { service_id: app.id.clone(), ports: vec![port] }).await;
        world.act(Spread::new(&app.id, servers.each_ref().map(|server| &server.id))).await;
        app.push_text("hello");
        let row = app.deploy().await;
        assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
        let ports = ["inspect", "-f", "{{len .HostConfig.PortBindings}}", &row.id];
        assert_eq!(docker(&ports).trim(), "1");
        for server in &servers {
            assert_eq!(server.runs(&row.id), Some(true));
            assert_eq!(server.elsewhere.docker(&ports).unwrap(), "0");
        }
    }));
}
