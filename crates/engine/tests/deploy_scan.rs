//! A deploy that is stopped because of its image. Needs Docker and mirror.gcr.io, and nothing that
//! builds: the apps are ready-made images.

mod world;

use std::{fs, path::PathBuf};

use podnest_actions::areas::{
    deploys::Rollback, server_safety::BLOCK_DEPLOYS, settings::ChangeSettings,
};
use podnest_db::{kinds::DeployState, testing::both};
use podnest_engine::server_safety::SCANNER;
use tempfile::tempdir;
use world::{World, docker, registry::Registry, run, runs};

/// The scanner as it is, but it trusts who this machine trusts. Some test machines look into all
/// traffic.
fn scanner() -> String {
    let trusted = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from);
    let trusted = trusted.unwrap_or_else(|| "/etc/ssl/certs/ca-certificates.crt".into());
    let folder = tempdir().unwrap();
    fs::copy(trusted, folder.path().join("ca.crt")).unwrap();
    let from = format!("FROM {SCANNER}\nCOPY ca.crt /etc/ssl/certs/ca-certificates.crt\n");
    fs::write(folder.path().join("Dockerfile"), from).unwrap();
    let name = "podnest-test-deploy-scanner".to_owned();
    docker(&["build", "-q", "-t", &name, folder.path().to_str().unwrap()]);
    name
}

/// Adds what pip leaves behind for a version with holes that are long known.
fn add_hole(image: &str) {
    let folder = tempdir().unwrap();
    let metadata = "Metadata-Version: 2.1\nName: Django\nVersion: 2.0\n";
    fs::write(folder.path().join("METADATA"), metadata).unwrap();
    let place = "/usr/lib/python3/site-packages/Django-2.0.dist-info/METADATA";
    let dockerfile = format!("FROM {image}\nCOPY METADATA {place}\n");
    fs::write(folder.path().join("Dockerfile"), dockerfile).unwrap();
    docker(&["build", "-q", "-t", image, folder.path().to_str().unwrap()]);
    docker(&["push", "-q", image]);
    docker(&["rmi", image]);
}

async fn block(world: &World, on: bool) {
    world.act(ChangeSettings { values: [(BLOCK_DEPLOYS.to_owned(), on.into())].into() }).await;
}

#[test]
fn a_risky_version_never_starts_and_the_old_one_stays_live() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.engine.scanner.set(scanner()).unwrap();
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:latest", "version one")).await;
        let first = app.deploy().await;
        assert_eq!(first.state, DeployState::Ready, "{:?}", first.reason);

        block(&world, true).await;
        add_hole(&registry.publish("shop:latest", "version two"));
        let second = app.deploy().await;
        assert_eq!(second.state, DeployState::Failed);
        let why = second.reason.unwrap();
        assert!(why.contains("was not started") && why.contains("Django 2.0"), "{why}");
        assert_eq!(runs(&second.id), None);
        let log = world.log(&second.id).await.join("\n");
        assert!(!log.contains("Starting the new version"), "{log}");
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        // Without the check it goes live. Later the way back to it is open, also with the check.
        block(&world, false).await;
        let third = app.deploy().await;
        assert_eq!(third.state, DeployState::Ready, "{:?}", third.reason);
        block(&world, true).await;
        world.act(Rollback { deploy_id: first.id }).await;
        world.finish().await;
        world.act(Rollback { deploy_id: third.id }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "version two".into()));
    }));
    docker(&["volume", "rm", "-f", "podnest-image-scan"]);
    docker(&["rmi", "-f", "podnest-test-deploy-scanner"]);
}
