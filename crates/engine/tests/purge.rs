//! What was removed from the bin for good leaves Docker, and nothing else does. These tests need
//! Docker.

mod world;

use std::{process::Command, time::Duration};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        audit::{KEPT_MS, Removed},
        environments::{CreateEnvironment, DeleteEnvironment},
        projects::{CreateProject, DeleteProject},
        services::{DeleteService, RestoreService},
    },
};
use podnest_core::{ContainerSpec, Mount, new_id};
use podnest_db::{
    entities::{deploys, environments, jobs, servers, services, volumes},
    kinds::{JobKind, JobState, VolumeKind},
    queue,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use podnest_engine::{
    deploy::SERVICE,
    host::ENVIRONMENT,
    network,
    purge::{old_networks, purge, try_again},
    work::Every,
};
use tokio_util::sync::CancellationToken;
use world::{World, docker, run, runs};

const IMAGE: &str = "busybox:1.37";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Everything one app has in Docker.
#[derive(Clone, Debug)]
struct Traces {
    service: String,
    environment: String,
    containers: Vec<String>,
    volume: String,
    image: String,
}

fn there(kind: &str, name: &str) -> bool {
    Command::new("docker").args([kind, "inspect", name]).output().unwrap().status.success()
}

impl Traces {
    /// Which of them are left: containers, volume, image, network.
    fn left(&self) -> (usize, bool, bool, bool) {
        (
            self.containers.iter().filter(|name| there("container", name)).count(),
            there("volume", &self.volume),
            there("image", &self.image),
            there("network", &network::network_name(&self.environment)),
        )
    }

    fn removed(&self) -> Removed {
        Removed {
            environments: vec![self.environment.clone()],
            services: vec![self.service.clone()],
            volumes: vec![self.volume.clone()],
        }
    }
}

const ALL: (usize, bool, bool, bool) = (2, true, true, true);
const NOTHING: (usize, bool, bool, bool) = (0, false, false, false);

/// Removes the containers, volumes and network of an environment that `World` does not know.
struct Second(String);

impl Drop for Second {
    fn drop(&mut self) {
        let label = format!("label={ENVIRONMENT}={}", self.0);
        for (list, remove) in [
            (["ps", "-aq"].as_slice(), ["rm", "-fv"].as_slice()),
            (&["volume", "ls", "-q"], &["volume", "rm"]),
        ] {
            let out = Command::new("docker").args(list).args(["--filter", &label]).output();
            for id in String::from_utf8_lossy(&out.unwrap().stdout).split_whitespace() {
                let _ = Command::new("docker").args(remove).arg(id).output();
            }
        }
        let name = network::network_name(&self.0);
        for id in network_members(&name) {
            let _ =
                Command::new("docker").args(["network", "disconnect", "-f", &name, &id]).output();
        }
        let _ = Command::new("docker").args(["network", "rm", &name]).output();
    }
}

fn network_members(name: &str) -> Vec<String> {
    let format = "{{range $id, $_ := .Containers}}{{$id}} {{end}}";
    let out = Command::new("docker").args(["network", "inspect", "-f", format, name]).output();
    String::from_utf8_lossy(&out.unwrap().stdout).split_whitespace().map(str::to_owned).collect()
}

async fn second_project(world: &World) -> (String, String, Second) {
    let project = world.act(CreateProject::new(&world.team.id, "Second")).await.id;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(&project))
        .one(world.cx.db.read())
        .await
        .unwrap()
        .unwrap()
        .id;
    (project, environment.clone(), Second(environment))
}

/// A live app in the world's current environment, with a helper that uses a volume.
async fn app(world: &World, name: &str) -> Traces {
    let app = world.app(name).await;
    app.push_text(name);
    let deploy = app.deploy().await;
    let volume = new_id("vol");
    let row = volumes::ActiveModel {
        id: Set(volume.clone()),
        service_id: Set(app.id.clone()),
        name: Set("data".into()),
        mount_path: Set("/data".into()),
        kind: Set(VolumeKind::Volume),
        ..Default::default()
    };
    let tx = world.cx.db.begin_write().await.unwrap();
    volumes::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    let host = world.engine.host(LOCAL_SERVER).await.unwrap();
    host.pull_image(IMAGE).await.unwrap();
    let helper = format!("{name}-{}", &volume[volume.len() - 8..]);
    host.start(&ContainerSpec {
        name: helper.clone(),
        image: IMAGE.into(),
        command: Some(vec!["sleep".into(), "600".into()]),
        environment_id: world.environment.clone(),
        mounts: vec![Mount { source: volume.clone(), target: "/data".into(), read_only: false }],
        memory_mb: 64,
        labels: [(SERVICE.to_owned(), app.id.clone())].into(),
        ..Default::default()
    })
    .await
    .unwrap();
    let traces = Traces {
        service: app.id.clone(),
        environment: world.environment.clone(),
        containers: vec![deploy.id, helper],
        volume,
        image: deploy.image.unwrap(),
    };
    assert_eq!(traces.left(), ALL);
    traces
}

async fn empty(world: &World) {
    world.team.clock.advance(Duration::from_millis(KEPT_MS as u64));
    let mut all = inventory::iter::<Every>.into_iter();
    let every = all.find(|every| every.name == "bin").expect("nothing empties the bin");
    // It looked for the last time before the 7 days, so it waits a day first.
    for _ in 0..24 {
        (every.run)(world.engine.clone()).await.unwrap();
        assert!(purge_jobs(world).await.is_empty());
        world.team.clock.advance(DAY / 24);
    }
    (every.run)(world.engine.clone()).await.unwrap();
    assert_eq!(purge_jobs(world).await, [(JobState::Waiting, None)]);
}

async fn purge_jobs(world: &World) -> Vec<(JobState, Option<String>)> {
    let jobs = jobs::Entity::find().filter(jobs::Column::Kind.eq(JobKind::Purge));
    let jobs = jobs.all(world.cx.db.read()).await.unwrap();
    jobs.into_iter().map(|job| (job.state, job.error)).collect()
}

#[test]
fn a_project_leaves_docker_and_another_one_stays() {
    run(async {
        let mut world = World::new().await;
        let stay = app(&world, "stay").await;
        let own = world.environment.clone();
        let (project, environment, _second) = second_project(&world).await;
        world.environment = environment;
        let gone = app(&world, "gone").await;
        world.environment = own;

        world.act(DeleteProject { id: project }).await;
        world.finish().await;
        // In the bin it only sleeps.
        assert_eq!(gone.left(), ALL);
        empty(&world).await;
        // Another worker began, and the server lost power after the first container.
        let (db, clock) = (&world.cx.db, &*world.cx.clock);
        let job = queue::claim(db, clock, "dead", LOCAL_SERVER, JobKind::Purge, 1).await.unwrap();
        assert_eq!(job.unwrap().payload["handler"], "bin.purge");
        docker(&["rm", "-f", &gone.containers[0]]);
        world.team.clock.advance(Duration::from_secs(31));
        assert_eq!(queue::recover(db, clock, LOCAL_SERVER).await.unwrap().again.len(), 1);
        world.finish().await;
        assert_eq!(purge_jobs(&world).await, [(JobState::Done, None)]);
        assert_eq!(gone.left(), NOTHING);
        assert_eq!(stay.left(), ALL);
        assert_eq!(runs(&stay.containers[0]), Some(true));
        assert_eq!(world.visit("stay.apps.test", "/").await.unwrap(), (200, "stay".into()));
    });
}

#[test]
fn a_service_goes_without_its_neighbour() {
    run(async {
        let world = World::new().await;
        let (gone, stay) = (app(&world, "gone").await, app(&world, "stay").await);
        world.act(DeleteService { id: gone.service.clone() }).await;
        world.finish().await;
        empty(&world).await;

        // The check of a database's data, which a crash left behind.
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        host.start(&ContainerSpec {
            name: format!("check-{}", gone.volume),
            image: IMAGE.into(),
            command: Some(vec!["true".into()]),
            environment_id: gone.environment.clone(),
            mounts: vec![Mount {
                source: gone.volume.clone(),
                target: "/data".into(),
                read_only: true,
            }],
            memory_mb: 64,
            ..Default::default()
        })
        .await
        .unwrap();

        // Something in the way: the rest goes, and this comes later.
        let data = format!("{}:/data", gone.volume);
        let foreign = docker(&["run", "-d", "-v", &data, IMAGE, "sleep", "600"]);
        // The first day it is tried every hour.
        world.finish().await;
        let in_use = purge_jobs(&world).await;
        assert!(in_use.len() == 1 && in_use[0].0 == JobState::Failed, "{in_use:?}");
        assert_eq!(gone.left(), (0, true, false, true));

        // A server that does not answer is not asked again and again.
        let status = async |status: &str| {
            let tx = world.cx.db.begin_write().await.unwrap();
            servers::Entity::update_many()
                .col_expr(servers::Column::Status, Expr::value(status))
                .exec(&*tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        status("offline").await;
        try_again(&world.engine).await.unwrap();
        assert_eq!(purge_jobs(&world).await[0].0, JobState::Failed);
        status("online").await;
        // After a day it is only tried once a day.
        world.team.clock.advance(DAY);
        try_again(&world.engine).await.unwrap();
        assert_eq!(purge_jobs(&world).await[0].0, JobState::Waiting);
        world.finish().await;
        let blocked = purge_jobs(&world).await;
        docker(&["rm", "-f", &foreign]);
        assert_eq!(blocked[0].0, JobState::Failed, "{blocked:?}");
        world.team.clock.advance(DAY - Duration::from_millis(1));
        try_again(&world.engine).await.unwrap();
        assert_eq!(purge_jobs(&world).await[0].0, JobState::Failed);
        world.team.clock.advance(Duration::from_millis(1));
        try_again(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(purge_jobs(&world).await, [(JobState::Done, None)]);
        // Its neighbour still needs the network.
        assert_eq!(gone.left(), (0, false, false, true));
        assert_eq!(stay.left(), ALL);
        assert_eq!(world.visit("stay.apps.test", "/").await.unwrap(), (200, "stay".into()));

        // After a crash it runs again from the beginning.
        let mut again = gone.removed();
        again.environments.clear();
        purge(&world.engine, LOCAL_SERVER, &again, &CancellationToken::new()).await.unwrap();
        assert_eq!(stay.left(), ALL);
    });
}

#[test]
fn what_is_in_the_database_stays() {
    run(async {
        let world = World::new().await;
        let app = app(&world, "shop").await;
        let removed = app.removed();
        let go = async |removed: &Removed| {
            purge(&world.engine, LOCAL_SERVER, removed, &CancellationToken::new()).await.unwrap();
        };
        // Live, in the bin, and restored, such as when the database is an older copy.
        go(&removed).await;
        assert_eq!(app.left(), ALL);
        world.act(DeleteService { id: app.service.clone() }).await;
        world.finish().await;
        go(&removed).await;
        assert_eq!(app.left(), ALL);
        world.act(RestoreService { id: app.service.clone() }).await;
        world.finish().await;
        go(&removed).await;
        assert_eq!(app.left(), ALL);
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap(), (200, "shop".into()));

        // Even if only one of them came back, the others may depend on it.
        let delete = async |sql: &str| {
            use podnest_db::sea_orm::ConnectionTrait;
            let tx = world.cx.db.begin_write().await.unwrap();
            tx.execute_unprepared(sql).await.unwrap();
            tx.commit().await.unwrap();
        };
        delete(&format!("DELETE FROM volumes WHERE id = '{}'", app.volume)).await;

        // Another service runs from the same image, such as a copy of this one.
        let other = world.app("copy").await;
        let copy = deploys::ActiveModel {
            id: Set(new_id("dep")),
            service_id: Set(other.id.clone()),
            number: Set(1),
            state: Set(podnest_db::kinds::DeployState::Ready),
            url_id: Set("copy".into()),
            trigger: Set(podnest_db::kinds::DeployTrigger::Manual),
            image: Set(Some(app.image.clone())),
            ..Default::default()
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        deploys::Entity::insert(copy).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        delete(&format!("DELETE FROM services WHERE id = '{}'", app.service)).await;

        // Another worker has the job now.
        let stopped = CancellationToken::new();
        stopped.cancel();
        purge(&world.engine, LOCAL_SERVER, &removed, &stopped).await.unwrap_err();
        assert_eq!(app.left(), ALL);

        go(&removed).await;
        // The environment is still there, so its network is too.
        assert_eq!(app.left(), (0, false, true, true));
    });
}

#[test]
fn an_app_that_moved_to_another_environment_stays() {
    run(async {
        let world = World::new().await;
        let app = app(&world, "shop").await;
        let (_, environment, _second) = second_project(&world).await;
        // Until its next deploy, its containers and volume name the environment it came from.
        let tx = world.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::EnvironmentId, Expr::value(&environment))
            .filter(services::Column::Id.eq(&app.service))
            .exec(&*tx)
            .await
            .unwrap();
        environments::Entity::delete_by_id(&app.environment).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let removed = Removed { environments: vec![app.environment.clone()], ..Default::default() };
        let stop = CancellationToken::new();
        let error = purge(&world.engine, LOCAL_SERVER, &removed, &stop).await.unwrap_err();
        assert_eq!(error.code(), "conflict", "{error}");
        assert_eq!(app.left(), ALL);
        assert_eq!(runs(&app.containers[0]), Some(true));
        // Caddy still reaches it.
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap(), (200, "shop".into()));

        // Later it is removed for good, from the environment it moved to.
        let tx = world.cx.db.begin_write().await.unwrap();
        services::Entity::delete_by_id(&app.service).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let mut removed = app.removed();
        removed.environments.clear();
        purge(&world.engine, LOCAL_SERVER, &removed, &stop).await.unwrap();
        assert_eq!(app.left(), (0, false, false, true));
    });
}

#[test]
fn a_deleted_environment_gives_its_network_back() {
    run(async {
        let mut world = World::new().await;
        let own = world.environment.clone();
        let stay = app(&world, "stay").await;
        let project = environments::Entity::find_by_id(&own).one(world.cx.db.read()).await;
        let project = project.unwrap().unwrap().project_id;
        let test = CreateEnvironment::new(project, "test");
        let test = world.act(test).await.id;
        let _second = Second(test.clone());
        world.environment = test.clone();
        let gone = app(&world, "gone").await;
        world.environment = own;

        world.act(DeleteEnvironment { id: test }).await;
        world.finish().await;
        old_networks(&world.engine).await.unwrap();
        assert_eq!(gone.left(), ALL);
        empty(&world).await;
        world.finish().await;
        assert_eq!(gone.left(), NOTHING);
        assert_eq!(stay.left(), ALL);
        assert_eq!(world.visit("stay.apps.test", "/").await.unwrap(), (200, "stay".into()));
    });
}

#[test]
fn a_network_that_no_job_knows_goes_too() {
    run(async {
        let mut world = World::new().await;
        let own = world.environment.clone();
        let live = app(&world, "live").await;
        let (project, environment, _second) = second_project(&world).await;
        world.environment = environment;
        let binned = app(&world, "binned").await;
        world.environment = own;
        world.act(DeleteProject { id: project }).await;
        world.finish().await;

        let caddy = world.caddy();
        let make = |labels: &[&str], with_caddy: bool| {
            let id = new_id("env");
            let name = network::network_name(&id);
            let labels = labels.iter().flat_map(|label| ["--label", label]);
            let args: Vec<_> =
                ["network", "create"].into_iter().chain(labels).chain([&*name]).collect();
            docker(&args);
            if with_caddy {
                docker(&["network", "connect", &name, &caddy]);
            }
            (Second(id), name)
        };
        let ours = ["dev.podnest.managed=true"];
        let (_a, old) = make(&ours, true);
        let (_b, used) = make(&ours, true);
        let user = docker(&["run", "-d", "--rm", "--network", &used, IMAGE, "sleep", "600"]);
        let (_c, without_caddy) = make(&ours, false);
        let (_d, foreign) = make(&[], true);

        // After a gap, the database may be an older copy. For a day nothing goes.
        world.team.clock.advance(DAY / 8);
        let mut all = inventory::iter::<Every>.into_iter();
        let bin = all.find(|every| every.name == "bin").unwrap();
        for _ in 0..24 {
            (bin.run)(world.engine.clone()).await.unwrap();
            old_networks(&world.engine).await.unwrap();
            assert!(there("network", &old));
            world.team.clock.advance(DAY / 24);
        }
        (bin.run)(world.engine.clone()).await.unwrap();

        old_networks(&world.engine).await.unwrap();
        let left = [&old, &used, &without_caddy, &foreign].map(|name| there("network", name));
        docker(&["rm", "-f", &user]);
        assert_eq!(left, [false, true, true, true]);
        assert_eq!((live.left(), binned.left()), (ALL, ALL));
        assert_eq!(world.visit("live.apps.test", "/").await.unwrap(), (200, "live".into()));
    });
}
