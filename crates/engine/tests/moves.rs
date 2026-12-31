//! Moving an app to another environment. These tests need Docker.

mod world;

use std::process::Command;

use podnest_actions::areas::{
    copies::ChangeEnvironment, deploys::Rollback, environments::CreateEnvironment,
};
use podnest_db::{entities::environments, sea_orm::EntityTrait};
use podnest_engine::moves::moved;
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

        move_to(&world, &app.id, &other.0).await;
        world.finish().await;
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
