//! Apps that are connected to a database: a real app, and a real PostgreSQL whose password changes.

mod world;

use std::time::{Duration, Instant};

use podnest_actions::areas::{
    compose::{CreateCompose, RestartCompose, Stack},
    databases::{CreateDatabase, DeleteDatabase, NewDatabase, SetPassword},
    deploys::{CreateDeploy, RestartApp, Rollback, hidden_of_deploy, open_env},
    env_vars::{ConnectDatabase, DatabasePart, DisconnectDatabase},
};
use podnest_core::new_id;
use podnest_db::{entities::deploys, kinds::DeployState};
use tokio::time::sleep;
use world::{World, run};

/// Only starts if it gets in. Then it shows who it is in the database, and its version.
fn app(version: &str) -> String {
    format!(
        "FROM postgres:17-alpine\nENTRYPOINT []\n\
         CMD echo \"to $DATABASE_URL\"; psql -X \"$DATABASE_URL\" -c 'SELECT 1' || exit 4; \
         while :; do printf 'HTTP/1.1 200 OK\\r\\nConnection: close\\r\\n\\r\\n%s {version}' \
         \"$(psql -XAt \"$DATABASE_URL\" -c 'SELECT current_user')\" | nc -l -p $PORT; done\n"
    )
}

async fn database(world: &World) -> (String, String) {
    let name = new_id("shop").replace('_', "-");
    let new = NewDatabase {
        environment_id: world.environment.clone(),
        server_id: podnest_actions::LOCAL_SERVER.into(),
        name: name.clone(),
        engine: "postgres".into(),
        password: Some("first-password-1".into()),
        ..Default::default()
    };
    let id = world.act(CreateDatabase::new(new).unwrap()).await.id;
    world.finish().await;
    (id, name)
}

async fn new_password(world: &World, database: &str, password: &str) {
    world.act(SetPassword::new(database, Some(password.into())).unwrap()).await;
    world.finish().await;
}

/// The small server of the app has pauses between two answers.
async fn shows(world: &World, host: &str, text: &str) {
    let start = Instant::now();
    loop {
        let seen = world.visit(host, "/").await;
        if matches!(&seen, Ok((200, seen)) if seen.trim() == text) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{seen:?} is not {text}");
        sleep(Duration::from_millis(100)).await;
    }
}

fn url_of(world: &World, row: &deploys::Model) -> String {
    open_env(&world.cx, row).unwrap()["DATABASE_URL"].value.expose().to_owned()
}

#[test]
fn an_app_gets_in_after_every_change_of_the_password() {
    run(async {
        let world = World::new().await;
        let (database, name) = database(&world).await;
        let site = world.app("site").await;
        let url = [("DATABASE_URL", DatabasePart::Url)];
        world.act(ConnectDatabase::new(&site.id, &database, url)).await;

        site.push(&[("Dockerfile", &app("one"))]);
        let first = site.deploy().await;
        assert_eq!((first.state, first.reason.as_deref()), (DeployState::Ready, None));
        shows(&world, "site.apps.test", "app one").await;
        assert_eq!(
            url_of(&world, &first),
            format!("postgres://app:first%2Dpassword%2D1@{name}:5432/app")
        );
        let hidden = hidden_of_deploy(&world.cx, &first.id).await.unwrap();
        assert_eq!(hidden.hide("no first-password-1 here"), "no *** here");

        new_password(&world, &database, "second-password-2").await;
        site.push(&[("Dockerfile", &app("two"))]);
        let second = site.deploy().await;
        assert_eq!((second.state, second.reason.as_deref()), (DeployState::Ready, None));
        shows(&world, "site.apps.test", "app two").await;

        // The first version still runs, with a password that opens nothing any more.
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(site.live().await.as_ref(), Some(&first.id));
        shows(&world, "site.apps.test", "app one").await;
        let hidden = hidden_of_deploy(&world.cx, &first.id).await.unwrap();
        assert_eq!(hidden.hide("no second-password-2 here"), "no *** here");

        new_password(&world, &database, "third-password-3").await;
        world.act(RestartApp { id: site.id.clone() }).await;
        world.finish().await;
        shows(&world, "site.apps.test", "app one").await;

        // Whoever took the database away from the app does not find it there again.
        world.act(DisconnectDatabase::new(&site.id, &database)).await;
        new_password(&world, &database, "fourth-password-4").await;
        world.act(Rollback { deploy_id: second.id.clone() }).await;
        world.finish().await;
        world.act(RestartApp { id: site.id.clone() }).await;
        world.finish().await;
        for id in [&first.id, &second.id] {
            assert!(!url_of(&world, &world.deploy(id).await).contains("fourth"));
        }
    });
}

#[test]
fn without_the_database_a_deploy_says_so() {
    run(async {
        let world = World::new().await;
        let (database, _) = database(&world).await;
        let site = world.app("site").await;
        let url = [("DATABASE_URL", DatabasePart::Url)];
        world.act(ConnectDatabase::new(&site.id, &database, url)).await;
        world.act(DeleteDatabase { id: database }).await;
        world.finish().await;
        site.push(&[("Dockerfile", &app("one"))]);
        let failed = site.deploy().await;
        assert_eq!(failed.state, DeployState::Failed);
        let reason = failed.reason.unwrap();
        assert!(reason.contains("DATABASE_URL") && reason.contains("not there"), "{reason}");
    });
}

#[test]
fn a_compose_project_gets_it_too() {
    run(async {
        let world = World::new().await;
        let (database, _) = database(&world).await;
        let file = "services:\n  web:\n    image: busybox:1.37\n    init: true\n    expose: [80]\n    \
                    environment:\n      KEY: ${PASSWORD}\n    command: sh -c 'mkdir /www; echo \
                    \"$$KEY\" > /www/index.html; httpd -f -h /www -p 80'\n";
        let stack = CreateCompose::new(&world.environment, "stack", Stack::new(file));
        let id = world.act(stack).await.id;
        world.remember_images(&id);
        let password = [("PASSWORD", DatabasePart::Password)];
        world.act(ConnectDatabase::new(&id, &database, password)).await;
        let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
        world.finish().await;
        let deploy = world.deploy(&deploy).await;
        assert_eq!((deploy.state, deploy.reason.as_deref()), (DeployState::Ready, None));
        shows(&world, "stack.apps.test", "first-password-1").await;

        new_password(&world, &database, "second-password-2").await;
        // By itself, nothing restarts.
        podnest_engine::compose::repair(&world.engine).await.unwrap();
        shows(&world, "stack.apps.test", "first-password-1").await;
        world.act(RestartCompose { id }).await;
        world.finish().await;
        shows(&world, "stack.apps.test", "second-password-2").await;
    });
}
