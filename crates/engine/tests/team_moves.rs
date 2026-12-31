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
    sea_orm::{ActiveValue::Set, EntityTrait},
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
        let (server, tx) = (new_id("srv"), world.cx.db.begin_write().await.unwrap());
        servers::Entity::insert(servers::ActiveModel {
            id: Set(server.clone()),
            name: Set("away".into()),
            kind: Set(ServerKind::Ssh),
            status: Set("offline".into()),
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
