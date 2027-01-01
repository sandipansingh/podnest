//! Moving an app to another environment. These tests need Docker.

mod world;

use std::{process::Command, time::Duration};

use podnest_actions::areas::{
    commands::RunCommand,
    copies::ChangeEnvironment,
    deploys::Rollback,
    environments::CreateEnvironment,
    moves::{Left, left, save_left},
};
use podnest_db::{
    entities::{command_runs, environments},
    sea_orm::EntityTrait,
};
use podnest_engine::{moves::moved, server_moves::end_old};
use tokio::time::sleep;
use world::{World, docker, run, runs};

/// The world removes only what is in its own environment.
struct Other(String);

impl Drop for Other {
    fn drop(&mut self) {
        let label = format!("label=dev.podnest.environment={}", self.0);
        for id in docker(&["ps", "-aq", "--filter", &label]).split_whitespace() {
            let _ = Command::new("docker").args(["rm", "-f", "-v", id]).output();
        }
        let network = format!("podnest-{}", self.0);
        let _ = Command::new("docker").args(["network", "rm", &network]).output();
    }
}

fn networks(container: &str) -> String {
    let names = "{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}";
    docker(&["inspect", "-f", names, container])
}

async fn move_to(world: &World, app: &str, environment: &str) {
    let action =
        ChangeEnvironment { service_id: app.to_owned(), environment_id: environment.to_owned() };
    world.act(action).await;
}

#[test]
fn a_moved_app_answers_from_its_new_network() {
    run(async {
        let mut other = Other(String::new());
        let world = World::new().await;
        let home = environments::Entity::find_by_id(&world.environment)
            .one(world.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        other.0 = world.act(CreateEnvironment::new(home.project_id, "staging")).await.id;
        let app = world.app("shop").await;
        app.push_text("one");
        let one = app.deploy().await.id;
        app.push_text("two");
        let two = app.deploy().await.id;
        assert_eq!(networks(&two), format!("podnest-{}", world.environment));

        // A command that runs meanwhile could still reach the databases of the old one.
        let command = world.act(RunCommand::new(&app.id, "sleep 300", 60)).await.id;
        world.work.look().await.unwrap();
        for _ in 0..100 {
            if runs(&command) == Some(true) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(networks(&command), format!("podnest-{}", world.environment));

        move_to(&world, &app.id, &other.0).await;
        world.finish().await;
        let row = command_runs::Entity::find_by_id(&command).one(world.cx.db.read()).await;
        assert!(row.unwrap().unwrap().message.unwrap().contains("moved to another environment"));
        assert_eq!(runs(&command), None);
        assert_eq!(app.visit("/").await, (200, "two".into()));
        assert_eq!(networks(&two), format!("podnest-{}", other.0));
        // The old one still ran, for its last requests. It must not stay in the old network.
        assert_eq!(runs(&one), None);
        let made = docker(&["inspect", "-f", "{{.Id}}", &two]);
        moved(&world.engine, &app.id).await.unwrap();
        assert_eq!(docker(&["inspect", "-f", "{{.Id}}", &two]), made, "it was made twice");

        // Going back makes the older version again, in the new network.
        world.act(Rollback { deploy_id: one.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "one".into()));
        assert_eq!(networks(&one), format!("podnest-{}", other.0));

        move_to(&world, &app.id, &world.environment).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "one".into()));
        assert_eq!(networks(&one), format!("podnest-{}", world.environment));
    });
}

/// A person removed the server while it did not answer.
#[test]
fn what_an_app_left_on_a_removed_server_is_forgotten() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("one");
        let live = app.deploy().await.id;
        let gone = |id: &str, data| Left {
            server_id: id.into(),
            deploy_id: live.clone(),
            data,
            ..Left::default()
        };
        let all = [gone("srv_gone", false), gone("srv_gone_too", true)];
        let tx = world.cx.db.begin_write().await.unwrap();
        save_left(&tx, &app.id, &all).await.unwrap();
        tx.commit().await.unwrap();
        end_old(&world.engine).await.unwrap();
        assert_eq!(left(world.cx.db.read(), &app.id).await.unwrap(), []);
        assert_eq!(runs(&live), Some(true));
        assert_eq!(app.visit("/").await, (200, "one".into()));
    });
}
