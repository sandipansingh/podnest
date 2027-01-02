//! Whole deploys: from a commit in Git to a visitor's answer. They need Docker.

mod world;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        backups::GO_BACK,
        databases::{ConnectApp, CreateDatabase, NewDatabase},
        deploys::{
            CancelDeploy, CreateDeploy, RestartApp, ResumeDeploys, Rollback, StartApp, StopApp,
            UploadDeploy, Waking, upload_file, uploads, wake,
        },
        gate::SetLoginGate,
        services::{ChangeService, CreateService, SourceSpec},
        volumes::{ChangeVolume, CreateVolume, DeleteVolume, RestoreVolume},
    },
    set_instance_team,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{deploys, domains, jobs, servers, services, settings},
    kinds::{DeployState, DeployTrigger, ServiceKind, SourceKind},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    build::{Access, BuildRequest, Method},
    deploy::{switch_to, take_with_builder},
    repair::repair,
};
use podnest_integrations::registries::Login;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::{sleep, timeout},
};
use world::{
    Bench, SITE, World, docker, git,
    registry::{PASSWORD, Registry, USERNAME},
    run, runs,
};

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
fn an_older_commit_that_was_never_deployed_goes_live() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let older = app.push_text("version one");
        app.push_text("version two");
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(app.visit("/").await.1, "version two");

        let chosen = app.deploy_commit(&older).await;
        assert_eq!(chosen.state, DeployState::Ready, "{:?}", chosen.reason);
        assert_eq!(chosen.commit_sha, Some(older));
        assert_eq!(app.live().await, Some(chosen.id));
        assert_eq!(app.visit("/").await.1, "version one");
    });
}

#[test]
fn an_app_and_its_build_know_their_address_commit_and_branch() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let facts = "$PODNEST_URL $PODNEST_COMMIT $PODNEST_BRANCH $PODNEST_SERVER";
        let dockerfile = SITE.replace(
            "CMD",
            &format!(
                "ARG PODNEST_COMMIT\n\
                 RUN --mount=type=secret,id=PODNEST_URL,env=PODNEST_URL \\\n\
                 echo \"$PODNEST_URL $PODNEST_COMMIT\" | tee /app/www/build\n\
                 CMD echo \"{facts}\" >/app/www/run; "
            ),
        );
        let commit = app.push(&[("Dockerfile", &dockerfile), ("www/index.html", "one")]);
        let deploy = app.deploy().await;
        let log = world.log(&deploy.id).await.join("\n");
        assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{log}", deploy.reason);
        let url = "https://shop.apps.test";
        let server = servers::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap().name;
        assert_eq!(app.visit("/run").await.1, format!("{url} {commit} main {server}\n"));
        assert_eq!(app.visit("/build").await.1, format!("{url} {commit}\n"));
        // They are no secrets, so the log shows them.
        assert!(log.contains(&format!("{url} {commit}")), "{log}");

        // An own domain is what visitors see, and what the person says goes before all.
        let tx = world.cx.db.begin_write().await.unwrap();
        // Nobody can open a star, so it is never the address.
        for host in ["*.shop.test", "shop.test"] {
            let domain = domains::ActiveModel {
                id: Set(new_id("dom")),
                service_id: Set(app.id.clone()),
                host: Set(host.into()),
                path: Set("/".into()),
                headers: Set(Json(json!({}))),
                access_rules: Set(Json(json!({}))),
                status: Set("active".into()),
                ..Default::default()
            };
            domains::Entity::insert(domain).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        app.env("PODNEST_BRANCH", "mine").await;
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(
            app.visit("/run").await.1,
            format!("https://shop.test {commit} mine {server}\n")
        );
        assert_eq!(app.visit("/build").await.1, format!("https://shop.test {commit}\n"));
        app.env("PODNEST_SERVER", "blue").await;
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(app.visit("/run").await.1, format!("https://shop.test {commit} mine blue\n"));
    });
}

#[test]
fn a_dockerfile_gets_its_arguments_from_env_vars_that_are_not_secret() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let open = "a=1, \"b\" $c\nand more";
        // The last one reaches every step of a Dockerfile, also without an `ARG`.
        for (name, value) in
            [("OPEN", open), ("BUILDKIT_SYNTAX", "x"), ("HTTP_PROXY", "http://proxy.test")]
        {
            app.open_env(name, value).await;
        }
        app.env("HIDDEN", "sesame").await;
        app.env("MOUNTED", "poppy").await;
        let dockerfile = SITE.replace(
            "CMD",
            "ARG OPEN HIDDEN\nARG MOUNTED BUILDKIT_SYNTAX\n\
             RUN printf '%s|' \"$OPEN\" \"$HIDDEN\" \"$HTTP_PROXY\" >/app/www/arguments\n\
             RUN --mount=type=secret,id=MOUNTED true\nCMD",
        );
        app.push(&[("Dockerfile", &dockerfile), ("www/index.html", "one")]);
        let deploy = app.deploy().await;
        let log = world.log(&deploy.id).await.join("\n");
        assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{log}", deploy.reason);
        assert_eq!(app.visit("/arguments").await.1, format!("{open}|||"));
        assert!(log.contains("\"ARG HIDDEN\", but HIDDEN is a secret"), "{log}");
        assert!(!log.contains("ARG MOUNTED\", but") && !log.contains("sesame"), "{log}");

        // A new value is not taken from the cache.
        app.change_env("OPEN", "two").await;
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(app.visit("/arguments").await.1, "two|||");
    });
}

#[test]
fn the_address_works_as_soon_as_the_first_version_is_ready() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let id = app.queue().await;
        let visit = async {
            while world.deploy(&id).await.state != DeployState::Ready {
                sleep(Duration::from_millis(2)).await;
            }
            app.visit("/").await
        };
        let (answer, ()) = tokio::join!(visit, world.finish());
        assert_eq!(answer, (200, "version one".into()));
    });
}

#[test]
fn a_first_version_is_ready_although_caddy_is_silent() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        docker(&["pause", &world.caddy()]);
        let id = app.queue().await;
        world.finish().await;
        docker(&["unpause", &world.caddy()]);
        assert_eq!(world.deploy(&id).await.state, DeployState::Ready);
        repair(&world.engine).await.unwrap();
        assert_eq!(app.visit("/").await, (200, "version one".into()));
    });
}

/// Two at once would write to the same file, and one app could get the visitors of another.
#[test]
fn a_deploy_that_stops_waiting_for_caddy_breaks_nothing_off() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        // The script in Caddy's container waits before it moves a file to its place.
        let slow = "rm /bin/mv && cat > /bin/mv <<'END' && chmod +x /bin/mv && touch /tmp/hold\n\
                    #!/bin/sh\n\
                    while [ -e /tmp/hold ]; do sleep 0.1; done\n\
                    exec /bin/busybox mv \"$@\"\n\
                    END\n";
        docker(&["exec", "-u", "0", &world.caddy(), "sh", "-c", slow]);
        let id = app.queue().await;
        let look = async {
            while world.deploy(&id).await.state != DeployState::Ready {
                sleep(Duration::from_millis(100)).await;
            }
            // Time for a second one to start.
            sleep(Duration::from_secs(3)).await;
            let all = docker(&["exec", &world.caddy(), "ps", "-o", "args"]);
            docker(&["exec", "-u", "0", &world.caddy(), "rm", "/tmp/hold"]);
            all.lines().filter(|line| line.contains("/bin/mv .new")).count()
        };
        let (writing, ()) = tokio::join!(look, world.finish());
        assert_eq!(writing, 1);
        assert_eq!(app.visit("/").await, (200, "version one".into()));
    });
}

#[test]
fn a_first_version_stopped_in_the_last_moment_has_no_address() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        docker(&["pause", &world.caddy()]);
        let id = app.queue().await;
        let stop = async {
            while world.deploy(&id).await.state != DeployState::Checking {
                sleep(Duration::from_millis(50)).await;
            }
            // Now the app is healthy, and the deploy waits for Caddy.
            sleep(Duration::from_secs(5)).await;
            world.act(CancelDeploy { id: id.clone() }).await;
            docker(&["unpause", &world.caddy()]);
        };
        tokio::join!(stop, world.finish());
        // The worker takes it away a moment after a person stopped it.
        let start = Instant::now();
        while runs(&id).is_some() {
            assert!(start.elapsed() < Duration::from_secs(20));
            sleep(Duration::from_millis(100)).await;
        }
        assert!(app.visit_error().await);
        assert_eq!(world.deploy(&id).await.state, DeployState::Canceled);
        assert_eq!(app.live().await, None);
    });
}

fn fact<'a>(told: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    let all = told["facts"].as_array().unwrap();
    all.iter().find(|fact| fact["name"] == name).and_then(|fact| fact["value"].as_str())
}

#[test]
fn a_message_about_a_private_app_has_no_address() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.set("reach", json!("private")).await;
        app.push_text("version one");
        world.wants(json!(["deploy.live"])).await;
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        let told = world.told_of("deploy.live").await;
        assert_eq!((told.len(), fact(&told[0], "Address")), (1, None));
        assert!(fact(&told[0], "Commit").is_some());
    });
}

#[test]
fn a_place_that_asks_for_it_hears_that_a_deploy_worked() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push_text("version one");
        // Whoever asked for everything means what goes wrong.
        world.wants(json!(["*", "deploy.*"])).await;
        let first = app.deploy().await;
        assert_eq!(world.told_of("deploy.live").await.len(), 0);

        world.wants(json!(["deploy.live"])).await;
        app.push_text("version two");
        let second = app.deploy().await;
        let told = world.told_of("deploy.live").await;
        assert_eq!(told.len(), 1);
        assert_eq!(
            (&told[0]["title"], &told[0]["level"]),
            (&json!("shop was deployed"), &json!("success"))
        );
        assert_eq!(told[0]["text"], "The new version is live.");
        let number = json!({ "name": "Deploy", "value": format!("#{}", second.number) });
        assert!(told[0]["facts"].as_array().unwrap().contains(&number));
        // It says which commit runs, and where.
        let commit = &second.commit_sha.as_deref().unwrap()[..7];
        assert!(told[0]["facts"].as_array().unwrap().contains(&json!({
            "name": "Commit", "value": commit
        })));
        assert_eq!(fact(&told[0], "Address"), Some("https://shop.apps.test"));

        // A person who goes back knows it already.
        switch_to(&world.engine, &app.id, &first.id).await.unwrap();
        world.finish().await;
        assert_eq!(world.told_of("deploy.live").await.len(), 1);
    });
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
        world.wants_messages().await;
        world.hears_only_about(&app.id).await;
        app.env("API_KEY", "a-secret-value").await;
        let mut told_before = 0;
        let texts = [
            "The new version started, but did not answer as it should.",
            "The new version started, but did not answer as it should.",
            "The new version started, but did not answer as it should.",
            "It failed before the new version could start.",
        ];
        for ((dockerfile, step, words), text) in cases.into_iter().zip(texts) {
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

            // The team hears of it once. The reason can hold what the app printed, so it stays here.
            let told = world.told_of_failures().await;
            told_before += 1;
            assert_eq!(told.len(), told_before);
            let notice = told.last().unwrap();
            assert_eq!(notice["title"], "shop did not deploy");
            assert_eq!(
                notice["text"],
                format!(
                    "{text} The version from before is still live. The page of the deploy says why."
                )
            );
            let facts = notice["facts"].as_array().unwrap();
            assert!(
                facts
                    .contains(&json!({ "name": "Deploy", "value": format!("#{}", deploy.number) }))
            );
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
        // If a build fails, the third one never goes live, and the others would wait for ever.
        let both = async { tokio::join!(watch, world.finish()) };
        if timeout(Duration::from_secs(180), both).await.is_err() {
            let (first, third) = (world.deploy(&first).await, world.deploy(&third).await);
            panic!("{:?} {:?}, {:?} {:?}", first.state, first.reason, third.state, third.reason);
        }
        assert_eq!(app.live().await, Some(third));
        assert_eq!(world.deploy(&second).await.state, DeployState::Canceled);
        assert_eq!(app.visit("/").await.1, "third");
    });
}

#[test]
fn a_newer_push_stops_a_build_if_the_app_wants_that() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let slow = |text: &str, at: &str, seconds: u32| {
            app.push(&[
                ("Dockerfile", &SITE.replace("COPY", &format!("RUN sleep {seconds}\nCOPY"))),
                ("www/index.html", text),
                ("at", at),
            ]);
        };
        let push = async || {
            let mut push = CreateDeploy::new(&app.id, None);
            push.trigger = DeployTrigger::Push;
            world.act(push).await.id
        };
        let until = async |id: &str, state: DeployState| {
            while world.deploy(id).await.state != state {
                sleep(Duration::from_millis(50)).await;
            }
        };
        app.set("newest_build_only", json!(true)).await;
        slow("first", "1", 120);
        let first = push().await;
        world.work.look().await.unwrap();
        until(&first, DeployState::Building).await;
        // A deploy that a person starts stops nothing.
        let by_hand = app.queue().await;
        assert_eq!(world.deploy(&first).await.state, DeployState::Building);

        app.set("before_live_command", json!("sleep 8")).await;
        slow("second", "2", 1);
        let start = Instant::now();
        let second = push().await;
        let old = world.deploy(&first).await;
        assert_eq!(old.state, DeployState::Canceled);
        assert_eq!(old.reason.as_deref(), Some("A newer deploy was started."));
        assert_eq!(world.deploy(&by_hand).await.state, DeployState::Canceled);

        // It has its image, so the next push lets it go on.
        let third = async {
            until(&second, DeployState::Starting).await;
            let third = push().await;
            assert_eq!(world.deploy(&second).await.state, DeployState::Starting);
            third
        };
        let (third, ()) = tokio::join!(third, world.finish());
        assert!(start.elapsed() < Duration::from_secs(100), "the old build went on");
        assert_eq!(world.deploy(&second).await.state, DeployState::Ready);
        world.finish().await;
        assert_eq!(app.live().await, Some(third));
        assert_eq!(app.visit("/").await.1, "second");
    });
}

#[test]
fn a_stopped_deploy_leaves_nothing_behind() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD sleep 300\n")]);
        world.wants_messages().await;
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
        // Whoever stopped it knows.
        world.finish().await;
        assert!(world.told_of_failures().await.is_empty());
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
        world.wants(json!(["deploy.live"])).await;
        world.act(StopApp { id: app.id.clone() }).await;
        let two = app.deploy().await.id;
        // Nobody sees it yet, so there is nothing to tell.
        assert_eq!(world.told_of("deploy.live").await.len(), 0);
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

        // The same if a person stopped the app right after somebody asked.
        let tx = world.cx.db.begin_write().await.unwrap();
        let ways = jobs::Entity::delete_many().filter(jobs::Column::Kind.eq(JobKind::Restore));
        ways.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.team.clock.advance(Duration::from_secs(61));
        wake(&world.cx, &service, &old).await.unwrap();
        world.act(StopApp { id: app.id.clone() }).await;
        world.finish().await;
        assert_eq!(runs(&old), Some(false));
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

        // Its files get an owner once a person chose one.
        assert_eq!(inside(&one, "stat -c %u:%g /srv/uploads/picture").trim(), "0:0");
        let owner = Some("1000:1001".to_owned());
        let (service_id, id) = (app.id.clone(), volume.clone());
        world.act(ChangeVolume { service_id, id, name: None, mount_path: None, owner }).await;
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        let owners = inside(&one, "stat -c %u:%g /srv/uploads /srv/uploads/picture");
        assert_eq!(owners, "1000:1001\n1000:1001");
    }));
}

#[test]
fn an_app_gets_the_file_of_a_database() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.push_text("version one");
        let one = app.deploy().await.id;
        let new = CreateDatabase::new(NewDatabase {
            environment_id: world.environment.clone(),
            server_id: LOCAL_SERVER.into(),
            name: "Orders".into(),
            engine: "sqlite".into(),
            ..Default::default()
        });
        let database = world.act(new.unwrap()).await.id;
        world.act(ConnectApp::new(&database, &app.id, Some("/srv/db".into()))).await;
        world.finish().await;
        world.act(RestartApp { id: app.id.clone() }).await;
        world.finish().await;
        // With the folders of the app, but as another user.
        let ask = |id: &str, script: &str| {
            let open = "import sqlite3; db = sqlite3.connect('/srv/db/app.db', autocommit=True)";
            let script = format!("{open}\n{script}");
            let folders = ["run", "--rm", "--user", "1234", "--volumes-from", id];
            let program = ["python:3.14-alpine", "python3", "-c", &script];
            docker(&[&folders[..], &program].concat())
        };
        ask(&one, "db.execute('CREATE TABLE t (v)'); db.execute('INSERT INTO t VALUES (7)')");
        app.push_text("version two");
        let two = app.deploy().await.id;
        let read = "print(db.execute('SELECT v FROM t').fetchone()[0])";
        assert_eq!(ask(&two, read).trim(), "7");

        // Without the database, a new version must not start and write into itself.
        let mut lost = services::Entity::find_by_id(&database)
            .one(world.cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .into_active_model();
        lost.deleted_at = Set(Some(1));
        let tx = world.cx.db.begin_write().await.unwrap();
        lost.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        app.push_text("version three");
        let three = app.deploy().await;
        assert_eq!(three.state, DeployState::Failed);
        assert!(three.reason.unwrap().contains("Orders"));
        assert_eq!(app.live().await, Some(two));
    }));
}

/// An imported app can be paused from the start. Its visitors have nothing else to see.
#[test]
fn the_first_version_of_a_person_goes_live_although_deploys_are_paused() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        world.pause(&app.id).await;
        app.push_text("version zero");
        let zero = world.pushed(&app.id).await;
        assert_eq!(zero.state, DeployState::Ready, "{:?}", zero.reason);
        assert_eq!(app.live().await, None, "nobody asked for it");
        app.set("before_live_command", json!("echo looking")).await;
        let zero = world.pushed(&app.id).await;
        assert_eq!(zero.state, DeployState::Failed);
        assert!(!world.log(&zero.id).await.contains(&"looking".to_owned()));
        assert_eq!(app.live().await, None);

        app.push_text("version one");
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(app.live().await, Some(one.id.clone()));
        assert_eq!(app.visit("/").await, (200, "version one".to_owned()));

        app.set("before_live_command", json!(null)).await;
        app.push_text("version two");
        let two = app.deploy().await;
        assert_eq!(two.state, DeployState::Ready, "{:?}", two.reason);
        assert_eq!(app.live().await, Some(one.id));
        assert!(world.service(&app.id).await.auto_deploy_paused_at.is_some());
    });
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
fn an_app_with_grpc_goes_live_only_if_it_speaks_http2() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let registry = Registry::start().await;
        // The first words of every HTTP/2 server, and no answer to HTTP/1.
        let hello = "CMD [\"nc\", \"-lk\", \"-p\", \"3000\", \"-e\", \"printf\", \
                     \"\\\\000\\\\000\\\\000\\\\004\\\\000\\\\000\\\\000\\\\000\\\\000\"]";
        let image = registry.publish_with("grpc:latest", "", hello);
        let app = world.image_app("grpc", &image).await;
        app.set("health_timeout_seconds", json!(3)).await;
        let without = app.deploy().await;
        assert_eq!(without.state, DeployState::Failed);
        app.set("grpc", json!(true)).await;
        let with = app.deploy().await;
        assert_eq!(with.state, DeployState::Ready, "{:?}", with.reason);

        let website = world.image_app("site", &registry.publish("site:latest", "a page")).await;
        website.set("health_timeout_seconds", json!(3)).await;
        website.set("grpc", json!(true)).await;
        let refused = website.deploy().await;
        assert_eq!(refused.state, DeployState::Failed);
        assert!(refused.reason.unwrap().contains("does not speak HTTP/2"));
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
fn a_dockerfile_gets_the_git_folder_only_if_its_app_wants_that() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let look = "COPY . /app\nRUN cat /app/.git/HEAD > /app/www/index.html || echo none > /app/www/index.html\n";
        let site = SITE.replace("COPY . /app\n", look);
        let first = app.push(&[("Dockerfile", &*site), ("www/index.html", "one")]);
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(app.visit("/").await.1, "none\n");

        app.set("keep_git", json!(true)).await;
        assert_eq!(app.deploy().await.state, DeployState::Ready);
        assert_eq!(app.visit("/").await.1, format!("{first}\n"));

        // Everyone could read the code there.
        app.set("build", json!({ "method": "static", "dir": "." })).await;
        let site = app.deploy().await;
        assert_eq!(site.state, DeployState::Ready, "{:?}", site.reason);
        assert_eq!(app.visit("/www/").await.0, 200);
        assert_eq!(app.visit("/.git/HEAD").await.0, 404);
        assert!(
            world.log(&site.id).await.iter().any(|line| line.contains("Git folder is left out"))
        );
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
                (".env.example", "API_KEY=hunter2\nPORT=3000\n"),
            ])
        };
        let good = "port = 4000\nhealth_path = \"/\"\nbefore_live_command = \"echo moved\"\n\
                    build = { method = \"dockerfile\", path = \"web.Dockerfile\" }\n";
        push(good);
        let one = app.deploy().await;
        assert_eq!(one.state, DeployState::Ready, "{:?}", one.reason);
        assert_eq!(app.visit("/").await.1, "one");
        assert_eq!(one.settings.0["port"], 4000);
        let expected = json!({ "file": ".env.example", "names": ["API_KEY", "PORT"] });
        assert_eq!(one.expected_env.unwrap().0, expected);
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
    registry_that(network, port, inside, HOSTILE)
}

fn registry_that(network: &str, port: u16, inside: &str, script: &str) -> Hostile {
    let hostile = Hostile(new_id("podnest-test-hostile"));
    let (port, inside) = (format!("PORT={port}"), format!("INSIDE={inside}"));
    let place = ["run", "-d", "--init", "--name", &hostile.0, "--network", network];
    docker(
        &[&place[..], &["-e", &port, "-e", &inside, "busybox:1.37", "sh", "-c", script]].concat(),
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
        let port = take_with_builder(builder, &*host, hub, None, &name).await.unwrap();
        assert_eq!(port, None, "Caddy names more than one");
        let of = |what: &str| docker(&["image", "inspect", "-f", what, &name]);
        assert!(of("{{json .Config.Cmd}}").contains("Caddyfile"));
        assert!(of("{{json .Config.ExposedPorts}}").contains("443/tcp"));
        let server = docker(&["version", "-f", "{{.Server.Os}}/{{.Server.Arch}}"]);
        assert_eq!(of("{{.Os}}/{{.Architecture}}"), server);
        assert_eq!(host.platform().await.unwrap(), Some(server));
        docker(&["rmi", &name]);
        let odd = take_with_builder(builder, &*host, "a.example/b\nRUN true", None, &name).await;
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
        let failed = take_with_builder(builder, &*host, &image, None, &name).await.unwrap_err();
        assert!(registry.was_asked(), "{failed}");
        assert!(!asked.load(Ordering::SeqCst));

        // Docker itself does follow it. If this ever changes, it can download all images again.
        let registry = hostile_registry("host", free, &realm);
        assert!(host.take_image(&image, None, &name).await.is_err());
        assert!(registry.was_asked() && asked.load(Ordering::SeqCst));
    });
}

/// A registry that answers everything with "too many requests", in the words of Docker Hub.
const FULL: &str = r#"
cat >/answer <<'END'
while read -r line && [ "$line" != "$(printf '\r')" ]; do :; done
body='{"errors":[{"code":"TOOMANYREQUESTS","message":"You have reached your pull rate limit. words of theirs"}]}'
printf 'HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\n'
printf 'Content-Length: %s\r\nConnection: close\r\n\r\n%s' "${#body}" "$body"
END
exec nc -lk -p "$PORT" -e sh /answer
"#;

#[test]
fn a_registry_that_allows_no_more_downloads_is_explained() {
    run(async {
        let world = World::new().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        let builder = &world.engine.builder;
        let name = format!("podnest-app/{}:one", world.environment);
        // It wakes the builder, whose network the second one gets.
        let hub = "docker.io/library/busybox:1.37";
        take_with_builder(builder, &*host, hub, None, &name).await.unwrap();
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let _here = registry_that("host", free, "", FULL);
        let _there = registry_that(&format!("container:{}", world.buildkit()), free, "", FULL);
        let registry = format!("127.0.0.1:{free}");
        let image = format!("{registry}/a:1");
        let login = Login {
            registry: registry.clone(),
            username: USERNAME.into(),
            password: PASSWORD.into(),
        };
        let limit = format!("{registry} allows no more downloads");

        for login in [None, Some(&login)] {
            let whose = if login.is_some() { "with this account" } else { "from this server" };
            let docker = host.take_image(&image, login, &name).await;
            let built = take_with_builder(builder, &*host, &image, login, &name).await;
            for failed in [docker, built] {
                let why = failed.unwrap_err().public_message();
                assert!(why.contains(&limit) && why.contains(whose), "{why}");
                assert!(!why.contains("words of theirs"), "{why}");
            }
        }

        let of_image = world.image_app("shop", &image).await;
        let of_code = world.app("code").await;
        of_code.push(&[("Dockerfile", &format!("FROM {image}\n"))]);
        let explained = async || {
            for app in [&of_image, &of_code] {
                let why = app.deploy().await.reason.unwrap();
                assert!(why.contains(&limit) && why.contains("add a connection"), "{why}");
                assert!(!why.contains("words of theirs"), "{why}");
            }
        };
        explained().await;
        let tx = world.cx.db.begin_write().await.unwrap();
        settings::Entity::delete_many()
            .filter(settings::Column::Key.eq("install.team_id"))
            .exec(&*tx)
            .await
            .unwrap();
        set_instance_team(&tx, "team_other").await.unwrap();
        tx.commit().await.unwrap();
        explained().await;
    });
}

/// A registry that is busy for two seconds after it was first asked, in the words of GitHub's. Then
/// it has no image.
const BUSY: &str = r#"
cat >/answer <<'END'
while read -r line && [ "$line" != "$(printf '\r')" ]; do :; done
[ -e /asked ] || date +%s >/asked
if [ $(($(date +%s) - $(cat /asked))) -le 2 ]; then
    status='429 Too Many Requests'
    body='{"errors":[{"code":"TOOMANYREQUESTS","message":"retry-after: 797.354us, allowed: 44000/minute"}]}'
else
    status='404 Not Found'
    body='{"errors":[{"code":"MANIFEST_UNKNOWN","message":"manifest unknown"}]}'
fi
printf 'HTTP/1.1 %s\r\nContent-Type: application/json\r\n' "$status"
printf 'Content-Length: %s\r\nConnection: close\r\n\r\n%s' "${#body}" "$body"
END
exec nc -lk -p "$PORT" -e sh /answer
"#;

#[test]
fn a_registry_that_is_busy_for_a_moment_is_asked_again() {
    run(async {
        let world = World::new().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        let builder = &world.engine.builder;
        let name = format!("podnest-app/{}:one", world.environment);
        let hub = "docker.io/library/busybox:1.37";
        take_with_builder(builder, &*host, hub, None, &name).await.unwrap();
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let _here = registry_that("host", free, "", BUSY);
        let _there = registry_that(&format!("container:{}", world.buildkit()), free, "", BUSY);
        let image = format!("127.0.0.1:{free}/a:1");
        let (docker, built) = tokio::join!(
            host.take_image(&image, None, &name),
            take_with_builder(builder, &*host, &image, None, &name),
        );
        for failed in [docker, built] {
            // The answer after the pause counts. Docker 28 passes on the registry's own words.
            let why = failed.unwrap_err().public_message();
            let is_missing =
                ["not found", "manifest unknown"].iter().any(|text| why.contains(text));
            assert!(is_missing && !why.contains("no more downloads"), "{why}");
        }
    });
}

#[test]
fn an_image_for_another_processor_is_not_called_missing() {
    run(async {
        let world = World::new().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        let builder = &world.engine.builder;
        let name = format!("podnest-app/{}:one", world.environment);
        // It wakes the builder, whose network the second registry gets.
        let hub = "docker.io/library/busybox:1.37";
        take_with_builder(builder, &*host, hub, None, &name).await.unwrap();
        let outside = Registry::private().await;
        let image = outside.publish_for_nobody("acme/shop:1").await;
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let inside = outside.private_inside(world.buildkit(), free);
        let there = format!("{}/acme/shop:1", inside.address);
        let login = |registry: &Registry| Login {
            registry: registry.address.clone(),
            username: USERNAME.into(),
            password: PASSWORD.into(),
        };
        let (here, there) = (login(&outside), (there, login(&inside)));
        for failed in [
            host.take_image(&image, Some(&here), &name).await,
            take_with_builder(builder, &*host, &there.0, Some(&there.1), &name).await,
        ] {
            let why = failed.unwrap_err().public_message();
            assert!(why.contains("no version for this server's processor"), "{why}");
            assert!(why.contains("amd64") || why.contains("arm64"), "{why}");
            assert!(!why.contains("not found") && !why.contains("connection"), "{why}");
        }
    });
}

#[test]
fn a_private_image_needs_the_login_of_its_connection() {
    run(async {
        let world = World::new().await;
        let registry = Registry::private().await;
        let image = registry.publish("acme/shop:1", "private");
        let app = world.image_app("shop", &image).await;
        let reason = async || app.deploy().await.reason.unwrap();
        let without = reason().await;
        assert!(without.contains("connection"), "{without}");

        let connection = async |address: &str, password: &str| {
            let id = world.connect(address, password).await;
            let mut source = SourceSpec::of(SourceKind::Image);
            source.repo = Some(image.clone());
            source.connection_id = Some(id);
            let mut change = ChangeService::new(&app.id);
            change.source = Some(source);
            world.act(change).await;
        };
        connection("registry.example.com", PASSWORD).await;
        let other = reason().await;
        assert!(other.contains("only for images from registry.example.com"), "{other}");
        connection(&registry.address, "wrong-password").await;
        let wrong = reason().await;
        assert!(!wrong.contains("wrong-password"), "{wrong}");

        connection(&registry.address, PASSWORD).await;
        world.wants(json!(["deploy.live"])).await;
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        // There is no commit, so the message names the image.
        let told = world.told_of("deploy.live").await;
        assert_eq!((fact(&told[0], "Image"), fact(&told[0], "Commit")), (Some(&*image), None));
        assert!(app.visit("/").await.1.contains("private"));
        assert!(!world.log(&deploy.id).await.join("\n").contains(PASSWORD));

        // What is on the server now is not for those without the login.
        let thief = world.image_app("thief", &image).await;
        assert_eq!(thief.deploy().await.state, DeployState::Failed);
    });
}

#[test]
fn the_builder_downloads_a_private_image_with_a_login() {
    run(async {
        let world = World::new().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        // Its own, because this test looks at what stays in it.
        let bench = Bench::new();
        let builder = &bench.1;
        let name = format!("podnest-app/{}:one", world.environment);
        // It wakes the builder, whose network the registry gets.
        let hub = "docker.io/library/busybox:1.37";
        take_with_builder(builder, &*host, hub, None, &name).await.unwrap();
        let outside = Registry::private().await;
        outside.publish("acme/shop:1", "private");
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let registry = outside.private_inside(&bench.0, free);
        let image = format!("{}/acme/shop:1", registry.address);
        let login = |password: &str| Login {
            registry: registry.address.clone(),
            username: USERNAME.into(),
            password: password.into(),
        };
        let take = async |login: Option<Login>| {
            take_with_builder(builder, &*host, &image, login.as_ref(), &name).await
        };
        assert_eq!(take(Some(login(PASSWORD))).await.unwrap(), Some(3000));
        // Also not from what the builder has kept.
        assert!(take(None).await.is_err());
        let wrong = take(Some(login("wrong-password"))).await.unwrap_err();
        assert!(!format!("{wrong:?}").contains("wrong-password"), "{wrong:?}");

        // However the name is written, BuildKit finds the image. This login fits no registry, so
        // Docker Hub does not get it.
        let digest =
            docker(&["image", "inspect", "-f", "{{index .RepoDigests 0}}", "busybox:1.37"]);
        let digest = digest.split_once('@').unwrap().1;
        for image in [
            "busybox:1.37".into(),
            "index.docker.io/busybox:1.37".into(),
            format!("docker.io/library/busybox@{digest}"),
            format!("busybox:1.37@{digest}"),
        ] {
            let login = Login { registry: "registry.example.com".into(), ..login(PASSWORD) };
            let taken = take_with_builder(builder, &*host, &image, Some(&login), &name).await;
            assert!(taken.is_ok(), "{image}: {taken:?}");
        }
        let kept = || docker(&["exec", &bench.0, "buildctl", "du", "--verbose"]);
        assert!(!kept().contains("pulled from docker.io/library/busybox"), "{}", kept());

        // Its publisher knows the name of the private one, and has no login.
        let of = |name: &str| format!("{}/{name}", registry.address);
        let app = format!("podnest-app/{}:two", world.environment);
        let take = async |name: &str| {
            let login = login(PASSWORD);
            take_with_builder(builder, &*host, &of(name), Some(&login), &app).await
        };
        let ways = [
            format!("ONBUILD COPY --from={image} /www/index.html /stolen"),
            format!("ONBUILD RUN --mount=from={image},target=/other cp -r /other/www /stolen"),
        ];
        for (index, way) in ways.iter().enumerate() {
            let evil = format!("evil/app:{index}");
            outside.publish_with(&evil, "evil", way);
            let refused = take(&evil).await.unwrap_err().public_message().to_owned();
            assert!(refused.contains("ONBUILD"), "{refused}");
        }
        // Lines that need nothing else still run.
        outside.publish_with("fine/app:1", "fine", "ONBUILD RUN touch /ran");
        assert_eq!(take("fine/app:1").await.unwrap(), Some(3000));

        // The builder is for all teams, and gives out by digest what it has without asking the
        // registry. So nothing private may stay in it, also not below what ONBUILD lines made.
        for name in ["acme/shop:1", "fine/app:1"] {
            take(name).await.unwrap();
            let digest = outside.digest(name).await;
            let image = of(&format!("{}@{digest}", name.split_once(':').unwrap().0));
            let taken = take_with_builder(builder, &*host, &image, None, &app).await;
            assert!(taken.is_err(), "{name}");
        }
        assert!(!kept().contains(&format!("pulled from {}", registry.address)), "{}", kept());

        // Podnest was cut off after a download with a login. The next build makes up for it.
        take_with_builder(builder, &*host, hub, None, &app).await.unwrap();
        assert!(kept().contains("pulled from docker.io/library/busybox"));
        let note = "echo docker.io/library/busybox > /var/lib/buildkit/podnest-private/build_cut";
        docker(&["exec", &bench.0, "sh", "-c", note]);
        take_with_builder(builder, &*host, &image, None, &app).await.unwrap_err();
        assert!(!kept().contains("pulled from docker.io/library/busybox"), "{}", kept());
        let notes = ["exec", &bench.0, "ls", "/var/lib/buildkit/podnest-private"];
        assert_eq!(docker(&notes), "");

        // On a busy server the builder never sleeps, so other builds must make up for it too.
        outside.publish_with("slow/app:1", "slow", "ONBUILD RUN sleep 15");
        let quick = async {
            while docker(&notes).is_empty() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let slow = docker(&notes);
            docker(&["exec", &bench.0, "sh", "-c", note]);
            take_with_builder(builder, &*host, hub, None, "quick").await.unwrap();
            assert_eq!(docker(&notes), slow);
        };
        let (slow, ()) = tokio::join!(take("slow/app:1"), quick);
        slow.unwrap();
        assert_eq!(docker(&notes), "");
    });
}

#[test]
fn a_dockerfile_gets_the_private_images_of_its_app_and_no_others() {
    run(async {
        let world = World::new().await;
        let outside = Arc::new(Registry::private().await);
        outside.publish("acme/base:1", "from the base");
        outside.publish("acme/payroll:1", "secret numbers");
        let free = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        // Each such build has a builder of its own, so the registry follows it there.
        let (images, seen) = (outside.clone(), Arc::new(Mutex::new(Vec::new())));
        let inside = seen.clone();
        let follow = move |builder: &str| {
            inside.lock().unwrap().push((builder.to_owned(), images.private_inside(builder, free)));
        };
        assert!(world.engine.builder.awake.set(Box::new(follow)).is_ok());

        let address = format!("127.0.0.1:{free}");
        let base = format!("{address}/acme/base");
        let app = world.app("shop").await;
        let start = format!(
            "FROM {base}:1\nRUN env && ls -la / /root && ! env | grep -i auth\n\
             ENV PORT=3000\n"
        );
        app.push(&[("Dockerfile", &start)]);
        assert_eq!(app.deploy().await.state, DeployState::Failed, "without a login");

        let connection = world.connect(&address, PASSWORD).await;
        app.set("base_images", json!([{ "image": base, "connection_id": connection }])).await;
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        assert!(app.visit("/").await.1.contains("from the base"));
        let log = world.log(&deploy.id).await.join("\n");
        assert!(log.contains("PATH="), "{log}");
        for secret in [PASSWORD, "ZGFuYTpodW50ZXIy", "DOCKER_AUTH"] {
            assert!(!log.contains(secret), "{secret}: {log}");
            let image = deploy.image.as_deref().unwrap();
            assert!(!docker(&["image", "inspect", image]).contains(secret));
            assert!(!docker(&["history", "--no-trunc", image]).contains(secret));
        }

        // Whoever can push writes this. The login could read the other image too.
        let other = format!("{address}/acme/payroll:1");
        for way in [
            format!("COPY --from={other} /www/index.html /www/"),
            format!("RUN --mount=from={other},target=/other cat /other/www/index.html"),
        ] {
            app.push(&[("Dockerfile", &format!("{start}{way}\n"))]);
            let failed = app.deploy().await;
            assert_eq!(failed.state, DeployState::Failed);
            let why = failed.reason.unwrap();
            assert!(why.contains("not one of the private base images"), "{why}");
            assert!(why.contains("acme/payroll:1"), "{why}");
        }

        // An approved commit of a fork is still a stranger's.
        let commit = app.push(&[("Dockerfile", &start)]);
        let tx = world.cx.db.begin_write().await.unwrap();
        let row = settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(format!("preview_fork:{}", app.id)),
            value: Set(Some(podnest_db::values::Json(json!(commit)))),
            ..Default::default()
        };
        settings::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let fork = app.deploy_commit(&commit).await;
        assert_eq!(fork.state, DeployState::Failed);
        let log = world.log(&fork.id).await.join("\n");
        assert!(log.contains("The code of a fork gets no private base images"), "{log}");

        // Nothing of these builders stays.
        let used: Vec<_> = seen.lock().unwrap().drain(..).map(|(builder, _)| builder).collect();
        assert_eq!(used.len(), 3);
        sleep(Duration::from_secs(8)).await;
        for name in used {
            assert_eq!(runs(&name), None);
            assert_eq!(docker(&["volume", "ls", "-q", "--filter", &format!("name={name}")]), "");
        }
    });
}

#[test]
fn no_other_name_of_docker_hub_gets_around_the_list() {
    run(async {
        let world = World::new().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        let bench = Bench::new();
        // BuildKit refuses each before it asks anyone, so nobody gets this login.
        let login = Login {
            registry: "docker.io".into(),
            username: "nobody".into(),
            password: PASSWORD.into(),
        };
        for from in [
            "acme/payroll",
            "docker.io/acme/payroll:1",
            "index.docker.io/acme/payroll:1",
            "registry-1.docker.io/acme/payroll:1",
            "REGISTRY-1.docker.io:443/acme/payroll:1",
            "acme/base-of-others:1",
        ] {
            let folder = tempfile::tempdir().unwrap();
            std::fs::write(folder.path().join("Dockerfile"), format!("FROM {from}\n")).unwrap();
            let request = BuildRequest {
                source: folder.path().to_owned(),
                root_dir: String::new(),
                method: Method::Auto,
                args: [].into(),
                env: [].into(),
                open: None,
                facts: Default::default(),
                no_cache: false,
                login: None,
                bases: vec![Access { login: login.clone(), image: "acme/base".into() }],
                image: format!("podnest-app/{}:one", world.environment),
                memory_mb: 1024,
            };
            let (log, _) = tokio::sync::mpsc::channel(1);
            let built = bench.1.build(&*host, &request, log, Default::default()).await;
            let why = built.unwrap_err().public_message().to_owned();
            assert!(why.contains("not one of the private base images"), "{from}: {why}");
        }
    });
}

#[test]
fn a_builder_for_one_build_does_not_outlive_a_crash() {
    run(async {
        let bench = Bench::new();
        let (left, other) = (format!("{}-for-one_x", bench.0), format!("{}-other", bench.0));
        for name in [&left, &other] {
            docker(&["volume", "create", name]);
            let volume = format!("{name}:/var/lib/buildkit");
            docker(&["create", "--name", name, "-v", &volume, "busybox:1.37"]);
        }
        bench.1.stop_leftovers().await.unwrap();
        let volumes = docker(&["volume", "ls", "-q", "--filter", &format!("name={}", bench.0)]);
        assert_eq!((runs(&left), volumes), (None, other.clone()));
        assert_eq!(runs(&other), Some(false));
        docker(&["rm", &other]);
        docker(&["volume", "rm", &other]);
    });
}

#[test]
fn a_registry_that_repeats_the_login_does_not_put_it_in_an_error() {
    run(async {
        let world = World::new().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let repeated = Arc::new(AtomicBool::new(false));
        let seen = repeated.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut asked = vec![0; 8192];
                let size = stream.read(&mut asked).await.unwrap_or(0);
                let asked = String::from_utf8_lossy(&asked[..size]).into_owned();
                let login = asked.lines().find_map(|line| line.split_once("Basic "));
                seen.fetch_or(login.is_some(), Ordering::SeqCst);
                let (status, text) = match login {
                    Some((_, login)) => ("403 Forbidden", format!("{login} and {PASSWORD}")),
                    None => ("401 Unauthorized", "who?".into()),
                };
                let body = json!({ "errors": [{ "code": "DENIED", "message": text }] }).to_string();
                let answer = format!(
                    "HTTP/1.1 {status}\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
                     Content-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(answer.as_bytes()).await.ok();
            }
        });
        let login = Login {
            registry: address.clone(),
            username: USERNAME.into(),
            password: PASSWORD.into(),
        };
        let name = format!("podnest-app/{}:one", world.environment);
        let failed = host.take_image(&format!("{address}/a:1"), Some(&login), &name).await;
        let failed = failed.unwrap_err().to_string();
        assert!(repeated.load(Ordering::SeqCst), "the registry did not repeat it: {failed}");
        // Docker 28 has its own words for it, and Podnest passes none of them on.
        assert!(failed.contains("***") || failed.contains("was not found"), "{failed}");
        assert!(!failed.contains(PASSWORD) && !failed.contains("ZGFuYTpodW50ZXIy"), "{failed}");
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
