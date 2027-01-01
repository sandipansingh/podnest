//! More copies of an app while it is busy, with real load on a real app.

mod world;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::TcpListener,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use futures_util::future::join_all;
use podnest_actions::areas::{
    autoscale::{Choice, choice, choose},
    copies::ChangeEnvironment,
    deploys::{RestartApp, StopApp},
    environments::CreateEnvironment,
    servers::Credentials,
    services::ChangeService,
};
use podnest_db::{
    entities::{environments, servers, service_servers, services},
    kinds::{DeployState, ServerKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use podnest_engine::{
    autoscale::{look, start},
    repair::repair,
};
use serde_json::json;
use tokio::time::sleep;
use world::{App, World, docker, run, runs};

const FILE: &str = "FROM busybox:1.37\nCOPY www /app/www\nRUN chmod +x /app/www/cgi-bin/*\n\
    CMD exec httpd -f -p $PORT -h /app/www\n";
/// Counts for a while, and then says who it is and repeats what it got.
const WORK: &str = "#!/bin/sh\nbody=$(head -c \"${CONTENT_LENGTH:-0}\")\ni=0\n\
    while [ $i -lt 20000 ]; do i=$((i+1)); done\n\
    printf 'Content-Type: text/plain\\r\\n\\r\\n%s %s' \"$(hostname)\" \"$body\"\n";
const ECHO: &str = "#!/bin/sh\nprintf 'Content-Type: text/plain\\r\\n\\r\\n%s %s' \
    \"$(hostname)\" \"$(head -c \"${CONTENT_LENGTH:-0}\")\"\n";

const YES: Option<bool> = Some(true);

fn all(deploy: &str) -> Vec<Option<bool>> {
    let name = |n| if n == 1 { deploy.to_owned() } else { format!("{deploy}-{n}") };
    (1..=4).map(|n| runs(&name(n))).collect()
}

fn push(app: &App<'_>, text: &str) {
    let files = [
        ("Dockerfile", FILE),
        ("www/index.html", text),
        ("www/cgi-bin/work", WORK),
        ("www/cgi-bin/echo", ECHO),
    ];
    app.push(&files);
}

/// One to four copies, each with a fifth of a core.
async fn busy_app(world: &World) -> App<'_> {
    let app = world.app("shop").await;
    let mut change = ChangeService::new(&app.id);
    change.settings.insert("most_copies".into(), json!(4));
    change.settings.insert("cpu_milli".into(), json!(200));
    world.act(change).await;
    push(&app, "one");
    app
}

/// Sends something and returns who answered. Fails if the answer is not the right one.
async fn send(world: &World, path: &str, body: &str) -> Result<String, String> {
    let ask = world.ask("POST", "shop.apps.test", path).body(body.to_owned());
    let answer = ask.send().await.map_err(|error| format!("{error:?}"))?;
    let status = answer.status().as_u16();
    let text = answer.text().await.map_err(|error| format!("{error:?}"))?;
    match text.split_once(' ') {
        Some((name, back)) if status == 200 && back == body => Ok(name.to_owned()),
        _ => Err(format!("{status}: {text}")),
    }
}

const CHECK: &str = "X-Podnest-Check: 1";

/// Asks a copy in the way that its visitors take inside Caddy.
fn ask(world: &World, deploy: &str, copy: u16, more: &[&str]) -> Option<String> {
    let to = format!("X-Podnest-To: {deploy}.podnest-{}:8080", world.environment);
    let url = format!("http://127.0.0.1:{}/cgi-bin/echo", 19_999 + copy);
    let caddy = world.caddy();
    let mut args = vec!["exec", &caddy, "wget", "-q", "-O", "-", "--header", &to];
    args.extend(more);
    args.push(&url);
    let output = Command::new("docker").args(args).output().unwrap();
    output.status.success().then(|| String::from_utf8(output.stdout).unwrap())
}

/// Looks again and again, with this time between two looks for Podnest.
async fn look_until(world: &World, step: Duration, deploy: &str, copies: [Option<bool>; 4]) {
    let start = Instant::now();
    while all(deploy) != copies {
        assert!(start.elapsed() < Duration::from_secs(90), "{:?}, not {copies:?}", all(deploy));
        look(&world.engine).await.unwrap();
        sleep(Duration::from_millis(2100)).await;
        world.team.clock.advance(step);
    }
}

#[test]
fn copies_come_with_the_load_and_go_after_it() {
    run(async {
        let world = World::new().await;
        let app = busy_app(&world).await;
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(all(&one.id), [YES, None, None, None]);

        let (end, busy) = (AtomicBool::new(false), AtomicBool::new(true));
        let visitor = async |number: usize| {
            let (mut wrong, mut count) = (BTreeMap::<String, u32>::new(), 0);
            while !end.load(Ordering::Relaxed) {
                let kind = if busy.load(Ordering::Relaxed) { "work" } else { "echo" };
                let (path, body) = (format!("/cgi-bin/{kind}"), format!("{number} {count}"));
                if let Err(error) = send(&world, &path, &body).await {
                    *wrong.entry(error).or_default() += 1;
                }
                count += 1;
                if kind == "echo" {
                    sleep(Duration::from_secs(1)).await;
                }
            }
            (wrong, count)
        };
        let person = async {
            look_until(&world, Duration::from_secs(61), &one.id, [YES; 4]).await;
            // All of them get visitors.
            let start = Instant::now();
            let mut names = BTreeSet::new();
            while names.len() < 4 {
                assert!(start.elapsed() < Duration::from_secs(30), "{names:?}");
                names.insert(send(&world, "/cgi-bin/echo", "").await.unwrap());
            }
            repair(&world.engine).await.unwrap();
            assert_eq!(all(&one.id), [YES; 4]);

            // A new version starts with as many, because the load is still there.
            push(&app, "two");
            let two = app.deploy().await;
            assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
            assert_eq!(all(&two.id), [YES; 4]);

            // The version before stops first. Until then, nobody else touches the containers.
            world.team.clock.advance(Duration::from_secs(31));
            world.finish().await;
            busy.store(false, Ordering::Relaxed);
            // One that goes gets no new visitors first, and still runs for those that it has.
            let caddy = world.caddy();
            let start = Instant::now();
            let closed = loop {
                assert!(start.elapsed() < Duration::from_secs(60), "none goes");
                look(&world.engine).await.unwrap();
                let closed = docker(&["exec", &caddy, "ls", "/config/podnest/closed"]);
                if !closed.is_empty() {
                    break closed;
                }
                sleep(Duration::from_millis(2100)).await;
                world.team.clock.advance(Duration::from_secs(151));
            };
            assert_eq!(closed, format!("{}-4", two.id));
            assert_eq!(all(&two.id), [YES; 4]);
            let check = |copy: u16| ask(&world, &two.id, copy, &["--header", CHECK]).is_some();
            assert_eq!([1, 2, 3, 4].map(check), [true, true, true, false]);
            let one_left = [YES, None, None, None];
            look_until(&world, Duration::from_secs(151), &two.id, one_left).await;
            repair(&world.engine).await.unwrap();
            assert_eq!(all(&two.id), [YES, None, None, None]);
            end.store(true, Ordering::Relaxed);
        };
        let (visits, ()) = tokio::join!(join_all((0..6).map(visitor)), person);
        let count: u32 = visits.iter().map(|(_, count)| count).sum();
        let wrong: Vec<_> = visits.into_iter().filter(|(wrong, _)| !wrong.is_empty()).collect();
        assert!(count > 100 && wrong.is_empty(), "{count} {wrong:?}");
        let caddy = world.caddy();
        assert_eq!(docker(&["exec", &caddy, "ls", "/config/podnest/closed"]), "");
    });
}

#[test]
fn a_copy_that_is_not_there_costs_no_request() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = busy_app(&world).await;
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        // Until its first check after a change of the config, Caddy does not know that a copy is not
        // there. So whatever is sent to one reaches the first copy.
        let name = ask(&world, &one.id, 1, &[]).unwrap();
        for copy in 2..=4 {
            let answer = ask(&world, &one.id, copy, &["--post-data", "an order"]);
            assert_eq!(answer, Some(format!("{name}an order")), "copy {copy}");
            // Caddy's own check still says that it is not there.
            assert_eq!(ask(&world, &one.id, copy, &["--header", CHECK]), None, "copy {copy}");
        }

        // Nobody can start one more, because the image is gone.
        let image = one.image.as_ref().unwrap();
        docker(&["tag", image, &format!("{image}-kept")]);
        docker(&["rmi", image]);
        let end = AtomicBool::new(false);
        let visitor = async |number: usize| {
            while !end.load(Ordering::Relaxed) {
                send(&world, "/cgi-bin/work", &number.to_string()).await.unwrap();
            }
        };
        let person = async {
            let start = Instant::now();
            let db = world.cx.db.read();
            while choice(db, &app.id).await.unwrap().is_none_or(|choice| choice.problem.is_none()) {
                assert!(start.elapsed() < Duration::from_secs(60));
                look(&world.engine).await.unwrap();
                sleep(Duration::from_millis(2100)).await;
            }
            end.store(true, Ordering::Relaxed);
            choice(db, &app.id).await.unwrap().unwrap()
        };
        let (_, choice) = tokio::join!(join_all((0..4).map(visitor)), person);
        docker(&["tag", &format!("{image}-kept"), image]);
        docker(&["rmi", &format!("{image}-kept")]);
        assert_eq!(choice.copies, 1);
        assert!(choice.problem.unwrap().starts_with("It is busy, but no more could start"));
        assert_eq!(all(&one.id), [YES, None, None, None]);

        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(all(&one.id), [YES, None, None, None]);
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        look(&world.engine).await.unwrap();
        assert_eq!(all(&one.id), [Some(false), None, None, None]);
    }));
}

/// An app whose live version has this many copies, as if it had been busy.
async fn grown_app(world: &World, copies: u16) -> (App<'_>, String) {
    let app = busy_app(world).await;
    chosen(world, &app, copies).await;
    let one = app.deploy().await;
    assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
    (app, one.id)
}

async fn chosen(world: &World, app: &App<'_>, copies: u16) {
    let tx = world.cx.db.begin_write().await.unwrap();
    let at_ms = world.cx.clock.now_ms();
    choose(&tx, &app.id, &Choice { copies, at_ms, problem: None }).await.unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn an_app_that_a_person_stops_does_not_grow() {
    run(async {
        let world = World::new().await;
        let (app, one) = grown_app(&world, 1).await;
        let end = AtomicBool::new(false);
        let visitor = async || {
            while !end.load(Ordering::Relaxed) {
                // The app stops in the end.
                send(&world, "/cgi-bin/work", "").await.ok();
            }
        };
        let grow = async {
            while !end.load(Ordering::Relaxed) {
                look(&world.engine).await.unwrap();
                sleep(Duration::from_millis(2100)).await;
            }
        };
        let stop = async {
            let start = Instant::now();
            while choice(world.cx.db.read(), &app.id).await.unwrap().unwrap().copies == 1 {
                assert!(start.elapsed() < Duration::from_secs(60));
                sleep(Duration::from_millis(1)).await;
            }
            // More copies start now. Asking Docker about them here would take too long.
            world.act(StopApp { id: app.id.clone() }).await;
            end.store(true, Ordering::Relaxed);
        };
        tokio::join!(join_all((0..4).map(|_| visitor())), grow, stop);
        // The job that stops the app did not run yet.
        assert_eq!(all(&one), [YES, None, None, None]);
        assert_eq!(choice(world.cx.db.read(), &app.id).await.unwrap().unwrap().copies, 1);
    });
}

#[test]
fn a_server_that_never_answers_does_not_hold_up_the_others() {
    run(async {
        let world = World::new().await;
        let far = world.app("far").await;
        let mut change = ChangeService::new(&far.id);
        change.settings.insert("most_copies".into(), json!(4));
        world.act(change).await;
        push(&far, "far");
        assert_eq!(far.deploy().await.state, DeployState::Ready);
        let (app, _) = grown_app(&world, 1).await;

        // It takes the connection, and then says nothing.
        let mut key = Credentials::generate().unwrap();
        key.host_key = Some(key.public_key.clone());
        let plain = serde_json::to_vec(&key).unwrap();
        let sealed = world.cx.secrets.seal(&plain, "servers:a_far").unwrap();
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let tx = world.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("a_far".into()),
            name: Set("far".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("127.0.0.1".into())),
            port: Set(Some(silent.local_addr().unwrap().port().into())),
            username: Set(Some("root".into())),
            key_sealed: Set(Some(sealed.into())),
            status: Set("ready".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::ServerId, Expr::value("a_far"))
            .filter(services::Column::Id.eq(&far.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let end = AtomicBool::new(false);
        let visitor = async || {
            while !end.load(Ordering::Relaxed) {
                send(&world, "/cgi-bin/work", "").await.ok();
            }
        };
        let looks = async {
            let begin = Instant::now();
            while choice(world.cx.db.read(), &app.id).await.unwrap().unwrap().copies == 1 {
                let before = Instant::now();
                start(&world.engine).await.unwrap();
                let took = before.elapsed();
                assert!(took < Duration::from_secs(5), "a look took {took:?}");
                assert!(begin.elapsed() < Duration::from_secs(60), "it does not grow");
                sleep(Duration::from_millis(2100)).await;
            }
            end.store(true, Ordering::Relaxed);
        };
        tokio::join!(join_all((0..4).map(|_| visitor())), looks);
    });
}

#[test]
fn copies_that_are_too_many_go_when_the_app_gets_more_servers() {
    run(async {
        let world = World::new().await;
        let (app, one) = grown_app(&world, 3).await;
        assert_eq!(all(&one), [YES, YES, YES, None]);
        let tx = world.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("srv_far".into()),
            name: Set("far".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("far".into())),
            status: Set("offline".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        service_servers::Entity::insert(service_servers::ActiveModel {
            id: Set("sse_1".into()),
            replicas: Set(1),
            service_id: Set(app.id.clone()),
            server_id: Set("srv_far".into()),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        look_until(&world, Duration::from_secs(16), &one, [YES, None, None, None]).await;
    });
}

#[test]
fn copies_that_are_too_many_do_not_stay_in_the_old_environment() {
    run(async {
        let mut other = Other(String::new());
        let world = World::new().await;
        let home = environments::Entity::find_by_id(&world.environment)
            .one(world.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        other.0 = world.act(CreateEnvironment::new(home.project_id, "staging")).await.id;
        let (app, one) = grown_app(&world, 3).await;
        chosen(&world, &app, 2).await;
        let to = ChangeEnvironment { service_id: app.id.clone(), environment_id: other.0.clone() };
        world.act(to).await;
        world.finish().await;
        assert_eq!(all(&one), [YES, YES, None, None]);
    });
}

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
