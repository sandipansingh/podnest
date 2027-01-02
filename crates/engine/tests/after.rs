//! The command that runs after a deploy went live. These need Docker.

mod world;

use podnest_actions::areas::deploys::{RestartApp, Rollback};
use podnest_db::{kinds::DeployState, testing::both};
use serde_json::json;
use world::{World, docker, run};

const COMMAND: &str = "after_live_command";

#[test]
fn it_runs_once_in_the_version_that_is_live() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.env("COLOR", "very-secret-blue").await;
        app.set(
            COMMAND,
            json!("echo ran >> /tmp/runs; echo \"page $(cat /app/www/index.html), $COLOR\""),
        )
        .await;
        app.push_text("one");
        let one = app.deploy().await;
        assert_eq!((one.state, &one.reason), (DeployState::Ready, &None));
        let log = world.log(&one.id).await;
        let all = log.join("\n");
        let at = |text: &str| log.iter().position(|line| line.contains(text)).expect(&all);
        assert!(at("This version is live") < at("page one, "), "{all}");
        assert!(at("page one, ") < at("The command after going live is done"), "{all}");
        assert!(!all.contains("very-secret-blue"), "{all}");
        let runs = |id: &str| docker(&["exec", id, "cat", "/tmp/runs"]);
        assert_eq!(runs(&one.id), "ran");

        // Neither a restart nor going back is a new version.
        app.push_text("two");
        let two = app.deploy().await;
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.live().await, Some(two.id.clone()));
        let again = world.log(&two.id).await.join("\n");
        assert_eq!(again.matches("Running the command after going live").count(), 1, "{again}");
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        let again = world.log(&one.id).await.join("\n");
        assert_eq!(again.matches("Running the command after going live").count(), 1, "{again}");
    }));
}

#[test]
fn a_command_that_fails_leaves_the_version_live() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.env("COLOR", "very-secret-blue").await;
        app.set(COMMAND, json!("echo \"no cache for $COLOR\" >&2; exit 3")).await;
        app.push_text("one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready);
        assert_eq!(app.live().await, Some(one.id.clone()));
        assert_eq!(app.visit("/").await, (200, "one".into()));
        let reason = one.reason.unwrap();
        assert!(
            reason.starts_with("The command after going live failed with exit code 3."),
            "{reason}"
        );
        assert!(reason.ends_with("no cache for ***"), "{reason}");

        // The next deploy is a new chance.
        app.set(COMMAND, json!("true")).await;
        let two = app.deploy().await;
        assert_eq!((two.state, two.reason), (DeployState::Ready, None));
    }));
}
