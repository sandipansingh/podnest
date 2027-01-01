//! Podnest looks for new commits by itself, without a message of the Git host. They need Docker.

mod git_host;
mod world;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use git_host::{Shop, backend};
use podnest_actions::areas::{
    compose::{CreateCompose, Stack},
    deploy_times::{DeployTimes, QuietTime, SetDeployTimes},
    deploy_waits::{SetDeployWait, held},
    deploys::{CreateDeploy, Rollback},
    git_polls::{Looked, SetGitPoll, last},
    services::{ChangeService, DeleteService, SourceSpec},
};
use podnest_db::{
    entities::{connections, deploys, jobs},
    kinds::{ConnectionKind, DeployState, DeployTrigger, JobState, SourceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use podnest_engine::work::Every;
use serde_json::json;
use tokio::{net::TcpListener, time::sleep};
use world::{App, World, git, run};

async fn check(world: &World, name: &str) {
    let every = inventory::iter::<Every>.into_iter().find(|every| every.name == name).unwrap();
    (every.run)(world.engine.clone()).await.unwrap();
}

/// Podnest looks when it is time, and does all work that comes from it.
async fn after(world: &World, minutes: u64) {
    world.team.clock.advance(Duration::from_secs(minutes * 60));
    check(world, "git_polls").await;
    world.finish().await;
}

async fn look_every(world: &World, service_id: &str, every_minutes: Option<u32>) {
    world.act(SetGitPoll { service_id: service_id.into(), every_minutes }).await;
}

async fn deploys_of(world: &World, service_id: &str) -> Vec<deploys::Model> {
    let rows = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(service_id));
    rows.order_by_asc(deploys::Column::Number).all(world.cx.db.read()).await.unwrap()
}

async fn commits_of(world: &World, service_id: &str) -> Vec<String> {
    let all = deploys_of(world, service_id).await;
    all.into_iter().filter_map(|deploy| deploy.commit_sha).collect()
}

async fn looked(world: &World, service_id: &str) -> Looked {
    last(world.cx.db.read(), service_id).await.unwrap().unwrap()
}

/// A Git server without sign-in, which counts how often somebody asked what is new.
struct Open {
    address: String,
    asked: Arc<AtomicUsize>,
    down: Arc<AtomicBool>,
    /// It answers only after this is over.
    slow: Arc<AtomicBool>,
}

impl Open {
    async fn start(root: PathBuf) -> Self {
        Self::start_at(root, "127.0.0.1").await
    }

    async fn start_at(root: PathBuf, host: &str) -> Self {
        podnest_integrations::network::allow_this_machine();
        let (asked, down) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let slow = Arc::new(AtomicBool::new(false));
        let state = (asked.clone(), down.clone(), slow.clone());
        let answer = move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let ((asked, down, slow), root) = (state.clone(), root.clone());
            async move {
                if uri.path().ends_with("/info/refs") {
                    asked.fetch_add(1, Ordering::Relaxed);
                }
                while slow.load(Ordering::Relaxed) {
                    sleep(Duration::from_millis(20)).await;
                }
                if down.load(Ordering::Relaxed) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                let path = uri.path().replacen(".git/", "/.git/", 1).replacen("/acme/", "/", 1);
                backend(&root, &path, method, &uri, &headers, &body).await as Response
            }
        };
        let listener = TcpListener::bind((host, 0)).await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(answer);
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { address, asked, down, slow }
    }

    /// The questions since the last call.
    fn asked(&self) -> usize {
        self.asked.swap(0, Ordering::Relaxed)
    }

    /// Lets an app take its code from here, with only the address.
    async fn gives(&self, world: &World, service_id: &str, folder: &str, branch: Option<&str>) {
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(format!("{}/{folder}.git", self.address));
        source.branch = branch.map(Into::into);
        let mut change = ChangeService::new(service_id);
        change.source = Some(source);
        world.act(change).await;
        world.remember_images(service_id);
    }
}

async fn open_shop(world: &World) -> (App<'_>, Open) {
    let app = world.app("shop").await;
    let host = Open::start(app.folder.parent().unwrap().to_owned()).await;
    host.gives(world, &app.id, "shop", Some("main")).await;
    (app, host)
}

#[test]
fn a_new_commit_at_a_plain_address_deploys_once() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let (app, host) = open_shop(&world).await;
        let one = app.push_text("one");
        // Off by default.
        after(&world, 60).await;
        assert_eq!(host.asked(), 0);

        // It does not start with an app that nobody deployed yet.
        look_every(&world, &app.id, Some(5)).await;
        after(&world, 1).await;
        assert!(host.asked() > 0);
        assert!(deploys_of(&world, &app.id).await.is_empty());
        app.deploy().await;
        after(&world, 5).await;
        assert_eq!(deploys_of(&world, &app.id).await.len(), 1);

        let two = app.push_text("two");
        after(&world, 5).await;
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "two");
        after(&world, 5).await;
        after(&world, 60).await;
        assert_eq!(commits_of(&world, &app.id).await, [one, two]);
        let last = deploys_of(&world, &app.id).await.pop().unwrap();
        assert_eq!((last.state, last.trigger), (DeployState::Ready, DeployTrigger::Push));

        // Off again: nothing asks any more.
        look_every(&world, &app.id, None).await;
        app.push_text("three");
        host.asked();
        after(&world, 120).await;
        assert_eq!((host.asked(), deploys_of(&world, &app.id).await.len()), (0, 2));
    }));
}

#[test]
fn what_was_pushed_before_it_was_switched_on_is_found() {
    run(async {
        let world = World::new().await;
        let (app, _host) = open_shop(&world).await;
        let one = app.push_text("one");
        app.deploy().await;
        let two = app.push_text("two");
        look_every(&world, &app.id, Some(60)).await;
        after(&world, 1).await;
        assert_eq!(commits_of(&world, &app.id).await, [one, two]);
    });
}

#[test]
fn an_app_that_is_deployed_by_hand_looks_again_afterwards() {
    run(async {
        let world = World::new().await;
        let (app, _host) = open_shop(&world).await;
        app.push_text("one");
        app.deploy().await;
        look_every(&world, &app.id, Some(5)).await;
        after(&world, 6).await;
        app.set("deploy_by_hand", json!(true)).await;
        app.push_text("two");
        after(&world, 6).await;
        assert_eq!(deploys_of(&world, &app.id).await.len(), 1);
        app.set("deploy_by_hand", json!(false)).await;
        after(&world, 6).await;
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "two");
        assert_eq!(deploys_of(&world, &app.id).await.len(), 2);
    });
}

#[test]
fn a_webhook_and_a_look_never_deploy_a_commit_twice() {
    run(async {
        // The second one follows the main branch without its name.
        for branch in [Some("main".to_owned()), None] {
            let world = World::new().await;
            let shop = Shop::new(&world, "github").await;
            shop.follow(|source| source.branch = branch).await;
            let mut wanted = vec![shop.app.push_text("one")];
            shop.app.deploy().await;
            look_every(&world, &shop.app.id, Some(5)).await;
            after(&world, 1).await;

            // The message comes first.
            wanted.push(shop.app.push_text("two"));
            shop.pushed(&wanted[1]).await;
            after(&world, 5).await;
            assert_eq!(commits_of(&world, &shop.app.id).await, wanted);

            // Podnest sees it first.
            wanted.push(shop.app.push_text("three"));
            after(&world, 5).await;
            shop.pushed(&wanted[2]).await;
            assert_eq!(commits_of(&world, &shop.app.id).await, wanted);

            // Both at the same moment.
            wanted.push(shop.app.push_text("four"));
            assert_eq!(shop.send(shop.message("main", &wanted[3])).await.0, 200);
            after(&world, 5).await;
            shop.wait().await;
            assert_eq!(commits_of(&world, &shop.app.id).await, wanted);
            shop.shows("/", "four").await;
        }
    });
}

/// Two jobs for one app could run at the same moment, and each would find the commit new.
#[test]
fn whoever_sees_a_commit_there_is_only_one_job_for_it() {
    run(async {
        for branch in [Some("main".to_owned()), None] {
            let world = World::new().await;
            let shop = Shop::new(&world, "github").await;
            shop.follow(|source| source.branch = branch).await;
            shop.app.push_text("one");
            shop.app.deploy().await;
            look_every(&world, &shop.app.id, Some(5)).await;
            after(&world, 1).await;

            let two = shop.app.push_text("two");
            world.team.clock.advance(Duration::from_secs(300));
            check(&world, "git_polls").await;
            check(&world, "git.missed").await;
            assert_eq!(shop.send(shop.message("main", &two)).await.0, 200);
            let waiting = jobs::Entity::find().filter(jobs::Column::State.eq(JobState::Waiting));
            let waiting = waiting.all(world.cx.db.read()).await.unwrap();
            let pushes = waiting.iter().filter(|job| job.payload.0["handler"] == "git.push");
            assert_eq!(pushes.count(), 1, "{waiting:?}");
        }
    });
}

#[test]
fn a_forced_push_back_deploys_but_a_choice_of_a_person_stays() {
    run(async {
        let world = World::new().await;
        let (app, _host) = open_shop(&world).await;
        let one = app.push_text("one");
        let first = app.deploy().await.id;
        look_every(&world, &app.id, Some(5)).await;
        let two = app.push_text("two");
        after(&world, 5).await;
        git(&app.folder, &["reset", "-q", "--hard", &one]);
        after(&world, 5).await;
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "one");
        let mut wanted = vec![one.clone(), two, one];
        assert_eq!(commits_of(&world, &app.id).await, wanted);

        // Somebody goes back, and nothing is new since then.
        wanted.push(app.push_text("three"));
        after(&world, 5).await;
        world.act(Rollback { deploy_id: first }).await;
        world.finish().await;
        after(&world, 5).await;
        after(&world, 60).await;
        assert_eq!(commits_of(&world, &app.id).await, wanted);
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "one");
    });
}

#[test]
fn the_rules_for_pushes_count_here_too() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        shop.follow(|source| source.watch_paths = vec!["/www".into()]).await;
        let service_id = shop.app.id.clone();
        shop.app.push_text("one");
        shop.app.deploy().await;
        look_every(&world, &service_id, Some(5)).await;
        after(&world, 5).await;

        // The commit says no.
        shop.app.push_text("two");
        git(&shop.app.folder, &["commit", "-q", "--amend", "-m", "Not yet [skip ci]"]);
        after(&world, 5).await;
        assert_eq!(shop.deploys().await.len(), 1);
        // Nothing changed in the chosen folder.
        git(&shop.app.folder, &["reset", "-q", "--hard", "HEAD~1"]);
        std::fs::write(shop.app.folder.join("README"), "words").unwrap();
        git(&shop.app.folder, &["add", "-A"]);
        git(&shop.app.folder, &["commit", "-qm", "words"]);
        after(&world, 5).await;
        assert_eq!(shop.deploys().await.len(), 1);

        // It waits for its tests, also while Podnest goes on looking.
        world.act(SetDeployWait { service_id, on: true, without_tests: false }).await;
        let three = shop.app.push_text("three");
        shop.host.tests.say(&three, &[("unit", "")]);
        after(&world, 5).await;
        after(&world, 5).await;
        let waits = held(world.cx.db.read(), &shop.app.id).await.unwrap().unwrap();
        assert_eq!(waits.commit, three);
        assert_eq!(shop.deploys().await.len(), 1);
        shop.host.tests.say(&three, &[("unit", "success")]);
        after(&world, 1).await;
        after(&world, 1).await;
        shop.shows("/", "three").await;
        assert_eq!(shop.deploys().await.len(), 2);
    });
}

#[test]
fn a_host_that_does_not_answer_is_asked_less_often() {
    run(async {
        let world = World::new().await;
        let (app, host) = open_shop(&world).await;
        app.push_text("one");
        app.deploy().await;
        look_every(&world, &app.id, Some(5)).await;
        after(&world, 1).await;
        host.asked();

        host.down.store(true, Ordering::Relaxed);
        let two = app.push_text("two");
        let mut looks = 0;
        for _ in 0..48 {
            after(&world, 5).await;
            looks += usize::from(host.asked() > 0);
        }
        // After 5, 10, 20, 40 and 80 minutes, and then after more than an hour.
        assert!((4..=7).contains(&looks), "{looks} looks in 4 hours");
        let state = looked(&world, &app.id).await;
        assert!(state.fails >= 4 && state.problem.is_some(), "{state:?}");
        // The app did nothing wrong, so there is no failed deploy.
        assert_eq!(deploys_of(&world, &app.id).await.len(), 1);

        host.down.store(false, Ordering::Relaxed);
        after(&world, 6 * 60).await;
        assert_eq!(commits_of(&world, &app.id).await.last(), Some(&two));
        let state = looked(&world, &app.id).await;
        assert_eq!((state.fails, state.problem), (0, None));
    });
}

#[test]
fn apps_with_the_same_code_share_one_question() {
    run(async {
        let world = World::new().await;
        let (app, host) = open_shop(&world).await;
        app.push_text("one");
        look_every(&world, &app.id, Some(5)).await;
        after(&world, 1).await;
        let alone = host.asked();
        let mut all = vec![app.id.clone()];
        for number in 0..4 {
            // They join at different moments, with different times between their looks.
            let other = world.app(&format!("other-{number}")).await;
            host.gives(&world, &other.id, "shop", Some("main")).await;
            look_every(&world, &other.id, Some([5, 15, 60][number % 3])).await;
            all.push(other.id.clone());
            after(&world, 2).await;
        }
        host.asked();
        for _ in 0..12 {
            after(&world, 5).await;
            assert_eq!(host.asked(), alone);
        }
        // Another branch is another question.
        git(&app.folder, &["branch", "next"]);
        host.gives(&world, &all[1], "shop", Some("next")).await;
        after(&world, 5).await;
        assert_eq!(host.asked(), 2 * alone);
        // What is in the bin asks nothing.
        for id in &all {
            world.act(DeleteService { id: id.clone() }).await;
        }
        world.finish().await;
        after(&world, 60).await;
        assert_eq!(host.asked(), 0);
    });
}

#[test]
fn a_compose_project_from_git_looks_too() {
    run(async {
        let world = World::new().await;
        let (app, host) = open_shop(&world).await;
        let push = |text: &str| {
            let web = format!("mkdir /www; echo {text} > /www/index.html; httpd -f -h /www");
            let web = json!({ "image": "busybox:1.37", "command": ["sh", "-c", web] });
            app.push(&[("compose.yaml", &json!({ "services": { "web": web } }).to_string())])
        };
        let one = push("one");
        let mut stack = Stack::new("");
        stack.path = Some("compose.yaml".into());
        let mut new = CreateCompose::new(&world.environment, "stack", stack);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(format!("{}/shop.git", host.address));
        new.source = Some(source);
        let id = world.act(new).await.id;
        world.remember_images(&id);
        world.act(CreateDeploy::new(&id, None)).await;
        world.finish().await;
        look_every(&world, &id, Some(5)).await;
        after(&world, 1).await;
        let two = push("two");
        after(&world, 5).await;
        let all = deploys_of(&world, &id).await;
        assert_eq!(commits_of(&world, &id).await, [one, two], "{all:?}");
        assert!(all.iter().any(|deploy| deploy.state == DeployState::Ready), "{all:?}");
        assert_eq!(all[1].trigger, DeployTrigger::Push);
    });
}

#[test]
fn a_new_tag_is_found() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "gitlab").await;
        shop.follow(|source| {
            source.branch = None;
            source.tag_pattern = Some("v*".into());
        })
        .await;
        let tag = |name: &str| git(&shop.app.folder, &["tag", "-a", "-m", "a release", name]);
        let one = shop.app.push_text("one");
        tag("v1.9");
        shop.app.deploy().await;
        look_every(&world, &shop.app.id, Some(15)).await;
        after(&world, 1).await;
        shop.app.push_text("not released");
        tag("other");
        after(&world, 15).await;
        assert_eq!(shop.deploys().await.len(), 1);
        let two = shop.app.push_text("two");
        tag("v1.10");
        after(&world, 15).await;
        // The host tells about it as well.
        shop.send(shop.message("refs/tags/v1.10", &two)).await;
        world.finish().await;
        // A fix for an older version.
        shop.app.push_text("a fix");
        tag("v1.9.1");
        after(&world, 15).await;
        shop.wait().await;
        assert_eq!(commits_of(&world, &shop.app.id).await, [one, two]);
        assert_eq!(shop.deploys().await[1].branch.as_deref(), Some("v1.10"));
    });
}

/// Quiet times hold every new version back until they are over.
#[test]
fn a_commit_that_is_found_in_a_quiet_time_waits_and_deploys_once() {
    run(async {
        let world = World::new().await;
        let (app, _host) = open_shop(&world).await;
        let one = app.push_text("one");
        app.deploy().await;
        look_every(&world, &app.id, Some(5)).await;
        after(&world, 1).await;
        // At 10:00 of a day that is quiet from 09:00 until 17:00.
        let minutes = world.cx.clock.now_ms() / 60_000;
        after(&world, (34 * 60 - minutes % 1440) as u64 % 1440).await;
        let (from, until) = ("09:00".to_owned(), "17:00".to_owned());
        let quiet = vec![QuietTime { days: (1..=7).collect(), from, until }];
        let times = Some(DeployTimes { time_zone: "UTC".to_owned(), quiet });
        world.act(SetDeployTimes { service_id: app.id.clone(), times }).await;

        let two = app.push_text("two");
        for _ in 0..3 {
            after(&world, 5).await;
        }
        let all = deploys_of(&world, &app.id).await;
        assert_eq!((all.len(), all[1].state), (2, DeployState::Queued));
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "one");
        after(&world, 7 * 60).await;
        after(&world, 5).await;
        assert_eq!(commits_of(&world, &app.id).await, [one, two]);
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "two");
    });
}

/// Many teams have a GitLab of their own. A slow one holds up only itself.
#[test]
fn two_hosts_with_the_same_kind_of_connection_are_asked_side_by_side() {
    run(async {
        let world = World::new().await;
        let mut hosts = Vec::new();
        for (name, ip) in [("one", "127.0.0.1"), ("two", "127.0.0.2")] {
            let app = world.app(name).await;
            app.push_text(name);
            let host = Open::start_at(app.folder.parent().unwrap().to_owned(), ip).await;
            // Not with the action, because that refuses the address of this machine.
            let id = format!("con_{name}");
            let plain = json!({ "url": host.address, "token": "abc" }).to_string();
            let sealed = world.cx.secrets.seal(plain.as_bytes(), &format!("connections:{id}"));
            let row = connections::ActiveModel {
                id: Set(id.clone()),
                team_id: Set(world.team.id.clone()),
                kind: Set(ConnectionKind::Git),
                provider: Set("gitlab".into()),
                name: Set(name.into()),
                settings_sealed: Set(sealed.unwrap().into()),
                status: Set("unchecked".into()),
            };
            let tx = world.cx.db.begin_write().await.unwrap();
            connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            let mut source = SourceSpec::of(SourceKind::Git);
            (source.connection_id, source.repo) = (Some(id), Some(format!("acme/{name}")));
            let mut change = ChangeService::new(&app.id);
            change.source = Some(source);
            world.act(change).await;
            look_every(&world, &app.id, Some(5)).await;
            host.slow.store(true, Ordering::Relaxed);
            hosts.push((app.id.clone(), host));
        }
        // Each answers only after both were asked. One after the other, the first gives up.
        let both_asked = async {
            let asked = |(_, host): &(String, Open)| host.asked.load(Ordering::Relaxed) > 0;
            for _ in 0..1500 {
                if hosts.iter().all(asked) {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
            hosts.iter().for_each(|(_, host)| host.slow.store(false, Ordering::Relaxed));
        };
        tokio::join!(check(&world, "git_polls"), both_asked);
        for (id, _) in &hosts {
            let state = looked(&world, id).await;
            assert_eq!((state.fails, state.problem), (0, None));
        }
    });
}
