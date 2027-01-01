//! Newer versions of images, with a real registry and real apps. They need Docker.

mod world;

use std::time::Duration;

use podnest_actions::{
    LOCAL_SERVER, Outcome,
    areas::{
        deploys::Rollback,
        image_updates::{
            ChangeImageUpdates, HOUR_MS, Mode, Seen, State, Updating, Wanted, save_seen, seen,
            state,
        },
        projects::CreateProject,
        services::{ChangeService, CreateService, DeleteService, SourceSpec},
        templates::{ChangeTeamTemplate, CreateTeamTemplate, TeamTemplateContent},
    },
    testing::Team,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{deploys, environments, services, settings, templates},
    kinds::{DeployState, DeployTrigger, ServiceKind, SourceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    deploy::take_with_builder,
    image_updates::{look, remember},
};
use serde_json::json;
use world::{
    App, World, docker,
    registry::{PASSWORD, Registry},
    run,
};

const READY: &str = "deploy.update_ready";
const DONE: &str = "deploy.updated";

async fn choose(world: &World, id: &str, mode: Mode) {
    let auto = mode == Mode::Auto;
    let (hour, zone) = (auto.then_some(3), auto.then(|| "UTC".to_owned()));
    let wanted = Wanted { mode, hour, time_zone: zone };
    world.act(ChangeImageUpdates { service_id: id.into(), wanted }).await;
}

async fn seen_of(world: &World, id: &str) -> (Seen, State) {
    let seen = seen(world.cx.db.read(), id).await.unwrap();
    let state = state(&world.service(id).await, &seen);
    (seen, state)
}

async fn look_after(world: &World, hours: u64) {
    world.team.clock.advance(Duration::from_secs(hours * 3600));
    look(&world.engine).await.unwrap();
    world.finish().await;
}

/// Goes on until this many minutes after the chosen hour, and looks.
async fn at_the_hour(world: &World, app: &App<'_>, minutes: i64) {
    let at = seen(world.cx.db.read(), &app.id).await.unwrap().update_at.unwrap();
    let wait = at + minutes * 60_000 - world.cx.clock.now_ms();
    world.team.clock.advance(Duration::from_millis(wait.try_into().unwrap()));
    look(&world.engine).await.unwrap();
    world.finish().await;
    // Once more, to see how the deploy ended.
    look(&world.engine).await.unwrap();
    world.finish().await;
}

async fn count(world: &World, id: &str) -> u64 {
    let rows = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(id));
    rows.count(world.cx.db.read()).await.unwrap()
}

#[test]
fn a_newer_version_is_told_once() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:6", "one")).await;
        // Also a place that hears only about this app.
        world.hears_only_about(&app.id).await;
        let first = app.deploy().await;
        assert_eq!(first.state, DeployState::Ready, "{:?}", first.reason);
        // Off by default: nobody asks, and nothing is saved.
        look_after(&world, 7).await;
        assert_eq!(seen_of(&world, &app.id).await.0, Seen::default());

        choose(&world, &app.id, Mode::Tell).await;
        look_after(&world, 0).await;
        assert_eq!(seen_of(&world, &app.id).await.1, State::NothingNewer);
        registry.publish("shop:6", "two");
        // Not every minute.
        look_after(&world, 0).await;
        assert_eq!(seen_of(&world, &app.id).await.1, State::NothingNewer);
        for _ in 0..3 {
            look_after(&world, 7).await;
            assert_eq!(seen_of(&world, &app.id).await.1, State::Newer);
        }
        let told = world.told_of(READY).await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["title"], "A newer version for shop is out");
        assert_eq!(count(&world, &app.id).await, 1);
        assert_eq!(app.visit("/").await.1, "one");

        // The next one is news again, and after a deploy all is well.
        registry.publish("shop:6", "three");
        look_after(&world, 7).await;
        assert_eq!(world.told_of(READY).await.len(), 2);
        app.deploy().await;
        look_after(&world, 0).await;
        assert_ne!(seen_of(&world, &app.id).await.1, State::Newer);
        assert_eq!(app.visit("/").await.1, "three");
    }));
}

#[test]
fn an_app_updates_at_its_hour_and_a_broken_version_never_goes_live() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:6", "one")).await;
        app.deploy().await;
        choose(&world, &app.id, Mode::Auto).await;
        look_after(&world, 0).await;
        registry.publish("shop:6", "two");

        // Before the hour nothing happens, and if Podnest was off then, not in the middle of the day.
        at_the_hour(&world, &app, -1).await;
        assert_eq!(count(&world, &app.id).await, 1);
        at_the_hour(&world, &app, 5 * 60).await;
        assert_eq!(count(&world, &app.id).await, 1);
        let next = seen_of(&world, &app.id).await.0.update_at.unwrap();
        assert_eq!(next % (24 * HOUR_MS), 3 * HOUR_MS);

        at_the_hour(&world, &app, 1).await;
        assert_eq!(app.visit("/").await.1, "two");
        assert_eq!(seen_of(&world, &app.id).await.1, State::Newest);
        let done = world.told_of(DONE).await;
        assert_eq!(done.len(), 1, "{done:?}");
        assert_eq!(done[0]["title"], "shop was updated");
        let rows = deploys::Entity::find().order_by_desc(deploys::Column::Id);
        let last = rows.one(world.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(last.trigger, DeployTrigger::Schedule);
        // The same version is not deployed again.
        at_the_hour(&world, &app, 1).await;
        assert_eq!(count(&world, &app.id).await, 2);

        registry.publish_with("shop:6", "three", "CMD [\"false\"]");
        at_the_hour(&world, &app, 1).await;
        assert_eq!(count(&world, &app.id).await, 3);
        assert_eq!(app.visit("/").await.1, "two");
        assert_eq!(seen_of(&world, &app.id).await.1, State::Newer);
        assert_eq!(world.told_of_failures().await.len(), 1);
        at_the_hour(&world, &app, 1).await;
        assert_eq!(count(&world, &app.id).await, 3, "the broken version was tried twice");

        registry.publish("shop:6", "four");
        at_the_hour(&world, &app, 1).await;
        assert_eq!(app.visit("/").await.1, "four");
        assert_eq!(world.told_of(DONE).await.len(), 2);
        assert!(world.told_of(READY).await.is_empty());
    }));
}

#[test]
fn nothing_updates_against_what_a_person_did() {
    run(async {
        let world = World::new().await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:6", "one")).await;
        let first = app.deploy().await;
        choose(&world, &app.id, Mode::Auto).await;
        look_after(&world, 0).await;
        registry.publish("shop:6", "two");
        at_the_hour(&world, &app, 1).await;
        // Whoever goes back has a reason.
        world.act(Rollback { deploy_id: first.id }).await;
        world.finish().await;
        registry.publish("shop:6", "three");
        at_the_hour(&world, &app, 1).await;
        assert_eq!((count(&world, &app.id).await, &*app.visit("/").await.1), (2, "one"));

        // Another image that nobody deployed yet.
        let other = world.image_app("other", &registry.publish("other:1", "one")).await;
        other.deploy().await;
        choose(&world, &other.id, Mode::Auto).await;
        look_after(&world, 0).await;
        let mut change = ChangeService::new(&other.id);
        let repo = Some(registry.publish("other:2", "two"));
        change.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Image) });
        world.act(change).await;
        at_the_hour(&world, &other, 1).await;
        assert_eq!(count(&world, &other.id).await, 1);

        // In the bin nothing is asked, and what is gone for good is forgotten.
        world.act(DeleteService { id: other.id.clone() }).await;
        world.finish().await;
        let before = seen_of(&world, &other.id).await.0;
        look_after(&world, 30).await;
        assert_eq!(seen_of(&world, &other.id).await.0, before);
    });
}

#[test]
fn a_private_registry_is_asked_with_its_login_and_a_dead_one_holds_up_nobody() {
    run(async {
        let world = World::new().await;
        world.wants_messages().await;
        let registry = Registry::private().await;
        let image = registry.publish("acme/shop:1", "one");
        let app = world.image_app("shop", &image).await;
        let connect = async |password: &str| {
            let id = world.connect(&registry.address, password).await;
            let mut change = ChangeService::new(&app.id);
            change.source = Some(SourceSpec {
                repo: Some(image.clone()),
                connection_id: Some(id),
                ..SourceSpec::of(SourceKind::Image)
            });
            world.act(change).await;
        };
        connect(PASSWORD).await;
        app.deploy().await;
        let dead = world.image_app("dead", "127.0.0.1:9/shop:1").await;
        choose(&world, &dead.id, Mode::Tell).await;
        choose(&world, &app.id, Mode::Tell).await;
        look_after(&world, 0).await;
        let (seen, state) = seen_of(&world, &app.id).await;
        assert_eq!((&seen.problem, state), (&None, State::NothingNewer));
        assert_eq!(seen.newest, Some(registry.digest("acme/shop:1").await));
        let problem = seen_of(&world, &dead.id).await.0.problem.unwrap();
        assert!(problem.contains("does not answer"), "{problem}");
        // It is not asked again every minute.
        let next = seen_of(&world, &dead.id).await.0.look_at;
        assert!(next >= world.cx.clock.now_ms() + 6 * HOUR_MS);

        connect("wrong-password").await;
        look_after(&world, 7).await;
        let (seen, _) = seen_of(&world, &app.id).await;
        let problem = seen.problem.unwrap();
        assert!(problem.contains("does not let Podnest read"), "{problem}");
        assert!(!problem.contains("wrong-password"));
        assert!(world.told_of(READY).await.is_empty());
    });
}

#[test]
fn what_a_deploy_downloads_can_be_remembered_for_sure() {
    run(async {
        let world = World::new().await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:6", "one")).await;
        let found = async || {
            podnest_actions::areas::services::Found::find(world.cx.db.read(), &app.id)
                .await
                .unwrap()
        };
        let source = SourceSpec::find(world.cx.db.read(), &app.id).await.unwrap().unwrap();
        remember(&world.engine, &found().await, &source, "dep_1").await;
        assert_eq!(seen_of(&world, &app.id).await.0, Seen::default());
        choose(&world, &app.id, Mode::Tell).await;
        remember(&world.engine, &found().await, &source, "dep_1").await;
        let known = seen_of(&world, &app.id).await.0.known;
        assert_eq!((known.len(), known[0].sure), (1, true));
        // Every deploy does it by itself, so its app is known to be up to date.
        app.deploy().await;
        look_after(&world, 0).await;
        assert_eq!(seen_of(&world, &app.id).await.1, State::Newest);
    });
}

/// A one-click service whose first version is live.
async fn one_click(world: &World, template: &str) -> String {
    let id = new_id("svc");
    let tx = world.cx.db.begin_write().await.unwrap();
    services::Entity::insert(services::ActiveModel {
        id: Set(id.clone()),
        environment_id: Set(world.environment.clone()),
        server_id: Set(podnest_actions::LOCAL_SERVER.into()),
        kind: Set(ServiceKind::Template),
        name: Set("Our notes".into()),
        slug: Set("our-notes".into()),
        settings: Set(Json(json!({ "template": template }))),
        version: Set(Some("1".into())),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    deploys::Entity::insert(deploys::ActiveModel {
        id: Set("dep_1".into()),
        service_id: Set(id.clone()),
        number: Set(1),
        state: Set(DeployState::Ready),
        url_id: Set("one".into()),
        trigger: Set(DeployTrigger::Manual),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    world.set_live(&id, "dep_1").await;
    id
}

#[test]
fn a_newer_tested_version_of_a_one_click_service_is_told_once() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        world.finish().await;
        // The engine's own list replaces the whole table once, and would take this one out again.
        let listed = || {
            settings::Entity::find()
                .filter(settings::Column::Key.eq("templates.catalog"))
                .one(world.cx.db.read())
        };
        for _ in 0..600 {
            if listed().await.unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(listed().await.unwrap().is_some(), "the list of one-click services is not there");
        let list = async |version: &str| {
            let tx = world.cx.db.begin_write().await.unwrap();
            templates::Entity::delete_many()
                .filter(templates::Column::Id.eq("tpl_notes-test"))
                .exec(&*tx)
                .await
                .unwrap();
            templates::Entity::insert(templates::ActiveModel {
                id: Set("tpl_notes-test".into()),
                slug: Set("notes-test".into()),
                name: Set("Notes".into()),
                version: Set(version.into()),
                source: Set("https://example.com".into()),
                license: Set("MIT".into()),
                definition: Set("{}".into()),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        };
        list("1").await;
        let id = one_click(&world, "notes-test").await;

        choose(&world, &id, Mode::Tell).await;
        look(&world.engine).await.unwrap();
        assert_eq!(seen_of(&world, &id).await.1, State::Newest);
        list("2").await;
        for _ in 0..2 {
            world.team.clock.advance(Duration::from_secs(7 * 3600));
            look(&world.engine).await.unwrap();
        }
        assert_eq!(seen_of(&world, &id).await.1, State::Newer);
        let told = world.told_of(READY).await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["title"], "A newer version for Our notes is out");
    }));
}

#[test]
fn a_newer_version_of_a_teams_own_template_is_told_once() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants_messages().await;
        world.finish().await;
        let content = |image: &str| -> TeamTemplateContent {
            let compose = format!("services: {{ web: {{ image: '{image}' }} }}");
            serde_json::from_value(json!({ "name": "Notes", "compose": compose })).unwrap()
        };
        let new = CreateTeamTemplate::new(&world.team.id, content("busybox:1.36"));
        let template = world.act(new).await.id;
        let id = one_click(&world, &template).await;
        choose(&world, &id, Mode::Tell).await;
        look(&world.engine).await.unwrap();
        let (seen, state) = seen_of(&world, &id).await;
        assert_eq!((state, seen.image.as_str(), seen.problem), (State::Newest, "Notes", None));

        let content = content("busybox:1.37");
        world.act(ChangeTeamTemplate { id: template.clone(), content }).await;
        look_after(&world, 7).await;
        look_after(&world, 7).await;
        assert_eq!(seen_of(&world, &id).await.1, State::Newer);
        let told = world.told_of(READY).await;
        assert_eq!(told.len(), 1, "{told:?}");
        let text = told[0]["text"].as_str().unwrap();
        // Podnest has tested nothing here.
        assert!(text.starts_with("Your team saved a newer version of Notes."), "{text}");

        // Another team's template does not exist for it, whatever its version.
        let tx = world.cx.db.begin_write().await.unwrap();
        let theirs = format!("team_template:team_other:{template}");
        settings::Entity::update_many()
            .set(settings::ActiveModel { key: Set(theirs), ..Default::default() })
            .filter(settings::Column::Key.eq(format!("team_template:{}:{template}", world.team.id)))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        look_after(&world, 7).await;
        let problem = seen_of(&world, &id).await.0.problem;
        assert_eq!(problem.as_deref(), Some("Its template was deleted, so there are no updates."));
    }));
}

/// Another registry with the same images, that only the builder reaches.
struct Inside(String);

impl Drop for Inside {
    fn drop(&mut self) {
        std::process::Command::new("docker").args(["rm", "-f", &self.0]).output().ok();
    }
}

/// Teams without rights on the server download through the builder, which keeps what it had.
#[test]
fn the_builder_takes_the_newer_version_of_the_same_name() {
    run(async {
        let world = World::new().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        let name = format!("podnest-app/{}:one", world.environment);
        let take = async |image: &str| {
            take_with_builder(&world.engine.builder, &*host, image, None, &name).await.unwrap();
        };
        // It wakes the builder, whose network the registry gets.
        take("docker.io/library/busybox:1.37").await;

        let outside = Registry::start().await;
        outside.publish("shop:6", "one");
        let port = outside.address.rsplit_once(':').unwrap().1;
        let of = docker(&["ps", "-q", "--filter", &format!("publish={port}")]);
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let inside = Inside(new_id("podnest-test-registry"));
        let network = format!("container:{}", world.buildkit());
        let listen = format!("REGISTRY_HTTP_ADDR=127.0.0.1:{free}");
        let place = ["--network", &network, "--volumes-from", &of, "-e", &listen];
        docker(&[&["run", "-d", "--name", &inside.0], &place[..], &["registry:2"]].concat());
        tokio::time::sleep(Duration::from_secs(2)).await;

        let text = || docker(&["run", "--rm", &name, "cat", "/www/index.html"]);
        let image = format!("127.0.0.1:{free}/shop:6");
        take(&image).await;
        assert_eq!(text(), "one");
        outside.publish("shop:6", "two");
        take(&image).await;
        assert_eq!(text(), "two");
    });
}

/// Also not with a registry that never answers, and with many apps that wait for their deploy.
#[test]
fn one_team_cannot_hold_up_another() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let quiet = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let image = format!("{}/shop:1", quiet.local_addr().unwrap());
        let change = async |id: &str, change: &(dyn Fn(&mut Seen) + Sync)| {
            let tx = world.cx.db.begin_write().await.unwrap();
            save_seen(&tx, id, change).await.unwrap();
            tx.commit().await.unwrap();
        };
        let now = world.cx.clock.now_ms();
        // This team has the first places in every order.
        let mut waiting = Vec::new();
        for number in 0..44 {
            let app = world.image_app(&format!("app-{number}"), &image).await;
            choose(&world, &app.id, Mode::Tell).await;
            change(&app.id, &|seen| seen.look_at = 0).await;
            if number < 22 {
                waiting.push(app.id);
            }
        }
        let tx = world.cx.db.begin_write().await.unwrap();
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set("dep_1".into()),
            service_id: Set(waiting[0].clone()),
            number: Set(1),
            state: Set(DeployState::Queued),
            url_id: Set("one".into()),
            trigger: Set(DeployTrigger::Schedule),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let updating = Updating { deploy_id: "dep_1".into(), image: image.clone() };
        for id in &waiting {
            change(id, &|seen| seen.updating = Some(updating.clone())).await;
        }

        let other = Team::add(&world.cx, "other").await;
        let act = async |project: CreateProject| match podnest_actions::run(
            &world.cx,
            &other.owner,
            project,
        )
        .await
        .unwrap()
        {
            Outcome::Done { value, .. } => value.id,
            _ => panic!("it waits for approval"),
        };
        let project = act(CreateProject::new(&other.id, "Their shop")).await;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(world.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        // It is that team's hour, and its next ordinary look is far away.
        let mut theirs = CreateService::new(&environment.id, ServiceKind::App, "theirs");
        let repo = Some("127.0.0.1:9/shop:1".into());
        theirs.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Image) });
        let Outcome::Done { value: theirs, .. } =
            podnest_actions::run(&world.cx, &other.owner, theirs).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        let auto = Wanted { mode: Mode::Auto, hour: Some(3), time_zone: Some("UTC".into()) };
        let auto = ChangeImageUpdates { service_id: theirs.id.clone(), wanted: auto };
        podnest_actions::run(&world.cx, &other.owner, auto).await.unwrap();
        change(&theirs.id, &|seen| {
            (seen.look_at, seen.update_at) = (now + 6 * HOUR_MS, Some(now - 1));
        })
        .await;

        let (engine, id) = (world.engine.clone(), theirs.id.clone());
        let looking = tokio::spawn(async move { look(&engine).await });
        let started = std::time::Instant::now();
        while seen_of(&world, &id).await.0.update_at.unwrap() < now {
            assert!(started.elapsed() < Duration::from_secs(12), "the other team had to wait");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        looking.abort();
        // Those that wait for their deploy were left alone.
        assert_eq!(seen_of(&world, &waiting[0]).await.0.updating, Some(updating));
        drop(quiet);
    }));
}
