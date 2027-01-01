//! The nightly check for known holes. One test needs Docker and mirror.gcr.io.

use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::Duration,
};

use podnest_actions::{
    Cx, LOCAL_SERVER, Outcome,
    areas::{
        hole_watch::{self, SetHoleWatch, TellAbout, Watch},
        notifications::only,
        projects::CreateProject,
        server_safety::{Hole, Severity},
        services::CreateService,
    },
    run,
    testing::Team,
};
use podnest_core::{Config, Error, new_id};
use podnest_db::{
    entities::{environments, jobs, notification_targets, services},
    kinds::{EnvironmentKind, JobState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    hole_watch::{check, order_due, save},
    host::{Host, LocalHost},
    routes::Caddy,
    server_safety::{Holes, SCANNER},
};
use serde_json::{Value, json};

const HOUR: Duration = Duration::from_secs(60 * 60);

fn local() -> LocalHost {
    LocalHost::new("/var/run/docker.sock".into(), &Config::from_env().unwrap())
}

fn engine(cx: &Cx) -> Engine {
    let config =
        Config { dashboard_domain: Some("podnest.test".into()), ..Config::from_env().unwrap() };
    let caddy = Caddy::new("/nowhere/admin.sock".into());
    // Nothing is built here, so its container is never started.
    let builder = Arc::new(Builder::new(&new_id("podnest-test-none"), IDLE).unwrap());
    Engine::new(cx.clone(), config, Arc::new(local()), caddy, builder)
}

/// An install with one place that hears about apps, and the environment of a project.
async fn install(cx: &Cx, team: &Team) -> String {
    let project = run(cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap();
    let Outcome::Done { value: project, .. } = project else { panic!("it waits for approval") };
    let tx = cx.db.begin_write().await.unwrap();
    let place = notification_targets::ActiveModel {
        id: Set(new_id("ntf")),
        team_id: Set(team.id.clone()),
        provider: Set("webhook".into()),
        name: Set("Hook".into()),
        settings_sealed: Set(String::new().into()),
        events: Set(Json(json!(["app.*"]))),
    };
    notification_targets::Entity::insert(place).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    let environments = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read());
    environments.await.unwrap().unwrap().id
}

async fn app(cx: &Cx, team: &Team, environment: &str, name: &str) -> String {
    let create = CreateService::new(environment, ServiceKind::App, name);
    let app = run(cx, &team.owner, create).await.unwrap();
    let Outcome::Done { value: output, .. } = app else { panic!("it waits for approval") };
    output.id
}

async fn watch(cx: &Cx, team: &Team, on: bool) {
    let watch = Watch { tell_about: TellAbout::High, hour: 3, time_zone: "UTC".into() };
    let set = SetHoleWatch { server_id: LOCAL_SERVER.into(), watch: on.then_some(watch) };
    run(cx, &team.owner, set).await.unwrap();
}

/// The messages that were sent, and forgets them.
async fn messages(cx: &Cx) -> Vec<Value> {
    let rows = jobs::Entity::find().all(cx.db.read()).await.unwrap();
    let notices = rows.into_iter().filter(|job| job.payload.0["handler"] == "notify");
    let notices: Vec<_> = notices.map(|job| (job.id, job.payload.0["notice"].clone())).collect();
    let tx = cx.db.begin_write().await.unwrap();
    for (id, _) in &notices {
        jobs::Entity::delete_by_id(id).exec(&*tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    notices.into_iter().map(|(_, notice)| notice).collect()
}

async fn checks(cx: &Cx) -> usize {
    let rows = jobs::Entity::find().all(cx.db.read()).await.unwrap();
    rows.iter().filter(|job| job.payload.0["handler"] == hole_watch::HANDLER).count()
}

/// Every check that was ordered is over.
async fn end_checks(cx: &Cx) {
    let tx = cx.db.begin_write().await.unwrap();
    let done =
        jobs::Entity::update_many().col_expr(jobs::Column::State, Expr::value(JobState::Done));
    done.exec(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

fn hole(severity: Severity, id: &str) -> Hole {
    Hole {
        severity,
        id: id.into(),
        program: "openssl".into(),
        version: "3.0".into(),
        fixed_in: Some("3.1".into()),
    }
}

fn holes(ids: &[&str]) -> Holes {
    let all = ids.iter().map(|id| hole(Severity::Critical, id)).collect::<HashSet<_>>();
    Holes { known: true, all, too_many: false }
}

#[tokio::test]
async fn a_check_is_ordered_once_a_night_and_only_while_it_is_on() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let engine = engine(&cx);
        order_due(&engine).await.unwrap();
        assert_eq!(checks(&cx).await, 0);

        watch(&cx, &team, true).await;
        assert_eq!(checks(&cx).await, 1, "the first one runs at once");
        // The night comes while the first one still runs.
        team.clock.advance(HOUR * 25);
        order_due(&engine).await.unwrap();
        assert_eq!(checks(&cx).await, 1);
        end_checks(&cx).await;
        for _ in 0..3 {
            order_due(&engine).await.unwrap();
        }
        assert_eq!(checks(&cx).await, 2);
        end_checks(&cx).await;
        team.clock.advance(HOUR * 24);
        order_due(&engine).await.unwrap();
        assert_eq!(checks(&cx).await, 3);

        end_checks(&cx).await;
        watch(&cx, &team, false).await;
        team.clock.advance(HOUR * 48);
        order_due(&engine).await.unwrap();
        assert_eq!(checks(&cx).await, 3);
    })
    .await;
}

#[tokio::test]
async fn a_team_hears_about_each_hole_once_and_nothing_is_lost_when_a_check_fails() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let engine = engine(&cx);
        let home = install(&cx, &team).await;
        let shop = app(&cx, &team, &home, "Shop").await;
        let found = async |result| save(&engine, LOCAL_SERVER, &shop, result).await.unwrap();
        assert!(!found(Ok(holes(&["CVE-1"]))).await, "it is off");
        assert_eq!(messages(&cx).await.len(), 0);
        watch(&cx, &team, true).await;

        found(Ok(holes(&["CVE-1", "CVE-2"]))).await;
        let sent = messages(&cx).await;
        assert_eq!(sent.len(), 1, "one message for all of them");
        assert_eq!((&sent[0]["event"], &sent[0]["level"]), (&json!("app.holes"), &json!("error")));
        assert_eq!(sent[0]["title"], "Shop has known security holes");
        let text = sent[0]["text"].as_str().unwrap();
        assert!(text.contains("openssl 3.0 (CVE-1, critical, closed in 3.1)"), "{text}");
        assert_eq!(sent[0]["url"], format!("https://podnest.test/security-holes/{shop}"));

        found(Ok(holes(&["CVE-1", "CVE-2"]))).await;
        found(Err(Error::conflict("The scanner could not read it."))).await;
        let saved = hole_watch::found(cx.db.read(), &shop).await.unwrap().unwrap();
        assert_eq!(saved.app.problem.as_deref(), Some("The scanner could not read it."));
        found(Ok(holes(&["CVE-1", "CVE-2"]))).await;
        assert_eq!(messages(&cx).await.len(), 0);

        found(Ok(holes(&["CVE-1", "CVE-2", "CVE-3"]))).await;
        let sent = messages(&cx).await;
        assert_eq!(sent[0]["title"], "Shop has a known security hole");
        assert!(!sent[0]["text"].as_str().unwrap().contains("CVE-1"), "{sent:?}");

        // A place that hears only about one app.
        let other = app(&cx, &team, &home, "Other").await;
        let place = notification_targets::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        for (only, heard) in [(&other, 0), (&shop, 1)] {
            let tx = cx.db.begin_write().await.unwrap();
            only::save(&tx, &place.id, std::slice::from_ref(only)).await.unwrap();
            tx.commit().await.unwrap();
            found(Ok(holes(&[&format!("CVE-only-{heard}")]))).await;
            assert_eq!(messages(&cx).await.len(), heard);
        }
    })
    .await;
}

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("the docker command");
    assert!(out.status.success(), "docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Images and containers, removed at the end.
struct Made(&'static str, String);

impl Drop for Made {
    fn drop(&mut self) {
        Command::new("docker").args([self.0, "-f", &self.1]).output().ok();
    }
}

fn image(dockerfile: &str, name: &str, content: &[u8]) -> Made {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("Dockerfile"), dockerfile).unwrap();
    fs::write(folder.path().join(name), content).unwrap();
    let image = Made("rmi", new_id("podnest-test-holes"));
    docker(&["build", "-q", "-t", &image.1, folder.path().to_str().unwrap()]);
    image
}

/// The scanner as it is, but it trusts who this machine trusts. Some test machines look into all
/// traffic.
fn scanner() -> Made {
    let trusted = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from);
    let trusted = trusted.unwrap_or_else(|| "/etc/ssl/certs/ca-certificates.crt".into());
    let dockerfile = format!("FROM {SCANNER}\nCOPY ca.crt /etc/ssl/certs/ca-certificates.crt\n");
    image(&dockerfile, "ca.crt", &fs::read(trusted).unwrap())
}

/// What pip leaves behind. Version 2.0 has holes that are long known, and 99.0 has none.
fn django(version: &str) -> Made {
    let metadata = format!("Metadata-Version: 2.1\nName: Django\nVersion: {version}\n");
    let dockerfile = "FROM busybox:1.37\nCOPY METADATA /usr/lib/python3/site-packages/Django.dist-info/METADATA\n";
    image(dockerfile, "METADATA", metadata.as_bytes())
}

fn start(image: &str, service_id: &str) -> Made {
    start_with(image, service_id, "dev.podnest.test=1")
}

fn start_with(image: &str, service_id: &str, label: &str) -> Made {
    let container = Made("rm", new_id("podnest-test-watched"));
    let service = format!("dev.podnest.service={service_id}");
    let labels = ["--label", "dev.podnest.managed=true", "--label", &service, "--label", label];
    let run = ["run", "-d", "--name", &container.1];
    docker(&[&run[..], &labels, &[image, "sleep", "600"]].concat());
    container
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_app_with_an_old_program_is_found_and_told_once() {
    let host = local();
    host.pull_image("busybox:1.37").await.unwrap();
    let (old, new) = (django("2.0"), django("99.0"));
    both(async |db| {
        let (cx, team) = Team::new(db).await;
        let engine = engine(&cx);
        let home = install(&cx, &team).await;
        let shop = app(&cx, &team, &home, "Shop").await;
        let parts = app(&cx, &team, &home, "Parts").await;
        let preview = app(&cx, &team, &home, "Preview").await;
        // A preview of the same app, in an environment of its own.
        let tx = cx.db.begin_write().await.unwrap();
        let home = environments::Entity::find_by_id(&home).one(&*tx).await.unwrap().unwrap();
        let other = environments::Model {
            id: new_id("env"),
            name: "pr-1".into(),
            kind: EnvironmentKind::Preview,
            ..home
        };
        let id = other.id.clone();
        environments::Entity::insert(environments::ActiveModel::from(other).reset_all())
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::EnvironmentId, Expr::value(id))
            .filter(services::Column::Id.eq(&preview))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let first = start(&old.1, &shop);
        // Several containers, and only one of them is old.
        let _parts = [start("busybox:1.37", &parts), start(&old.1, &parts)];
        let _preview = start(&old.1, &preview);
        let look = async || {
            let scanner = scanner();
            check(&engine, &host, &scanner.1, LOCAL_SERVER).await.unwrap();
            assert_eq!(docker(&["images", "-q", &scanner.1]), "", "the scanner is gone");
            let left = ["volume", "ls", "-q", "--filter", "name=podnest-image-scan"];
            assert_eq!(docker(&left), "", "the list is gone");
        };
        let again = async || {
            team.clock.advance(HOUR);
            let tx = cx.db.begin_write().await.unwrap();
            hole_watch::order(&tx, LOCAL_SERVER, cx.clock.now_ms()).await.unwrap();
            tx.commit().await.unwrap();
        };
        let known = async || hole_watch::found(cx.db.read(), &shop).await.unwrap();

        check(&engine, &host, "podnest-test-nothing", LOCAL_SERVER).await.unwrap();
        assert_eq!(known().await, None, "it is off");
        watch(&cx, &team, true).await;
        look().await;
        let found = known().await.unwrap();
        assert!(found.app.critical > 0 && found.told.len() > 1, "{found:?}");
        assert_eq!(found.app.worst[0].program, "Django");
        assert_eq!(hole_watch::found(cx.db.read(), &preview).await.unwrap(), None);
        let sent = messages(&cx).await;
        let titles: BTreeSet<_> = sent.iter().map(|one| one["title"].as_str().unwrap()).collect();
        let both = ["Parts has known security holes", "Shop has known security holes"];
        assert_eq!((sent.len(), titles), (2, BTreeSet::from(both)));
        let last = hole_watch::last(cx.db.read(), LOCAL_SERVER).await.unwrap().unwrap();
        assert_eq!((last.ended_at.is_some(), last.problem), (true, None));

        again().await;
        look().await;
        assert_eq!(messages(&cx).await.len(), 0);
        assert!(known().await.unwrap().at > found.at, "it was checked again");

        drop(first);
        let _second = start(&new.1, &shop);
        // Somebody's command in the old version is not the app.
        let _command = start_with(&old.1, &shop, "dev.podnest.command=run_1");
        again().await;
        look().await;
        let found = known().await.unwrap();
        assert_eq!((found.app.known, found.app.critical, found.told.len()), (true, 0, 0));
        assert_eq!(messages(&cx).await.len(), 0);
    })
    .await;
}
