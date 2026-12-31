//! Whole deploys: from a commit in Git to a visitor's answer. They need Docker.

mod world;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        backups::GO_BACK,
        deploys::{
            CancelDeploy, CreateDeploy, RestartApp, ResumeDeploys, Rollback, StartApp, StopApp,
            UploadDeploy, Waking, upload_file, uploads, wake,
        },
        gate::SetLoginGate,
        services::{CreateService, SourceSpec},
        volumes::{CreateVolume, DeleteVolume, RestoreVolume},
    },
    set_instance_team,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{deploys, domains, jobs, services, settings},
    kinds::{DeployState, ServiceKind, SourceKind},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{deploy::take_with_builder, repair::repair};
use serde_json::json;
use tokio::{net::TcpListener, time::sleep};
use world::{SITE, World, docker, git, registry::Registry, run, runs};

#[test]
fn a_good_app_goes_live() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        let commit = app.push_text("version one");
        let id = app.queue().await;

        let watch = async {
            let mut states = vec![];
            loop {
                let state = world.deploy(&id).await.state;
                if states.last() != Some(&state) {
                    states.push(state);
                }
                if state == DeployState::Ready {
                    return states;
                }
                sleep(Duration::from_millis(2)).await;
            }
        };
        let (states, ()) = tokio::join!(watch, world.finish());
        let all = [
            DeployState::Queued,
            DeployState::Building,
            DeployState::Starting,
            DeployState::Checking,
            DeployState::Ready,
        ];
        assert_eq!(states, all);
        assert_eq!(app.live().await.as_deref(), Some(&*id));
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        let deploy = world.deploy(&id).await;
        assert_eq!(deploy.commit_sha.as_deref(), Some(&*commit));
        assert_eq!(deploy.commit_message.as_deref(), Some("a change"));
        assert_eq!(deploy.branch.as_deref(), Some("main"));
        assert!(deploy.live_at.is_some() && deploy.reason.is_none());
        let log = world.log(&id).await.join("\n");
        assert!(log.contains("COPY . /app"), "{log}");
    }));
}

#[test]
fn a_broken_app_never_goes_live() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let good = app.deploy().await;
        app.set("health_timeout_seconds", json!(4)).await;

        let command = |command: &str| format!("FROM busybox:1.37\nCMD {command}\n");
        let answers_500 = "while :; do printf 'HTTP/1.1 500 No\\r\\n\\r\\n' | nc -l -p $PORT; done";
        let cases = [
            (
                command("echo no database; exit 3"),
                DeployState::Checking,
                vec!["stopped", "3", "no database"],
            ),
            (command("sleep 300"), DeployState::Checking, vec!["did not open", "8080"]),
            (command(answers_500), DeployState::Checking, vec!["500"]),
            ("FROM busybox:1.37\nRUN exit 7\n".into(), DeployState::Building, vec!["7"]),
        ];
        for (dockerfile, step, words) in cases {
            app.push(&[("Dockerfile", &dockerfile)]);
            let deploy = app.deploy().await;
            let reason = deploy.reason.unwrap_or_default();
            assert_eq!(deploy.state, DeployState::Failed, "{dockerfile}: {reason}");
            assert_eq!(deploy.failed_step, Some(step), "{dockerfile}");
            for word in words {
                assert!(reason.contains(word), "{dockerfile}: {reason}");
            }
            assert_eq!(runs(&deploy.id), None, "it was left behind");
            assert_eq!(app.live().await, Some(good.id.clone()));
            assert_eq!(app.visit("/").await, (200, "version one".into()));
        }
    });
}

#[test]
fn an_app_on_the_wrong_port_is_explained() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.set("health_timeout_seconds", json!(3)).await;
        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD httpd -f -p 9999\n")]);
        let reason = app.deploy().await.reason.unwrap();
        assert!(reason.contains("9999") && reason.contains("PORT") && reason.contains("8080"));

        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD httpd -f -p 127.0.0.1:$PORT\n")]);
        let reason = app.deploy().await.reason.unwrap();
        assert!(reason.contains("0.0.0.0") && reason.contains("127.0.0.1"), "{reason}");

        // What the person says counts more than what the image says.
        app.push(&[("Dockerfile", "FROM busybox:1.37\nEXPOSE 9999\nCMD httpd -f -p 9999\n")]);
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        app.set("port", json!(8081)).await;
        assert!(app.deploy().await.reason.unwrap().contains("8081"));
    });
}

#[test]
fn app_values_arrive_unchanged() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let values = [("A", "a\nb"), ("B", "it's \"$HOME\""), ("C", "🎉"), ("D", "")];
        for (name, value) in values {
            app.env(name, value).await;
        }
        let script = "#!/bin/sh\necho; for v in A B C D; do printenv $v | base64 -w0; echo; done\n";
        let dockerfile = format!("{SITE}RUN chmod +x /app/www/cgi-bin/values\n");
        app.push(&[("Dockerfile", &dockerfile), ("www/cgi-bin/values", script)]);
        // The settings can replace the command, and it runs in a shell.
        app.set("start_command", json!("cd /app && exec httpd -f -p \"$PORT\" -h www")).await;
        app.set("health_path", json!("/cgi-bin/values?from=podnest&x=$(id)")).await;
        assert_eq!(app.deploy().await.reason, None);
        let (_, body) = app.visit("/cgi-bin/values").await;
        let encode = |text: &str| {
            use base64::{Engine, prelude::BASE64_STANDARD};
            BASE64_STANDARD.encode(format!("{text}\n"))
        };
        assert_eq!(body.lines().collect::<Vec<_>>(), values.map(|(_, value)| encode(value)));
    });
}

#[test]
fn the_newest_push_wins() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push(&[
            ("Dockerfile", &SITE.replace("COPY", "RUN sleep 5\nCOPY")),
            ("www/index.html", "first"),
        ]);
        let first = app.queue().await;
        world.work.look().await.unwrap();
        sleep(Duration::from_secs(1)).await;
        assert_eq!(world.deploy(&first).await.state, DeployState::Building);

        // The second is skipped, because the third comes before it starts.
        app.push_text("second");
        let second = app.queue().await;
        app.push_text("third");
        let third = app.queue().await;
        let watch = async {
            loop {
                let live = app.live().await;
                if live.as_ref() == Some(&third) {
                    sleep(Duration::from_secs(1)).await;
                    return;
                }
                assert!(live.is_none() || live.as_ref() == Some(&first), "{live:?}");
                sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::join!(watch, world.finish());
        assert_eq!(app.live().await, Some(third));
        assert_eq!(world.deploy(&second).await.state, DeployState::Canceled);
        assert_eq!(app.visit("/").await.1, "third");
    });
}

#[test]
fn a_stopped_deploy_leaves_nothing_behind() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD sleep 300\n")]);
        let id = app.queue().await;
        world.work.look().await.unwrap();
        while world.deploy(&id).await.state != DeployState::Checking {
            sleep(Duration::from_millis(50)).await;
        }
        world.act(CancelDeploy { id: id.clone() }).await;
        // The worker hears of it with its next heartbeat.
        let start = Instant::now();
        while runs(&id).is_some() {
            assert!(start.elapsed() < Duration::from_secs(20));
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(world.deploy(&id).await.state, DeployState::Canceled);
        assert_eq!(app.live().await, None);
    });
}

#[test]
fn a_person_stops_starts_and_restarts_an_app() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        let started = |id: &str| docker(&["inspect", "-f", "{{.State.StartedAt}}", id]);
        let first = started(&one);
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_ne!(started(&one), first);
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        // Nothing starts it by itself.
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(runs(&one), Some(false));
        let (status, page) = app.visit("/").await;
        assert_eq!(status, 503);
        assert!(page.contains("This site is stopped"), "{page}");

        // Also not if someone started its container by hand.
        docker(&["start", &one]);
        repair(&world.engine).await.unwrap();
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!(runs(&one), Some(false));

        world.act(StartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        // A new version does not start it, also not one that was on its way when a person stopped it.
        // A push or an AI made it, and nobody who may start the app was asked.
        app.push_text("version two");
        world.act(StopApp { id: app.id.clone() }).await;
        let two = app.deploy().await.id;
        assert_eq!(app.live().await, Some(two.clone()));
        assert_eq!(runs(&two), Some(false));
        assert_eq!(app.visit("/").await.0, 503);
        let log = world.log(&two).await;
        assert!(log.last().unwrap().contains("the app is stopped"), "{log:?}");
        world.act(StartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "version two".into()));

        // Going back does: a person chose that version.
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        world.act(Rollback { deploy_id: one }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "version one".into()));
    }));
}

#[test]
fn an_old_version_wakes_for_a_while_and_only_a_few_at_once() {
    run(async {
        let world = World::new().await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:latest", "hello")).await;
        let mut old = vec![];
        for _ in 0..7 {
            old.push(app.deploy().await.id);
        }
        let live = old.pop().unwrap();
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        let awake = || old.iter().map(|id| runs(id) == Some(true)).collect::<Vec<_>>();
        assert_eq!(awake(), [false; 6]);

        let service = world.service(&app.id).await;
        let visit = async |id: &str| {
            assert_eq!(wake(&world.cx, &service, id).await.unwrap(), Waking::Soon);
            world.finish().await;
            world.team.clock.advance(Duration::from_secs(1));
        };
        for id in &old {
            visit(id).await;
        }
        // The first one made room for the last one.
        assert_eq!(awake(), [false, true, true, true, true, true]);
        repair(&world.engine).await.unwrap();
        world.team.clock.advance(Duration::from_secs(29 * 60));
        world.finish().await;
        assert_eq!(awake(), [false, true, true, true, true, true]);
        world.team.clock.advance(Duration::from_secs(61));
        world.finish().await;
        assert_eq!(awake(), [false; 6]);

        // Whoever is live stays, even if someone just opened its own address.
        visit(&live).await;
        world.team.clock.advance(Duration::from_secs(31 * 60));
        world.finish().await;
        assert_eq!(runs(&live), Some(true));
        assert_eq!(app.live().await, Some(live));
    });
}

#[test]
fn an_old_version_that_hangs_does_not_hold_up_a_person() {
    run(async {
        let world = World::new().await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:latest", "hello")).await;
        let one = app.deploy().await.id;
        let two = app.deploy().await.id;
        app.deploy().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        // It starts, but does not answer any more.
        let mut broken = world.deploy(&one).await.into_active_model();
        broken.settings = Set(Json(json!({ "port": 81 })));
        let tx = world.cx.db.begin_write().await.unwrap();
        broken.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let service = world.service(&app.id).await;
        wake(&world.cx, &service, &one).await.unwrap();
        world.work.look().await.unwrap();
        sleep(Duration::from_secs(2)).await;
        let start = Instant::now();
        world.act(Rollback { deploy_id: two.clone() }).await;
        world.finish().await;
        assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
        assert_eq!(app.live().await, Some(two));

        // Without a person who waits, it says why.
        wake(&world.cx, &service, &one).await.unwrap();
        world.finish().await;
        assert_eq!(wake(&world.cx, &service, &one).await.unwrap(), Waking::Failed);
        let log = world.log(&one).await;
        assert!(log.last().unwrap().contains("could not wake up"), "{log:?}");
    });
}

/// The other tests of the way back are in `rollback_with_database.rs`.
#[test]
fn an_old_version_does_not_wake_while_its_database_is_restored() {
    run(async {
        let world = World::new().await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:latest", "hello")).await;
        let old = app.deploy().await.id;
        app.deploy().await;
        world.team.clock.advance(Duration::from_secs(31));
        world.finish().await;
        assert_eq!(runs(&old), Some(false));
        // It starts, but does not answer, so it is still busy when the way back begins.
        let mut broken = world.deploy(&old).await.into_active_model();
        broken.settings = Set(Json(json!({ "port": 81 })));
        let tx = world.cx.db.begin_write().await.unwrap();
        broken.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let service = world.service(&app.id).await;
        let go_back = async || {
            let tx = world.cx.db.begin_write().await.unwrap();
            let job = NewJob {
                kind: JobKind::Restore,
                payload: json!({ "handler": GO_BACK, "service_id": app.id }),
                server_id: service.server_id.clone(),
                group_key: None,
                // Only waiting counts here. Nothing does this job.
                run_at_ms: world.cx.clock.now_ms() + 3_600_000,
            };
            enqueue(&tx, job).await.unwrap();
            tx.commit().await.unwrap();
        };
        wake(&world.cx, &service, &old).await.unwrap();
        world.work.look().await.unwrap();
        while runs(&old) != Some(true) {
            sleep(Duration::from_millis(100)).await;
        }
        go_back().await;
        let start = Instant::now();
        world.finish().await;
        assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
        assert_eq!(runs(&old), Some(false));

        // Somebody asked right before.
        world.team.clock.advance(Duration::from_secs(61));
        wake(&world.cx, &service, &old).await.unwrap();
        world.finish().await;
        assert_eq!(runs(&old), Some(false));
        assert!(!world.log(&old).await.iter().any(|line| line.contains("could not wake up")));
    });
}

#[test]
fn the_files_in_a_volume_stay() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        let inside = |id: &str, script: &str| docker(&["exec", id, "sh", "-c", script]);
        let new = CreateVolume::new(&app.id, "Uploads", "/srv/uploads");
        let volume = world.act(new).await.id;
        // The running app gets it with a restart.
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        inside(&one, "echo cat > /srv/uploads/picture");
        let picture = |id: &str| inside(id, "cat /srv/uploads/picture");
        assert_eq!(picture(&one).trim(), "cat");

        app.push_text("version two");
        let two = app.deploy().await.id;
        assert_eq!(picture(&two).trim(), "cat");
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        world.act(StartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(picture(&two).trim(), "cat");
        world.act(Rollback { deploy_id: one.clone() }).await;
        world.finish().await;
        assert_eq!(picture(&one).trim(), "cat");
        // Also when a person removed the container.
        docker(&["rm", "-f", &one]);
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(picture(&one).trim(), "cat");

        // A deploy that fails takes nothing with it.
        app.push(&[("Dockerfile", "FROM scratch\nCOPY missing /\n")]);
        app.deploy().await;
        assert_eq!(picture(&one).trim(), "cat");

        // In the bin, the app does not see it, and its files wait.
        let gone = DeleteVolume { service_id: app.id.clone(), id: volume.clone() };
        world.act(gone).await;
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(inside(&one, "ls /srv/uploads 2>/dev/null || true").trim(), "");
        world.act(RestoreVolume { id: volume.clone() }).await;
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(picture(&one).trim(), "cat");
        let row = services::Entity::find_by_id(&app.id).one(world.cx.db.read()).await;
        let environment = row.unwrap().unwrap().environment_id;
        let label = r#"{{index .Labels "dev.podnest.environment"}}"#;
        let label = docker(&["volume", "inspect", "-f", label, &volume]);
        assert_eq!(label.trim(), environment);
    }));
}

#[test]
fn going_back_does_not_build_and_new_pushes_wait() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.env("COLOR", "red").await;
        let page = "FROM busybox:1.37\nENV NAME=one\n\
                    CMD mkdir /www; echo $NAME $COLOR > /www/index.html; exec httpd -f -p $PORT -h /www\n";
        app.push(&[("Dockerfile", page)]);
        let one = app.deploy().await;
        assert_eq!(app.visit("/").await.1, "one red\n");
        let lines = world.log(&one.id).await.len();

        app.change_env("COLOR", "blue").await;
        app.set("port", json!(8099)).await;
        app.push(&[("Dockerfile", &page.replace("one", "two"))]);
        let two = app.deploy().await;
        assert_eq!(app.visit("/").await.1, "two blue\n");
        // The old version finishes its requests for 30 seconds, then it sleeps.
        assert_eq!(runs(&one.id), Some(true));
        world.team.clock.advance(Duration::from_secs(29));
        world.finish().await;
        assert_eq!(runs(&one.id), Some(true));
        world.team.clock.advance(Duration::from_secs(2));
        world.finish().await;
        assert_eq!(runs(&one.id), Some(false));
        docker(&["image", "inspect", one.image.as_ref().unwrap()]);

        let start = Instant::now();
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
        assert_eq!(app.live().await.as_ref(), Some(&one.id));
        assert_eq!(app.visit("/").await.1, "one red\n");
        assert_eq!(world.log(&one.id).await.len(), lines, "it was built again");

        app.push(&[("Dockerfile", &page.replace("one", "three"))]);
        let three = app.deploy().await;
        assert_eq!(three.state, DeployState::Ready);
        assert_eq!(app.live().await.as_ref(), Some(&one.id));
        assert_eq!(runs(&three.id), Some(false), "it waits asleep");

        world.act(ResumeDeploys { service_id: app.id.clone(), publish_newest: true }).await;
        world.finish().await;
        assert_eq!(app.live().await.as_ref(), Some(&three.id));
        assert_eq!(app.visit("/").await.1, "three blue\n");

        // A version whose image is gone cannot come back, and the live one stays.
        docker(&["rm", "-f", &two.id]);
        docker(&["rmi", "-f", two.image.as_ref().unwrap()]);
        world.act(Rollback { deploy_id: two.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.live().await.as_ref(), Some(&three.id));
        let log = world.log(&two.id).await.join("\n");
        assert!(log.contains("deploy it again"), "{log}");
    });
}

#[test]
fn an_interrupted_build_runs_again() {
    run(async {
        let mut world = World::new().await;
        let (id, app_id);
        {
            let app = world.app("shop").await;
            app.push(&[
                ("Dockerfile", &SITE.replace("COPY", "RUN sleep 4\nCOPY")),
                ("www/index.html", "one"),
            ]);
            id = app.queue().await;
            app_id = app.id.clone();
            world.work.look().await.unwrap();
            while world.deploy(&id).await.state != DeployState::Building {
                sleep(Duration::from_millis(20)).await;
            }
            sleep(Duration::from_secs(1)).await;
            world.work.kill();
        }
        world.restart_engine();
        world.team.clock.advance(Duration::from_secs(31));
        let server = podnest_actions::LOCAL_SERVER;
        let again = podnest_db::queue::recover(&world.cx.db, &*world.cx.clock, server).await;
        assert_eq!(again.unwrap().again.len(), 1);
        world.finish().await;
        let deploy = world.deploy(&id).await;
        assert_eq!((deploy.state, deploy.tries), (DeployState::Ready, 2), "{:?}", deploy.reason);
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap().1, "one");
        assert!(!app_id.is_empty());
        assert_eq!(deploys::Entity::find().count(world.cx.db.read()).await.unwrap(), 1);
    });
}

#[test]
fn only_the_first_team_deploys_from_a_private_network() {
    run(async {
        let world = World::new().await;
        // This machine, as its containers see it. Nobody listens there.
        let gateway = "{{(index .IPAM.Config 0).Gateway}}";
        let gateway = docker(&["network", "inspect", "bridge", "-f", gateway]);
        let mut new = CreateService::new(&world.environment, ServiceKind::App, "shop");
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(format!("http://{gateway}:1/a.git"));
        new.source = Some(source);
        let id = world.act(new).await.id;
        let reason = async || {
            let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
            world.finish().await;
            world.deploy(&deploy).await.reason.unwrap()
        };
        assert!(reason().await.contains("could not be reached"), "{}", reason().await);

        let tx = world.cx.db.begin_write().await.unwrap();
        settings::Entity::delete_many()
            .filter(settings::Column::Key.eq("install.team_id"))
            .exec(&*tx)
            .await
            .unwrap();
        set_instance_team(&tx, "team_other").await.unwrap();
        tx.commit().await.unwrap();
        assert!(reason().await.contains("private network"), "{}", reason().await);
    });
}

/// GitHub gives out the commits of forks under the address of the original repository.
#[test]
fn a_commit_from_elsewhere_is_refused() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let old = app.push_text("one");
        app.push_text("two");
        git(&app.folder, &["checkout", "-q", "-b", "stranger"]);
        let strange = app.push_text("bad");
        git(&app.folder, &["checkout", "-q", "main"]);

        let deploy = app.deploy_commit(&strange).await;
        assert_eq!(deploy.state, DeployState::Failed);
        let reason = deploy.reason.unwrap();
        assert!(reason.contains("main"), "{reason}");
        assert_eq!(app.live().await, None);

        // An older one is fine, and stays so when the branch no longer has it.
        assert_eq!(app.deploy_commit(&old).await.state, DeployState::Ready);
        git(&app.folder, &["checkout", "-q", "--orphan", "new"]);
        app.push_text("three");
        git(&app.folder, &["branch", "-q", "-M", "main"]);
        git(&app.folder, &["tag", "kept", &old]);
        assert_eq!(app.deploy_commit(&old).await.state, DeployState::Ready);
        assert_eq!(app.visit("/").await.1, "one");
    });
}

#[test]
fn a_failed_return_does_not_show_secrets() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.env("API_KEY", "a-very-secret-key").await;
        let start = "echo key=$API_KEY; cd /app/www && exec httpd -f -p $PORT";
        app.set("start_command", json!(start)).await;
        app.push_text("one");
        let one = app.deploy().await;
        app.push_text("two");
        let two = app.deploy().await;

        // The first version cannot start any more, and prints its key.
        docker(&["rm", "-f", &one.id]);
        docker(&["tag", "busybox:1.37", one.image.as_ref().unwrap()]);
        let job = world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.live().await, Some(two.id), "{job:?}");
        let log = world.log(&one.id).await.join("\n");
        assert!(log.contains("could not go live") && log.contains("key=***"), "{log}");
        let jobs = jobs::Entity::find().all(world.cx.db.read()).await.unwrap();
        let errors: Vec<_> = jobs.into_iter().filter_map(|job| job.error).collect();
        assert_eq!(errors.len(), 1);
        assert!(!errors[0].contains("a-very-secret-key"), "{errors:?}");
    });
}

/// With a wildcard for all apps, everybody's app address leads to this server, so it passes as an
/// own domain of any app.
#[test]
fn a_domain_cannot_take_the_address_of_another_app() {
    run(async {
        let world = World::new().await;
        let shop = world.app("shop").await;
        let thief = world.app("thief").await;
        shop.push_text("shop");
        shop.deploy().await;
        thief.push_text("thief");
        thief.domain("shop.apps.test").await;
        thief.domain("own.test").await;
        thief.deploy().await;
        assert_eq!(shop.visit("/").await.1, "shop");
        assert_eq!(world.visit("own.test", "/").await.unwrap().1, "thief");
    });
}

#[test]
fn a_ready_made_image_goes_live_and_back() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:latest", "version one")).await;
        let first = app.deploy().await;
        assert_eq!(first.state, DeployState::Ready, "{:?}", first.reason);
        assert_eq!(app.visit("/").await, (200, "version one".into()));
        assert_eq!(first.commit_sha, None);

        // The same name now means something else, as with every "latest".
        registry.publish("shop:latest", "version two");
        let second = app.deploy().await;
        assert_eq!(second.state, DeployState::Ready, "{:?}", second.reason);
        assert_eq!(app.visit("/").await, (200, "version two".into()));

        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "version one".into()));
    }));
}

#[test]
fn only_images_of_a_registry_can_be_used() {
    run(async {
        let world = World::new().await;
        let other = world.app("other").await;
        other.push_text("a secret of another team");
        let image = other.deploy().await.image.unwrap();
        let id = docker(&["image", "inspect", "-f", "{{.Id}}", &image]);
        let short = id.trim_start_matches("sha256:")[..12].to_owned();
        for (name, image) in [("name", &image), ("id", &id), ("short", &short)] {
            let app = world.image_app(name, image).await;
            let deploy = app.deploy().await;
            assert_eq!(deploy.state, DeployState::Failed, "{image}");
            assert!(deploy.reason.unwrap().contains(image.as_str()));
            assert_eq!(runs(&deploy.id), None);
        }
        assert_eq!(other.visit("/").await, (200, "a secret of another team".into()));
    });
}

#[test]
fn a_patch_changes_the_code_before_the_build() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", SITE), ("www/index.html", "one\n")]);
        let patch = "--- a/www/index.html\n+++ b/www/index.html\n@@ -1 +1 @@\n-one\n+patched\n";
        app.set("patch", json!(patch)).await;
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(app.visit("/").await.1, "patched\n");

        app.push(&[("www/index.html", "two\n")]);
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Failed);
        assert!(two.reason.unwrap().contains("www/index.html: patch does not apply"));
        assert_eq!(app.live().await, Some(one.id));
    });
}

#[test]
fn settings_come_from_a_file_in_the_repository() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.set("health_path", json!("/not-there")).await;
        let push = |file: &str| {
            let page = SITE.replace("$PORT", "4000");
            app.push(&[
                ("web.Dockerfile", &page),
                ("www/index.html", "one"),
                ("podnest.toml", file),
            ])
        };
        let good = "port = 4000\nhealth_path = \"/\"\nbefore_live_command = \"echo moved\"\n\
                    build = { method = \"dockerfile\", path = \"web.Dockerfile\" }\n";
        push(good);
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(app.visit("/").await.1, "one");
        assert_eq!(one.settings.0["port"], 4000);
        let log = world.log(&one.id).await.join("\n");
        assert!(log.contains("From podnest.toml: ") && log.contains("moved"), "{log}");

        push("memory_mb = 100000");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Failed);
        assert!(two.reason.unwrap().contains("may use 512 MB"));
        assert_eq!(app.live().await, Some(one.id));
    });
}

#[test]
fn an_image_cannot_name_an_address_that_only_this_server_reaches() {
    run(async {
        let world = World::new().await;
        // A cloud hands out the server's own keys here.
        let app = world.image_app("shop", "169.254.169.254/latest/meta-data:1").await;
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Failed);
        assert!(deploy.reason.unwrap().contains("on this server itself"));
    });
}

/// A registry that anybody can set up. It asks for a sign-in at an address inside the server.
const HOSTILE: &str = r#"
cat >/answer <<'END'
while read -r line && [ "$line" != "$(printf '\r')" ]; do case "$line" in
    [Aa]uthorization:*) printf 'HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n'; exit;;
esac; done
echo asked >>/asked
printf 'HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n'
printf 'WWW-Authenticate: Bearer realm="%s",service="x",scope="repository:a:pull"\r\n\r\n' "$INSIDE"
END
exec nc -lk -p "$PORT" -e sh /answer
"#;

/// Starts it in the network of a container, or of this machine.
fn hostile_registry(network: &str, port: u16, inside: &str) -> Hostile {
    let hostile = Hostile(new_id("podnest-test-hostile"));
    let (port, inside) = (format!("PORT={port}"), format!("INSIDE={inside}"));
    let place = ["run", "-d", "--init", "--name", &hostile.0, "--network", network];
    docker(
        &[&place[..], &["-e", &port, "-e", &inside, "busybox:1.37", "sh", "-c", HOSTILE]].concat(),
    );
    hostile
}

struct Hostile(String);

impl Hostile {
    fn was_asked(&self) -> bool {
        let args = ["exec", &self.0, "test", "-e", "/asked"];
        std::process::Command::new("docker").args(args).status().unwrap().success()
    }
}

impl Drop for Hostile {
    fn drop(&mut self) {
        let args = ["rm", "-f", &self.0];
        std::process::Command::new("docker").args(args).output().ok();
    }
}

#[test]
fn a_registry_cannot_send_a_download_to_something_inside_the_server() {
    run(async {
        let world = World::new().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        let builder = &world.engine.builder;
        let name = format!("podnest-app/{}:one", world.environment);
        // A normal image arrives whole. This also wakes the builder.
        let hub = "docker.io/library/caddy:2.11.9-alpine";
        let port = take_with_builder(builder, &*host, hub, &name).await.unwrap();
        assert_eq!(port, None, "Caddy names more than one");
        let of = |what: &str| docker(&["image", "inspect", "-f", what, &name]);
        assert!(of("{{json .Config.Cmd}}").contains("Caddyfile"));
        assert!(of("{{json .Config.ExposedPorts}}").contains("443/tcp"));
        let server = docker(&["version", "-f", "{{.Server.Os}}/{{.Server.Arch}}"]);
        assert_eq!(of("{{.Os}}/{{.Architecture}}"), server);
        assert_eq!(host.platform().await.unwrap(), Some(server));
        docker(&["rmi", &name]);
        let odd = take_with_builder(builder, &*host, "a.example/b\nRUN true", &name).await;
        assert!(odd.unwrap_err().public_message().contains("not a valid name"));

        // Something that only this server can reach.
        let inside = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = inside.local_addr().unwrap();
        let asked = Arc::new(AtomicBool::new(false));
        let seen = asked.clone();
        tokio::spawn(async move {
            while inside.accept().await.is_ok() {
                seen.store(true, Ordering::SeqCst);
            }
        });
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let image = format!("127.0.0.1:{free}/a:1");
        let realm = format!("http://{address}/token");
        let registry = hostile_registry(&format!("container:{}", world.buildkit()), free, &realm);
        let failed = take_with_builder(builder, &*host, &image, &name).await.unwrap_err();
        assert!(registry.was_asked(), "{failed}");
        assert!(!asked.load(Ordering::SeqCst));

        // Docker itself does follow it. If this ever changes, it can download all images again.
        let registry = hostile_registry("host", free, &realm);
        assert!(host.take_image(&image, &name).await.is_err());
        assert!(registry.was_asked() && asked.load(Ordering::SeqCst));
    });
}

#[test]
fn an_image_has_no_commits() {
    run(async {
        let world = World::new().await;
        let app = world.image_app("shop", "busybox:1.37").await;
        let deploy = app.deploy_commit(&"a".repeat(40)).await;
        assert_eq!(deploy.state, DeployState::Failed);
        assert!(deploy.reason.unwrap().contains("commit"));
    });
}

/// `web` does not run here, and nobody gets in without its yes. `gate.rs` tests the way in.
#[test]
fn the_login_gate_covers_every_address_of_an_app() {
    run(async {
        let world = World::new().await;
        let shop = world.app("shop").await;
        let open = world.app("open").await;
        shop.push_text("for members");
        open.push_text("for everyone");
        shop.domain("own.test").await;
        shop.domain("old.test").await;
        let tx = world.cx.db.begin_write().await.unwrap();
        domains::Entity::update_many()
            .col_expr(domains::Column::RedirectTo, Expr::value("own.test"))
            .filter(domains::Column::Host.eq("old.test"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        shop.deploy().await;
        open.deploy().await;
        assert_eq!(world.visit("own.test", "/").await.unwrap().1, "for members");

        let gate = |on| SetLoginGate { service_id: shop.id.clone(), on };
        world.act(gate(true)).await;
        world.finish().await;
        let closed = async || {
            for host in ["shop.apps.test", "own.test", "old.test"] {
                let (status, text) = world.visit(host, "/").await.unwrap();
                assert_eq!((status, &*text), (502, ""), "{host}");
            }
        };
        closed().await;
        assert_eq!(open.visit("/").await.1, "for everyone");

        // A new version does not open it.
        shop.push_text("still for members");
        shop.deploy().await;
        closed().await;

        world.act(gate(false)).await;
        world.finish().await;
        assert_eq!(shop.visit("/").await.1, "still for members");
    });
}

/// A site that shows this text, as `podnest up` sends it.
fn packed(text: &str) -> Vec<u8> {
    let zipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut archive = tar::Builder::new(zipped);
    for (path, content) in [("Dockerfile", world::SITE), ("www/index.html", text)] {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        archive.append_data(&mut header, path, content.as_bytes()).unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap()
}

#[test]
fn files_from_a_computer_go_live_and_can_be_deployed_again() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.upload_app("shop").await;
        let none = app.deploy().await;
        assert_eq!(none.state, DeployState::Failed);
        assert!(none.reason.unwrap().contains("podnest up"));

        let first = app.upload(&packed("version one")).await;
        assert_eq!(first.state, DeployState::Ready, "{:?}", first.reason);
        assert_eq!(app.visit("/").await, (200, "version one".into()));
        assert_eq!((&first.commit_sha, &first.branch), (&None, &None));

        let broken = app.upload(b"\x1f\x8b no archive").await;
        assert_eq!(broken.state, DeployState::Failed);
        assert!(broken.reason.is_some());
        assert_eq!(app.visit("/").await, (200, "version one".into()));

        let third = app.upload(&packed("version two")).await;
        assert_eq!(third.state, DeployState::Ready, "{:?}", third.reason);
        // For example with a new env var: the same files again.
        let again = app.deploy().await;
        assert_eq!(again.state, DeployState::Ready, "{:?}", again.reason);
        assert_eq!(app.visit("/").await, (200, "version two".into()));
        // Only the newest files are kept.
        let kept = std::fs::read_dir(uploads(&world.config.data_dir).join(&app.id)).unwrap();
        let kept: Vec<_> = kept.map(|file| file.unwrap().file_name()).collect();
        assert_eq!(kept, [format!("{}.tgz", third.id).as_str()]);

        world.act(Rollback { deploy_id: first.id }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "version one".into()));
    }));
}

/// `web` writes the folder. It must not make `engine` open something else.
#[test]
fn an_upload_that_leads_elsewhere_is_not_opened() {
    run(async {
        let world = World::new().await;
        let app = world.upload_app("shop").await;
        let secret = world.config.data_dir.join("backup.tgz");
        std::fs::write(&secret, packed("a secret")).unwrap();
        let action = UploadDeploy::new(&app.id);
        let file = upload_file(&world.config.data_dir, &app.id, action.id());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&secret, &file).unwrap();
        let id = world.act(action).await.id;
        world.finish().await;
        assert_eq!(world.deploy(&id).await.state, DeployState::Failed);
        assert_eq!(runs(&id), None);
    });
}

#[test]
fn old_uploads_are_removed() {
    run(async {
        let world = World::new().await;
        let app = world.upload_app("shop").await;
        let live = app.upload(&packed("version one")).await;
        let folder = uploads(&world.config.data_dir);
        let write = |path: String, hours: u64| {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let file = std::fs::File::create(path).unwrap();
            let age = std::time::Duration::from_secs(hours * 60 * 60);
            file.set_modified(std::time::SystemTime::now() - age).unwrap();
        };
        write(format!("{}/{}.tgz", app.id, live.id), 100);
        write(format!("{}/dep_waits.tgz", app.id), 23);
        write(format!("{}/dep_forgotten.tgz", app.id), 26);
        write(format!("{}/dep_now.part", app.id), 0);
        write(format!("{}/dep_broke_off.part", app.id), 26);
        write("svc_gone/dep_1.tgz".into(), 0);
        // One that cannot be removed like a file does not keep the others.
        let odd = folder.join(&app.id).join("odd");
        std::fs::create_dir(&odd).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(100 * 60 * 60);
        std::fs::File::open(&odd).unwrap().set_modified(old).unwrap();
        podnest_engine::deploy::remove_old_uploads(&world.engine).await.unwrap();
        let mut left: Vec<_> = std::fs::read_dir(folder.join(&app.id))
            .unwrap()
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let mut wanted = [
            format!("{}.tgz", live.id),
            "dep_now.part".into(),
            "dep_waits.tgz".into(),
            "odd".into(),
        ];
        wanted.sort();
        assert_eq!(left, wanted);
        assert!(!folder.join("svc_gone").exists());
    });
}

#[test]
fn a_clean_up_does_not_follow_a_link() {
    run(async {
        let world = World::new().await;
        let other = world.config.data_dir.join("elsewhere");
        std::fs::create_dir_all(other.join("caddy")).unwrap();
        std::fs::write(other.join("caddy/admin.sock"), "x").unwrap();
        std::os::unix::fs::symlink(&other, uploads(&world.config.data_dir)).unwrap();
        podnest_engine::deploy::remove_old_uploads(&world.engine).await.ok();
        assert!(other.join("caddy/admin.sock").exists(), "deleted through the link");
    });
}

#[test]
fn files_of_a_canceled_upload_do_not_come_back() {
    run(async {
        let world = World::new().await;
        let app = world.upload_app("shop").await;
        app.upload(&packed("version one")).await;
        let action = UploadDeploy::new(&app.id);
        let file = upload_file(&world.config.data_dir, &app.id, action.id());
        std::fs::write(file, packed("canceled")).unwrap();
        let id = world.act(action).await.id;
        world.act(CancelDeploy { id: id.clone() }).await;
        assert_eq!(world.deploy(&id).await.state, DeployState::Canceled);
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(app.visit("/").await.1, "version one");
    });
}

#[test]
fn a_pipe_in_place_of_an_upload_does_not_hang_engine() {
    run(async {
        let world = World::new().await;
        let app = world.upload_app("shop").await;
        let action = UploadDeploy::new(&app.id);
        let file = upload_file(&world.config.data_dir, &app.id, action.id());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&file).status().unwrap().success());
        let id = world.act(action).await.id;
        world.work.look().await.unwrap();
        tokio::time::sleep(Duration::from_secs(10)).await;
        let state = world.deploy(&id).await.state;
        // Lets the blocked thread go.
        let _ = std::fs::OpenOptions::new().write(true).read(true).open(&file);
        assert_eq!(state, DeployState::Failed);
    });
}
#[test]
fn an_upload_without_its_files_does_not_take_older_ones() {
    run(async {
        let world = World::new().await;
        let app = world.upload_app("shop").await;
        app.upload(&packed("version one")).await;
        let id = world.act(UploadDeploy::new(&app.id)).await.id;
        world.finish().await;
        let lost = world.deploy(&id).await;
        assert_eq!(lost.state, DeployState::Failed);
        assert!(lost.reason.unwrap().contains("gone"));
    });
}
