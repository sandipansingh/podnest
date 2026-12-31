//! Whole deploys to a second server, over SSH. They need Docker.

mod machine;
mod world;

use std::time::Duration;

use machine::{CADDY, Machine, there};
use podnest_actions::areas::{
    deploys::Rollback,
    gate::SetLoginGate,
    servers::{AddServer, CheckServer, OFFLINE, ONLINE},
};
use podnest_core::Secret;
use podnest_db::{entities::servers, kinds::DeployState, sea_orm::EntityTrait, testing::both};
use podnest_engine::{repair::repair, servers::Places};
use world::{World, docker, run};

struct Second {
    id: String,
    machine: Machine,
    places: Places,
    environment: String,
    _folder: tempfile::TempDir,
}

impl Second {
    /// Adds it and has it checked, all through the queue like a person does.
    async fn join(world: &mut World) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (machine, places) = Machine::with_places(folder.path()).await;
        world.restart_with(places.clone());
        let key: Secret = machine.login("root").await.private_key;
        let port = machine.port.into();
        let add = AddServer::new(None, "Second", "127.0.0.1", port, "root", Some(key)).unwrap();
        let id = world.act(add).await.id;
        world.act(CheckServer { id: id.clone() }).await;
        world.finish().await;
        let environment = world.environment.clone();
        let second = Self { id, machine, places, environment, _folder: folder };
        assert_eq!(second.status(world).await, ONLINE);
        second
    }

    async fn status(&self, world: &World) -> String {
        let row = servers::Entity::find_by_id(&self.id).one(world.cx.db.read()).await;
        row.unwrap().unwrap().status
    }

    /// What a visitor of this server gets. Asked from there, because the ports of another Docker
    /// may not be open here.
    fn visit(&self, host: &str) -> String {
        self.try_visit(host).unwrap()
    }

    fn try_visit(&self, host: &str) -> Result<String, String> {
        let format = format!(
            "{{{{(index .NetworkSettings.Networks {:?}).IPAddress}}}}",
            self.places.network
        );
        let address = there(&["inspect", "-f", &format, &self.places.caddy]).unwrap();
        let (name, url) = (format!("{host}:{address}"), format!("https://{host}/"));
        let ask = ["wget", "-qO-", "-T", "10", "--no-check-certificate", &url];
        let run = ["run", "--rm", "--network", &self.places.network, "--add-host", &name, CADDY];
        there(&[&run[..], &ask].concat())
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        there(&["rm", "-fv", &self.places.caddy]).ok();
        let label = format!("label=dev.podnest.environment={}", self.environment);
        for id in there(&["ps", "-aq", "--filter", &label]).unwrap_or_default().split_whitespace() {
            there(&["rm", "-fv", id]).ok();
        }
        there(&["network", "rm", &format!("podnest-{}", self.environment)]).ok();
        there(&["network", "rm", &self.places.network]).ok();
    }
}

#[test]
fn an_app_deploys_to_a_second_server() {
    run(both(|db| async move {
        let mut world = World::on(db).await;
        let second = Second::join(&mut world).await;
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
        let started = repair(&world.engine).await.unwrap().started;
        assert_eq!(started, std::slice::from_ref(&one.id));
        assert_eq!(second.visit("shop.example.com"), "version one");

        // The login gate closes it there too, at once. Nobody gets in yet, because `web` cannot be
        // asked from another server.
        world.act(SetLoginGate { service_id: app.id.clone(), on: true }).await;
        world.finish().await;
        let closed = second.try_visit("shop.example.com").unwrap_err();
        assert!(closed.contains("502"), "{closed}");
    }));
}

#[test]
fn a_lost_server_does_not_stop_the_others() {
    run(async {
        let mut world = World::new().await;
        let second = Second::join(&mut world).await;
        let (here, away) = (world.app("here").await, world.app_on(&second.id, "away").await);
        away.push_text("away");
        assert_eq!(away.deploy().await.state, DeployState::Ready);

        docker(&["stop", "-t", "1", &second.machine.name]);
        for _ in 0..4 {
            world.engine.servers.look().await.unwrap();
            world.team.clock.advance(Duration::from_secs(30));
        }
        assert_eq!(second.status(&world).await, OFFLINE);
        // Deploys here go on, and the checks do not complain every minute.
        here.push_text("here");
        assert_eq!(here.deploy().await.state, DeployState::Ready);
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
