//! Several copies of an app on the same server. With copies on other servers too, it is in
//! `spread.rs`.

mod world;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        copies::ChangeEnvironment,
        deploys::{RestartApp, Rollback, StartApp, StopApp, WAKE},
        environments::CreateEnvironment,
        ports::{PortProtocol, SetPorts, WantedPort},
        services::ChangeService,
        volumes::CreateVolume,
    },
};
use podnest_db::{
    entities::{alerts, environments},
    kinds::{AlertState, DeployState},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait},
    testing::both,
};
use podnest_engine::repair::{look_for_crashes, repair};
use serde_json::json;
use tokio::time::sleep;
use world::{App, World, docker, run, runs};

/// The containers of a version.
fn names(deploy: &str, copies: usize) -> Vec<String> {
    let name = |copy| if copy == 1 { deploy.to_owned() } else { format!("{deploy}-{copy}") };
    (1..=copies).map(name).collect()
}

fn all(deploy: &str) -> Vec<Option<bool>> {
    names(deploy, 4).iter().map(|name| runs(name)).collect()
}

/// Makes each copy of a version say which one it is.
fn say_numbers(deploy: &str, copies: usize) {
    for (name, number) in names(deploy, copies).iter().zip(1..) {
        docker(&["exec", name, "sh", "-c", &format!("echo {number} > /app/www/index.html")]);
    }
}

/// What visitors get now. Each copy gets some of them.
async fn answers(app: &App<'_>) -> BTreeSet<String> {
    let mut answers = BTreeSet::new();
    for _ in 0..30 {
        let (status, text) = app.visit("/").await;
        answers.insert(format!("{status} {}", text.trim()));
    }
    answers
}

async fn until_answers(app: &App<'_>, wanted: &[&str]) {
    let wanted: BTreeSet<String> = wanted.iter().map(|text| format!("200 {text}")).collect();
    let start = Instant::now();
    loop {
        let now = answers(app).await;
        if now == wanted {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{now:?}, not {wanted:?}");
    }
}

const YES: Option<bool> = Some(true);
const NO: Option<bool> = Some(false);

#[test]
fn several_copies_share_the_visitors() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.set("copies", json!(3)).await;
        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(all(&one.id), [YES, YES, YES, None]);
        say_numbers(&one.id, 3);
        until_answers(&app, &["1", "2", "3"]).await;

        // One is gone. Nobody notices, and repair makes only that one again.
        docker(&["rm", "-f", &format!("{}-2", one.id)]);
        assert_eq!(answers(&app).await, ["200 1".to_owned(), "200 3".to_owned()].into());
        docker(&["rm", "-f", &one.id]);
        assert_eq!(answers(&app).await, ["200 3".to_owned()].into());
        repair(&world.engine).await.unwrap();
        assert_eq!(all(&one.id), [YES, YES, YES, None]);
        until_answers(&app, &["version one", "3"]).await;

        // A deploy loses no visitor.
        let end = Arc::new(AtomicBool::new(false));
        let visits = async {
            let mut answers = BTreeMap::<u16, u32>::new();
            while !end.load(Ordering::Relaxed) {
                *answers.entry(app.visit("/").await.0).or_default() += 1;
            }
            answers
        };
        app.push_text("version two");
        let deploy = async {
            let two = app.deploy().await;
            sleep(Duration::from_secs(1)).await;
            end.store(true, Ordering::Relaxed);
            two
        };
        let (two, visits) = tokio::join!(deploy, visits);
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert!(visits.keys().eq([&200]), "{visits:?}");
        assert_eq!(answers(&app).await, ["200 version two".to_owned()].into());
        // A smaller number counts from the next deploy on.
        app.set("copies", json!(2)).await;
        let one = two;
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(answers(&app).await, ["200 version two".to_owned()].into());
        // The old ones finish their requests, also when repair looks meanwhile.
        repair(&world.engine).await.unwrap();
        assert_eq!(
            (all(&one.id), all(&two.id)),
            (vec![YES, YES, YES, None], vec![YES, YES, None, None])
        );
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!(all(&one.id), [NO, NO, NO, None]);

        // Back to the first version, with as many as it had.
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        say_numbers(&one.id, 3);
        until_answers(&app, &["1", "2", "3"]).await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!(all(&two.id), [NO, NO, None, None]);

        // One is enough for a visit to an old version, and it sleeps again.
        let tx = world.cx.db.begin_write().await.unwrap();
        let visit = NewJob {
            kind: JobKind::Check,
            payload: json!({ "handler": WAKE, "deploy_id": two.id }),
            server_id: LOCAL_SERVER.into(),
            group_key: None,
            run_at_ms: 0,
        };
        enqueue(&tx, visit).await.unwrap();
        tx.commit().await.unwrap();
        world.finish().await;
        assert_eq!(all(&two.id), [YES, NO, None, None]);
        world.act(Rollback { deploy_id: two.id.clone() }).await;
        world.finish().await;
        assert_eq!(all(&two.id), [YES, YES, None, None]);

        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(all(&two.id), [NO, NO, None, None]);
        repair(&world.engine).await.unwrap();
        assert_eq!(all(&two.id), [NO, NO, None, None]);
        world.act(StartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(all(&two.id), [YES, YES, None, None]);
        say_numbers(&two.id, 2);
        until_answers(&app, &["1", "2"]).await;
    }));
}

#[test]
fn copies_follow_their_app_to_another_environment() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.set("copies", json!(2)).await;
        app.push_text("hello");
        let one = app.deploy().await;
        let home = environments::Entity::find_by_id(&world.environment);
        let project = home.one(world.cx.db.read()).await.unwrap().unwrap().project_id;
        let staging = world.act(CreateEnvironment::new(project, "staging")).await.id;
        world.more.lock().unwrap().push(staging.clone());
        let environment_id = staging.clone();
        world.act(ChangeEnvironment { service_id: app.id.clone(), environment_id }).await;
        world.finish().await;
        for name in names(&one.id, 2) {
            let label = "{{index .Config.Labels \"dev.podnest.environment\"}}";
            assert_eq!(docker(&["inspect", "-f", label, &name]), staging);
        }
        say_numbers(&one.id, 2);
        until_answers(&app, &["1", "2"]).await;
    });
}

#[test]
fn a_version_goes_live_only_if_all_copies_work() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        app.deploy().await;

        // It works only as long as it is alone with the version that is live. Docker's own server
        // for names is the first address in the answer.
        let first = "if [ $(nslookup shop 127.0.0.11 | grep -c ^Address) -gt 3 ]; then exit 7; fi\n\
                     exec httpd -f -p $PORT -h /app/www";
        let mut change = ChangeService::new(&app.id);
        change.settings.insert("copies".into(), json!(2));
        change.settings.insert("start_command".into(), json!(first));
        world.act(change).await;
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Failed);
        let reason = two.reason.unwrap();
        assert!(reason.starts_with("Copy 2: ") && reason.contains("exit code 7"), "{reason}");
        assert_eq!(all(&two.id), [None; 4]);
        assert_eq!(answers(&app).await, ["200 version one".to_owned()].into());
    });
}

/// The version was deployed with two copies, and got a volume later.
#[test]
fn an_app_with_a_volume_never_starts_twice() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.set("copies", json!(2)).await;
        app.push_text("hello");
        let one = app.deploy().await;
        assert_eq!(all(&one.id), [YES, YES, None, None]);
        app.set("copies", json!(1)).await;
        world.act(CreateVolume::new(&app.id, "data", "/data")).await;
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(all(&one.id), [YES, None, None, None]);
        repair(&world.engine).await.unwrap();
        assert_eq!(all(&one.id), [YES, None, None, None]);
        // An alert about crashes does not wait for a copy that never comes.
        let tx = world.cx.db.begin_write().await.unwrap();
        let alert = alerts::ActiveModel {
            id: Set("alr_1".into()),
            team_id: Set(world.team.id.clone()),
            service_id: Set(Some(app.id.clone())),
            server_id: Set(None),
            rule: Set("app.crashing".into()),
            state: Set(AlertState::Open),
            opened_at: Set(1),
            closed_at: Set(None),
        };
        alert.insert(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        look_for_crashes(&world.engine).await.unwrap();
        world.team.clock.advance(Duration::from_secs(301));
        look_for_crashes(&world.engine).await.unwrap();
        let alert = alerts::Entity::find_by_id("alr_1").one(world.cx.db.read()).await;
        assert_eq!(alert.unwrap().unwrap().state, AlertState::Closed);
        assert_eq!(answers(&app).await, ["200 hello".to_owned()].into());
    });
}

/// The list of its containers is older than the volume then.
#[test]
fn a_volume_that_comes_during_a_deploy_gets_one_copy() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let mut change = ChangeService::new(&app.id);
        let wait = "while [ ! -e /tmp/go ]; do sleep 0.1; done\n\
                    exec httpd -f -p $PORT -h /app/www";
        change.settings.insert("copies".into(), json!(2));
        change.settings.insert("start_command".into(), json!(wait));
        world.act(change).await;
        app.push_text("hello");
        let id = app.queue().await;
        let meanwhile = async {
            let start = Instant::now();
            while runs(&id) != YES {
                assert!(start.elapsed() < Duration::from_secs(60));
                sleep(Duration::from_millis(20)).await;
            }
            app.set("copies", json!(1)).await;
            world.act(CreateVolume::new(&app.id, "data", "/data")).await;
            docker(&["exec", &id, "touch", "/tmp/go"]);
        };
        tokio::join!(world.finish(), meanwhile);
        let one = world.deploy(&id).await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(all(&id)[1..], [None; 3]);
    });
}

/// Going back brings a version that had two copies, and only one of them could have the port.
#[test]
fn an_app_with_a_port_never_starts_twice() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.set("copies", json!(2)).await;
        app.push_text("version one");
        let one = app.deploy().await;
        app.set("copies", json!(1)).await;
        let port = TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        let wanted =
            WantedPort { container: 8080, server: Some(port), protocol: PortProtocol::Tcp };
        world.act(SetPorts { service_id: app.id.clone(), ports: vec![wanted] }).await;
        world.finish().await;
        assert_eq!(all(&one.id), [YES, None, None, None]);
        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert_eq!(all(&one.id), [YES, None, None, None]);
        let answer = reqwest::Client::builder().no_proxy().build().unwrap();
        let answer = answer.get(format!("http://127.0.0.1:{port}")).send().await.unwrap();
        assert_eq!(answer.text().await.unwrap().trim(), "version one");
    });
}
