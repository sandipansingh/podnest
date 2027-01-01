//! Cleaning up a project before it goes to another team, and the move itself. These tests need
//! Docker.

mod world;

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use podnest_actions::{
    Actor, LOCAL_SERVER, Outcome, ROLE_OWNER,
    areas::{
        compose::{CreateCompose, Stack},
        deploys::{CreateDeploy, Rollback},
        env_vars::CreateEnvVar,
        team_moves::{MoveProject, PrepareMove, is_private, look},
    },
    run as act,
    testing::Team,
};
use podnest_core::{Secret, new_id};
use podnest_db::{
    entities::{environments, members, servers, service_servers, settings},
    kinds::{DeployState, ScopeType, ServerKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    values::Json,
};
use podnest_engine::{
    network::{Reach, next_subnet},
    team_moves::prepare,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use world::{World, docker, run, runs};

/// Somebody visits the app until this is true.
static DONE: AtomicBool = AtomicBool::new(false);

struct Client {
    team: Team,
    boss: Actor,
    project: String,
}

impl Client {
    /// Another team, whose Owner is also the Owner of the first one.
    async fn new(world: &World) -> Self {
        let team = Team::add(&world.cx, "client").await;
        let boss = world.team.owner.clone();
        let tx = world.cx.db.begin_write().await.unwrap();
        members::Entity::insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(team.id.clone()),
            user_id: Set(boss.id.clone()),
            role_id: Set(ROLE_OWNER.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let project = environment(world).await.project_id;
        Self { team, boss, project }
    }

    fn away(&self) -> MoveProject {
        MoveProject { project_id: self.project.clone(), team_id: self.team.id.clone() }
    }

    async fn prepare(&self, world: &World) {
        world
            .act(PrepareMove { project_id: self.project.clone(), team_id: self.team.id.clone() })
            .await;
        world.finish().await;
        let look = look(&world.cx, &self.boss, &self.away()).await.unwrap();
        assert_eq!((look.prepare, look.problem, look.blockers), (None, None, vec![]));
    }
}

async fn environment(world: &World) -> environments::Model {
    let row = environments::Entity::find_by_id(&world.environment).one(world.cx.db.read());
    row.await.unwrap().unwrap()
}

/// A server that never answers.
async fn far_server(world: &World, status: &str, team: Option<&str>) -> String {
    let (server, tx) = (new_id("srv"), world.cx.db.begin_write().await.unwrap());
    servers::Entity::insert(servers::ActiveModel {
        id: Set(server.clone()),
        team_id: Set(team.map(str::to_owned)),
        name: Set("away".into()),
        kind: Set(ServerKind::Ssh),
        status: Set(status.into()),
        host: Set(Some("192.0.2.1".into())),
        port: Set(Some(22)),
        username: Set(Some("root".into())),
        roles: Set(Json(json!(["apps"]))),
        builds_at_once: Set(1),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    server
}

fn range(world: &World) -> String {
    let network = format!("podnest-{}", world.environment);
    docker(&["network", "inspect", "-f", "{{(index .IPAM.Config 0).Subnet}}", &network])
}

fn started(container: &str) -> String {
    docker(&["inspect", "-f", "{{.Id}} {{.State.StartedAt}}", container])
}

#[test]
fn the_ranges_that_reach_the_private_network_are_known() {
    let mut taken = Vec::new();
    while let Ok(subnet) = next_subnet(&taken, Reach::Internet) {
        assert!(!is_private(&subnet), "{subnet}");
        taken.push(subnet);
    }
    let strict = taken.len();
    while let Ok(subnet) = next_subnet(&taken, Reach::PrivateNetwork) {
        assert!(is_private(&subnet), "{subnet}");
        taken.push(subnet);
    }
    assert!(strict > 500 && taken.len() > strict + 500);
}

#[test]
fn a_project_goes_to_another_team_while_it_runs() {
    run(async {
        let world = World::new().await;
        let client = Client::new(&world).await;
        let shared = |value: &str| {
            CreateEnvVar::new(ScopeType::Team, &world.team.id, "MAIL_KEY", Secret::from(value))
        };
        let app = world.app("shop").await;
        world.act(shared("agency-mail-key")).await;
        app.push_text("one");
        let one = app.deploy().await;
        // The way out that the list tells: a value of its own.
        app.env("MAIL_KEY", "client-mail-key").await;
        app.push_text("two");
        let two = app.deploy().await;
        let stack = Stack::new(
            "services:\n  web:\n    image: busybox:stable\n    command: sleep 3600\n  \
             api:\n    image: busybox:stable\n    \
             command: sh -c 'echo ok > /tmp/index.html; httpd -f -p 8000 -h /tmp'\n",
        );
        let wiki = world.act(CreateCompose::new(&world.environment, "wiki", stack)).await.id;
        world.remember_images(&wiki);
        let own = Secret::from("client-mail-key");
        world.act(CreateEnvVar::new(ScopeType::Service, &wiki, "MAIL_KEY", own)).await;
        world.act(CreateDeploy::new(&wiki, None)).await;
        world.finish().await;
        let label = format!("label=dev.podnest.service={wiki}");
        let web = || {
            let web = "label=dev.podnest.compose=web";
            docker(&["ps", "-q", "--filter", &label, "--filter", web])
        };
        assert_eq!(docker(&["exec", &web(), "wget", "-qO-", "http://api:8000"]), "ok");

        assert!(is_private(&range(&world)));
        // The last version still finishes its requests.
        let refused = act(&world.cx, &client.boss, client.away()).await.err().unwrap();
        assert!(refused.public_message().contains("going on"), "{refused}");
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        let refused = act(&world.cx, &client.boss, client.away()).await.err().unwrap();
        assert!(refused.public_message().contains("Prepare"), "{refused}");

        // Somebody visits all the time.
        let before = (started(&two.id), started(&web()));
        let longest = {
            let visits = async {
                let (mut last, mut longest) = (Instant::now(), Duration::ZERO);
                loop {
                    let visit = tokio::time::timeout(
                        Duration::from_secs(2),
                        world.visit("shop.apps.test", "/"),
                    );
                    if visit.await.is_ok_and(|answer| {
                        answer.is_ok_and(|answer| answer == (200, "two".into()))
                    }) {
                        longest = longest.max(last.elapsed());
                        last = Instant::now();
                    }
                    if last.elapsed() > Duration::from_secs(60) {
                        return longest.max(last.elapsed());
                    }
                    if DONE.load(Ordering::Relaxed) {
                        return longest;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            let work = async {
                client.prepare(&world).await;
                tokio::time::sleep(Duration::from_millis(200)).await;
                DONE.store(true, Ordering::Relaxed);
            };
            tokio::join!(visits, work).0
        };
        eprintln!("the longest time without an answer: {longest:?}");
        assert!(longest < Duration::from_secs(15), "{longest:?}");

        // Nothing was started again, and everything is where it was.
        assert_eq!((started(&two.id), started(&web())), before);
        assert!(!is_private(&range(&world)));
        assert_eq!(environment(&world).await.network_subnet, Some(range(&world)));
        assert_eq!(docker(&["exec", &web(), "wget", "-qO-", "http://api:8000"]), "ok");

        // Nobody can go back to the version with the value of the old team.
        assert_eq!(runs(&one.id), None);
        assert_eq!(docker(&["images", "-q", one.image.as_deref().unwrap()]), "");
        let row = world.deploy(&one.id).await;
        assert_eq!((row.state, row.env_sealed, row.image), (DeployState::Canceled, None, None));

        world.act(client.away()).await;
        assert_eq!(app.visit("/").await, (200, "two".into()));
        assert_eq!((started(&two.id), started(&web())), before);
        let back = Rollback { deploy_id: one.id.clone() };
        assert!(act(&world.cx, &client.boss, back).await.is_err());

        // The new team deploys, in the same network, with its own shared values.
        let theirs = CreateEnvVar::new(
            ScopeType::Team,
            &client.team.id,
            "THEIRS",
            Secret::from("client-shared"),
        );
        world.act(theirs).await;
        app.push_text("three");
        let deploy = CreateDeploy::new(&app.id, None);
        let Outcome::Done { value: three, .. } =
            act(&world.cx, &client.team.owner, deploy).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "three".into()));
        let env = docker(&["exec", &three.id, "env"]);
        assert!(env.contains("THEIRS=client-shared") && env.contains("client-mail-key"), "{env}");
        assert!(!env.contains("agency"), "{env}");
    });
}

#[test]
fn a_network_that_was_half_made_is_finished() {
    run(async {
        let world = World::new().await;
        let client = Client::new(&world).await;
        let app = world.app("shop").await;
        app.push_text("one");
        let one = app.deploy().await.id;
        let network = format!("podnest-{}", world.environment);

        // What a crash leaves behind: the old network is gone, and only the note knows who was in it.
        let id = docker(&["inspect", "-f", "{{.Id}}", &one]);
        let caddy = docker(&["inspect", "-f", "{{.Id}}", &world.caddy()]);
        let note = json!({ LOCAL_SERVER: {
            id: { "aliases": ["shop"], "priority": 0 },
            caddy: { "aliases": [], "priority": -1 },
            // Removed meanwhile.
            "0123456789ab": { "aliases": [], "priority": 0 },
        } });
        let tx = world.cx.db.begin_write().await.unwrap();
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(format!("team_move_network:{}", world.environment)),
            value: Set(Some(Json(note))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        for container in [one.clone(), world.caddy()] {
            docker(&["network", "disconnect", "-f", &network, &container]);
        }
        docker(&["network", "rm", &network]);

        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        client.prepare(&world).await;
        assert_eq!(app.visit("/").await, (200, "one".into()));
        assert!(!is_private(&range(&world)));
        world.act(client.away()).await;
    });
}

#[test]
fn a_project_with_something_on_a_server_that_is_away_keeps_its_range() {
    run(async {
        let world = World::new().await;
        let client = Client::new(&world).await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;

        // A second copy, on a server where the old network cannot be removed.
        let server = far_server(&world, "offline", None).await;
        let tx = world.cx.db.begin_write().await.unwrap();
        service_servers::Entity::insert(service_servers::ActiveModel {
            id: Set(new_id("ssv")),
            service_id: Set(app.id.clone()),
            server_id: Set(server),
            replicas: Set(1),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let before = (range(&world), environment(&world).await.network_subnet);
        let stop = CancellationToken::new();
        let result = prepare(&world.engine, &client.project, &client.team.id, &stop).await;
        assert!(result.is_err());
        assert_eq!((range(&world), environment(&world).await.network_subnet), before);
        assert!(act(&world.cx, &client.boss, client.away()).await.is_err());
        assert_eq!(app.visit("/").await, (200, "one".into()));
    });
}

#[test]
fn a_server_of_another_team_is_never_asked() {
    run(async {
        let world = World::new().await;
        let client = Client::new(&world).await;
        let third = Team::add(&world.cx, "third").await;
        far_server(&world, "online", Some(&third.id)).await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        client.prepare(&world).await;
        assert!(!is_private(&range(&world)));
        assert_eq!(app.visit("/").await, (200, "one".into()));
    });
}

/// Work that knows nothing of the locks: it makes the old network again, or joins it.
fn disturb(network: &str, more: &'static AtomicBool, stranger: &str, subnet: &str) {
    let quiet = |args: &[&str]| {
        std::process::Command::new("docker").args(args).output().unwrap();
    };
    while !more.load(Ordering::Relaxed) {
        quiet(&["network", "create", "--subnet", subnet, network]);
        quiet(&["network", "connect", network, stranger]);
    }
}

#[test]
fn the_app_answers_afterwards_whatever_happens_in_between() {
    static CALM: AtomicBool = AtomicBool::new(false);
    run(async {
        let world = World::new().await;
        let client = Client::new(&world).await;
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;

        let (network, old) = (format!("podnest-{}", world.environment), range(&world));
        let stranger = docker(&["run", "-d", "busybox:stable", "sleep", "600"]);
        let work = {
            let (network, stranger, old) = (network.clone(), stranger.clone(), old.clone());
            std::thread::spawn(move || disturb(&network, &CALM, &stranger, &old))
        };
        let stop = CancellationToken::new();
        let first = prepare(&world.engine, &client.project, &client.team.id, &stop).await;
        eprintln!("while others disturb it: {first:?}");
        CALM.store(true, Ordering::Relaxed);
        work.join().unwrap();
        let answer = app.visit("/").await;
        let ranges = (range(&world), environment(&world).await.network_subnet.unwrap());
        // When nobody disturbs it, the same button finishes the work.
        let second = prepare(&world.engine, &client.project, &client.team.id, &stop).await;
        docker(&["rm", "-f", &stranger]);
        assert_eq!(answer, (200, "one".into()));
        if first.is_ok() {
            assert_eq!(ranges.0, ranges.1);
        }
        second.unwrap();
        assert!(!is_private(&range(&world)));
        assert_eq!(environment(&world).await.network_subnet, Some(range(&world)));
        assert_eq!(app.visit("/").await, (200, "one".into()));
    });
}

#[test]
fn everything_is_back_in_the_old_range_after_a_failure() {
    static CALM: AtomicBool = AtomicBool::new(false);
    run(async {
        let world = World::new().await;
        let client = Client::new(&world).await;
        // The last range. Other tests on this Docker take the first free ones, also in the moment in
        // which this one is free.
        let (mut taken, mut last) = (Vec::new(), String::new());
        while let Ok(subnet) = next_subnet(&taken, Reach::PrivateNetwork) {
            taken.push(subnet.clone());
            last = subnet;
        }
        let tx = world.cx.db.begin_write().await.unwrap();
        let row = environments::ActiveModel {
            id: Set(world.environment.clone()),
            network_subnet: Set(Some(last.clone())),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let app = world.app("shop").await;
        app.push_text("one");
        app.deploy().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        // Another environment takes each range as soon as this one uses it, so it can't be saved.
        let old = range(&world);
        assert_eq!(old, last);
        let thief = new_id("env");
        let tx = world.cx.db.begin_write().await.unwrap();
        let mut row = environment(&world).await;
        row.id = thief.clone();
        row.name = "thief".into();
        row.network_subnet = None;
        environments::Entity::insert(row.into_active_model())
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let steal = async {
            while !CALM.load(Ordering::Relaxed) {
                let network = format!("podnest-{}", world.environment);
                let now = std::process::Command::new("docker")
                    .args(["network", "inspect", "-f", "{{(index .IPAM.Config 0).Subnet}}"])
                    .arg(network)
                    .output()
                    .unwrap();
                let now = String::from_utf8(now.stdout).unwrap().trim().to_owned();
                if !now.is_empty() && now != old {
                    let tx = world.cx.db.begin_write().await.unwrap();
                    let row = environments::ActiveModel {
                        id: Set(thief.clone()),
                        network_subnet: Set(Some(now)),
                        ..Default::default()
                    };
                    row.update(&*tx).await.unwrap();
                    tx.commit().await.unwrap();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let stop = CancellationToken::new();
        let work = async {
            let result = prepare(&world.engine, &client.project, &client.team.id, &stop).await;
            CALM.store(true, Ordering::Relaxed);
            result
        };
        let (result, ()) = tokio::join!(work, steal);
        assert!(result.is_err());
        assert_eq!(environment(&world).await.network_subnet, Some(old.clone()));
        assert_eq!(range(&world), old);
        assert_eq!(app.visit("/").await, (200, "one".into()));
    });
}
