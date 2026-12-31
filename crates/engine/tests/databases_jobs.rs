//! A database that a person creates really starts, and is repaired. This test needs Docker.

mod world;

use std::time::Duration;

use podnest_actions::{
    LOCAL_SERVER, Outcome,
    areas::databases::{
        CreateDatabase, DeleteDatabase, Limits, NewDatabase, State, connection, overviews,
    },
    run as act,
};
use podnest_db::{
    entities::{jobs, services},
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_engine::work::Work;
use world::{World, docker, run, runs};

/// The state of the newest job of a service, once it has ended.
async fn ended(world: &World, service_id: &str) -> (JobState, Option<String>) {
    for _ in 0..600 {
        let job = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(service_id))
            .order_by_desc(jobs::Column::Id)
            .one(world.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        if !matches!(job.state, JobState::Waiting | JobState::Running) {
            return (job.state, job.error);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the job did not end");
}

async fn state(world: &World, service_id: &str) -> State {
    let db = world.cx.db.read();
    let service = services::Entity::find_by_id(service_id).one(db).await.unwrap().unwrap();
    overviews(db, &[&service]).await.unwrap()[service_id].state
}

#[test]
fn a_download_is_shown() {
    run(async {
        // No other test uses this image.
        let image = "postgres:15-alpine";
        std::process::Command::new("docker").args(["rmi", image]).output().unwrap();
        let world = World::new().await;
        let name = format!("db-{}", podnest_core::new_id("t").to_lowercase().replace('_', "-"));
        let new = CreateDatabase::new(NewDatabase {
            environment_id: world.environment.clone(),
            server_id: LOCAL_SERVER.into(),
            name: name.clone(),
            engine: "postgres".into(),
            limits: Limits { image: Some(image.into()), ..Default::default() },
            ..Default::default()
        })
        .unwrap();
        let Outcome::Done { value, .. } = act(&world.cx, &world.team.owner, new).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        assert_eq!(state(&world, &value.id).await, State::Starting);
        world.work.look().await.unwrap();
        let mut seen = vec![State::Starting];
        while seen.last() != Some(&State::Running) {
            let now = state(&world, &value.id).await;
            assert_ne!(now, State::Failed);
            if seen.last() != Some(&now) {
                seen.push(now);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        use State::{Downloading, Running, Starting};
        assert_eq!(seen, [Starting, Downloading, Starting, Running]);

        docker(&["rm", "-f", &name]);
        let label = format!("label=dev.podnest.environment={}", world.environment);
        for volume in docker(&["volume", "ls", "-q", "--filter", &label]).lines() {
            docker(&["volume", "rm", volume]);
        }
    });
}

#[test]
fn a_new_database_starts_and_is_repaired() {
    run(async {
        let world = World::new().await;
        let name = format!("db-{}", podnest_core::new_id("t").to_lowercase().replace('_', "-"));
        let new = CreateDatabase::new(NewDatabase {
            environment_id: world.environment.clone(),
            server_id: LOCAL_SERVER.into(),
            name: name.clone(),
            engine: "postgres".into(),
            version: Some("17-alpine".into()),
            ..Default::default()
        })
        .unwrap();
        let password = new.password().expose().to_owned();
        let Outcome::Done { value, .. } = act(&world.cx, &world.team.owner, new).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        world.work.look().await.unwrap();
        assert_eq!(ended(&world, &value.id).await, (JobState::Done, None));
        assert_eq!(runs(&name), Some(true));

        // An app in the same environment, with the address that a person is shown.
        let (_, connection) = connection(world.cx.db.read(), &value.id).await.unwrap();
        let url = connection.url_without_password.replace("PASSWORD", &password);
        let network = format!("podnest-{}", world.environment);
        let app =
            ["run", "--rm", "--network", &network, "postgres:17-alpine", "psql", "-XqAt", &url];
        let sql = "CREATE TABLE t (v int); INSERT INTO t VALUES (42); SELECT v FROM t";
        assert_eq!(docker(&[&app[..], &["-c", sql]].concat()), "42");

        docker(&["rm", "-f", &name]);
        // engine starts again, so its checks are due.
        Work::new(world.engine.clone()).look().await.unwrap();
        let mut left = 300;
        while runs(&name) != Some(true) {
            left -= 1;
            assert!(left > 0, "it was not repaired");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        // Whoever restores a copy keeps the repair away.
        let mine = podnest_engine::databases::hold(&value.id).await;
        docker(&["stop", &name]);
        let again = Work::new(world.engine.clone());
        again.look().await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(runs(&name), Some(false));
        drop(mine);

        let delete = DeleteDatabase { id: value.id.clone() };
        act(&world.cx, &world.team.owner, delete).await.unwrap();
        world.work.look().await.unwrap();
        assert_eq!(ended(&world, &value.id).await, (JobState::Done, None));
        assert_eq!(runs(&name), None);
        let label = format!("label=dev.podnest.environment={}", world.environment);
        for volume in docker(&["volume", "ls", "-q", "--filter", &label]).lines() {
            docker(&["volume", "rm", volume]);
        }
    });
}
