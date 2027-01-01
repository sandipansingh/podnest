//! New env vars for a live app without a new build. They need Docker.

mod world;

use podnest_actions::{
    Outcome,
    areas::{
        deploys::{ApplyEnv, Rollback},
        env_vars::CreateEnvVar,
    },
    run as act,
};
use podnest_db::{
    kinds::{DeployState, ScopeType},
    testing::both,
};
use serde_json::json;
use world::{World, docker, run, runs};

#[test]
fn a_changed_env_var_needs_no_build_and_brings_no_new_code() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        // The build does not see it. Otherwise it would have to run again.
        let mut color =
            CreateEnvVar::new(ScopeType::Service, &app.id, "COLOR", "red".to_owned().into());
        color.build_time = false;
        world.act(color).await;
        let commit = app.push_text("one");
        let first = app.deploy().await;
        assert_eq!(first.state, DeployState::Ready, "{:?}", first.reason);

        // Nobody meant to publish this one yet.
        app.push_text("two");
        app.change_env("COLOR", "blue").await;
        let id = world.act(ApplyEnv::new(&app.id)).await.id;
        world.finish().await;
        let second = world.deploy(&id).await;
        assert_eq!(second.state, DeployState::Ready, "{:?}", second.reason);
        assert_eq!(app.live().await, Some(id.clone()));
        assert_eq!(app.visit("/").await, (200, "one".into()));
        assert_eq!(docker(&["exec", &id, "printenv", "COLOR"]).trim(), "blue");
        assert_eq!(docker(&["exec", &id, "printenv", "PODNEST_COMMIT"]).trim(), commit);
        assert_eq!(second.commit_sha, first.commit_sha);
        let log = world.log(&id).await.join("\n");
        assert!(log.contains("Using the image of the live version"), "{log}");
        assert!(!log.contains("Getting the source code"), "{log}");

        // Each has a name of its own for the same image, so either can go without the other.
        let image = |id: &str| docker(&["inspect", "--format", "{{.Image}}", id]);
        assert_ne!(second.image, first.image);
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.live().await, Some(first.id.clone()));
        assert_eq!(docker(&["exec", &first.id, "printenv", "COLOR"]).trim(), "red");
        if runs(&id).is_some() {
            assert_eq!(image(&id), image(&first.id));
        }
        // Going back paused the automatic deploys.
        let refused = act(&world.cx, &world.team.owner, ApplyEnv::new(&app.id)).await;
        let Err(error) = refused else { panic!("it was not refused") };
        assert!(error.public_message().contains("paused"), "{error}");
    }));
}

#[test]
fn without_its_image_the_live_version_stays() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.push_text("one");
        let first = app.deploy().await;
        let mut color =
            CreateEnvVar::new(ScopeType::Service, &app.id, "COLOR", "blue".to_owned().into());
        color.build_time = false;
        world.act(color).await;
        docker(&["rmi", "--force", first.image.as_deref().unwrap()]);
        let Outcome::Done { value, .. } =
            act(&world.cx, &world.team.owner, ApplyEnv::new(&app.id)).await.unwrap()
        else {
            panic!("it waits")
        };
        world.finish().await;
        let second = world.deploy(&value.id).await;
        assert_eq!(second.state, DeployState::Failed);
        assert!(second.reason.unwrap().contains("not on the server any more"));
        assert_eq!(app.visit("/").await, (200, "one".into()));
        app.set("memory_mb", json!(256)).await;
        assert_eq!(app.deploy().await.state, DeployState::Ready);
    }));
}
