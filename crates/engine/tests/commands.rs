//! One command in a fresh copy of an app. These need Docker.

mod world;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};

use podnest_actions::areas::{
    backups::{CreateBackup, CreateStore, Fields},
    commands::{RunCommand, StopCommand},
    databases::{CreateDatabase, NewDatabase, SetPassword},
    env_vars::{ConnectDatabase, DatabasePart},
    services::DeleteService,
    volumes::CreateVolume,
};
use podnest_core::{Secret, new_id};
use podnest_db::{
    entities::{backups, command_runs, jobs},
    kinds::{BackupState, CommandState, JobState, StoreKind},
    queue,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait},
    testing::both,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::LocalHost,
    repair::repair,
    routes::Caddy,
    work::Work,
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::sleep,
};
use world::{App, SITE, World, docker, run, runs};

impl World {
    async fn command(&self, app: &str, command: &str) -> String {
        self.act(RunCommand::new(app, command, 60)).await.id
    }

    async fn command_run(&self, id: &str) -> command_runs::Model {
        let row = command_runs::Entity::find_by_id(id).one(self.cx.db.read());
        row.await.unwrap().expect("a run")
    }

    /// Runs it to its end.
    async fn result(&self, app: &str, command: &str) -> command_runs::Model {
        let id = self.command(app, command).await;
        self.finish().await;
        let row = self.command_run(&id).await;
        assert_eq!(runs(&id), None, "the container stayed: {row:?}");
        row
    }

    /// Starts it and comes back when it has written this, while it goes on.
    async fn begun(&self, app: &str, command: &str, text: &str) -> String {
        let id = self.command(app, command).await;
        self.work.look().await.unwrap();
        for _ in 0..300 {
            let row = self.command_run(&id).await;
            if row.output.is_some_and(|output| output.contains(text)) {
                return id;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("{:?}", self.command_run(&id).await);
    }
}

async fn deploy(app: &App<'_>, text: &str) -> String {
    // The same files would be the same image, which another test then removes at its end.
    app.push_text(&format!("{text} {}", new_id("text")));
    let deploy = app.deploy().await;
    assert_eq!(deploy.reason, None);
    deploy.id
}

#[test]
fn it_runs_in_a_copy_and_the_app_goes_on() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.env("API_KEY", "hunter2-hunter2").await;
        app.set("memory_mb", json!(200)).await;
        app.set("cpu_milli", json!(500)).await;
        let live = deploy(&app, "one").await;
        let started = |id: &str| docker(&["inspect", "-f", "{{.State.StartedAt}}", id]);
        let before = started(&live);

        // It has the env vars, the files and the network of the app, but not its name.
        let command = "echo \"key $API_KEY\"; echo \"${#API_KEY} letters\"; echo bad >&2; \
                       cat /app/www/index.html; wget -qO- http://shop:8080/; touch /mine; hostname";
        let row = world.result(&app.id, command).await;
        let output = row.output.clone().unwrap_or_default();
        assert_eq!((row.state, row.exit_code), (CommandState::Done, Some(0)), "{row:?}");
        assert_eq!((row.version, row.message), (Some(1), None));
        assert!(output.contains("key ***") && output.contains("15 letters"), "{output}");
        assert!(!output.contains("hunter2") && output.contains("bad"), "{output}");
        assert_eq!(output.matches("one text_").count(), 2, "{output}");
        assert_eq!(started(&live), before, "the app was started again");
        assert_eq!(docker(&["exec", &live, "sh", "-c", "ls / | grep -c mine || true"]), "0");

        let row = world.result(&app.id, "echo no such table >&2; exit 3").await;
        assert_eq!((row.state, row.exit_code), (CommandState::Failed, Some(3)));
        assert_eq!(row.message.as_deref(), Some("The command ended with code 3."));
        assert_eq!(row.output.as_deref(), Some("no such table"));

        // The limits of the app, no ports, and no way to more rights.
        let id = world.begun(&app.id, "echo begun; sleep 100", "begun").await;
        let limits = "{{.HostConfig.Memory}} {{.HostConfig.NanoCpus}} {{len .HostConfig.PortBindings}} \
                      {{.HostConfig.RestartPolicy.Name}} {{.HostConfig.Privileged}}";
        let limits = docker(&["inspect", "-f", limits, &id]);
        assert_eq!(limits.replace(" no ", "  "), "209715200 500000000 0  false", "{limits}");
        let address = docker(&[
            "inspect",
            "-f",
            "{{range .NetworkSettings.Networks}}{{.Aliases}}{{end}}",
            &id,
        ]);
        assert!(!address.contains("shop"), "{address}");
        world.act(StopCommand { id: id.clone() }).await;
        world.finish().await;
    }));
}

#[test]
fn a_person_stops_it() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app, "one").await;
        let command = "trap 'echo cleaned; exit 1' TERM; echo begun; sleep 300 & wait";
        let id = world.begun(&app.id, command, "begun").await;
        assert_eq!(runs(&id), Some(true));
        world.act(StopCommand { id: id.clone() }).await;
        world.finish().await;
        let row = world.command_run(&id).await;
        assert_eq!((row.state, row.message), (CommandState::Stopped, None));
        assert_eq!(row.output.as_deref(), Some("begun\ncleaned"));
        assert_eq!((runs(&id), runs(&live)), (None, Some(true)));

        // One that does not listen.
        let id = world
            .begun(&app.id, "trap '' TERM; echo begun; while :; do sleep 1; done", "begun")
            .await;
        world.act(StopCommand { id: id.clone() }).await;
        world.finish().await;
        assert_eq!(world.command_run(&id).await.state, CommandState::Stopped);
        assert_eq!(runs(&id), None);
    });
}

#[test]
fn it_ends_when_its_time_is_over_or_its_app_is_deleted() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        deploy(&app, "one").await;
        let id = world.begun(&app.id, "echo begun; sleep 300", "begun").await;
        world.team.clock.advance(Duration::from_secs(60 * 60));
        world.finish().await;
        let row = world.command_run(&id).await;
        assert_eq!(row.state, CommandState::Failed);
        assert!(row.message.unwrap().contains("longer than 60 minutes"));
        assert_eq!((row.output.as_deref(), runs(&id)), (Some("begun"), None));

        // It waited too long for its turn, such as behind a server that was off.
        let id = world.command(&app.id, "echo late").await;
        world.team.clock.advance(Duration::from_secs(16 * 60));
        world.finish().await;
        let row = world.command_run(&id).await;
        assert_eq!((row.state, row.output, row.started_at), (CommandState::Failed, None, None));

        let id = world.begun(&app.id, "echo begun; sleep 300", "begun").await;
        world.act(DeleteService { id: app.id.clone() }).await;
        world.finish().await;
        let row = world.command_run(&id).await;
        assert!(row.message.unwrap().contains("deleted"));
        assert_eq!(runs(&id), None);
    });
}

/// Passes everything on to Docker, but answers with an error when a container is stopped for the first
/// time.
fn docker_that_fails_once(socket: PathBuf) -> Arc<AtomicUsize> {
    let stops = Arc::new(AtomicUsize::new(0));
    let (listener, counted) = (UnixListener::bind(socket).unwrap(), stops.clone());
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let docker = UnixStream::connect("/var/run/docker.sock").await.unwrap();
            tokio::spawn(pass_on(client, docker, counted.clone()));
        }
    });
    stops
}

async fn pass_on(mut client: UnixStream, mut docker: UnixStream, stops: Arc<AtomicUsize>) {
    let (mut asked, mut answer) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
    loop {
        let sent = tokio::select! {
            Ok(read @ 1..) = client.read(&mut asked) => {
                let text = String::from_utf8_lossy(&asked[..read]);
                let line = text.lines().next().unwrap_or_default();
                let is_stop = line.starts_with("POST") && line.contains("/stop");
                if is_stop && stops.fetch_add(1, SeqCst) == 0 {
                    let no = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
                    client.write_all(no.as_bytes()).await
                } else {
                    docker.write_all(&asked[..read]).await
                }
            }
            Ok(read @ 1..) = docker.read(&mut answer) => client.write_all(&answer[..read]).await,
            else => return,
        };
        if sent.is_err() {
            return;
        }
    }
}

#[test]
fn a_stop_that_fails_is_tried_again() {
    run(async {
        let mut world = World::new().await;
        let app = {
            let app = world.app("shop").await;
            deploy(&app, "one").await;
            app.id.clone()
        };
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("docker.sock");
        let stops = docker_that_fails_once(socket.clone());
        let host = Arc::new(LocalHost::new(socket, &world.config));
        let caddy = Caddy::new(world.config.caddy_socket.clone());
        let builder = Arc::new(Builder::new(&new_id("podnest-test-none"), IDLE).unwrap());
        let (cx, config) = (world.cx.clone(), world.config.clone());
        world.engine = Arc::new(Engine::new(cx, config, host, caddy, builder));
        world.work = Work::new(world.engine.clone());
        let id = world.begun(&app, "echo begun; sleep 300", "begun").await;
        world.act(StopCommand { id: id.clone() }).await;
        world.finish().await;
        assert_eq!(world.command_run(&id).await.state, CommandState::Stopped);
        assert_eq!(runs(&id), None);
        assert!(stops.load(SeqCst) > 1);
    });
}

#[test]
fn much_output_does_not_fill_the_database() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.env("API_KEY", "hunter2-hunter2").await;
        deploy(&app, "one").await;
        let command =
            "i=0; while [ $i -lt 60000 ]; do echo \"$i $API_KEY\"; i=$((i+1)); done; echo last";
        let row = world.result(&app.id, command).await;
        let output = row.output.unwrap();
        assert_eq!(row.state, CommandState::Done);
        assert!(output.len() < 33 * 1024 && output.starts_with('…'), "{}", output.len());
        assert!(output.ends_with("59999 ***\nlast") && !output.contains("hunter2"));
    });
}

#[test]
fn a_crash_of_engine_does_not_run_it_twice() {
    run(async {
        // It ends while engine is away, or only after engine is back.
        for seconds in [2, 12] {
            let mut world = World::new().await;
            let id;
            {
                let app = world.app("shop").await;
                deploy(&app, "one").await;
                let command = format!("echo run by $(hostname); sleep {seconds}; echo all moved");
                id = world.begun(&app.id, &command, "run by").await;
                world.work.kill();
                sleep(Duration::from_secs(3)).await;
            }
            world.restart_engine();
            world.team.clock.advance(Duration::from_secs(31));
            let server = podnest_actions::LOCAL_SERVER;
            queue::recover(&world.cx.db, &*world.cx.clock, server).await.unwrap();
            world.finish().await;
            let row = world.command_run(&id).await;
            let output = row.output.clone().unwrap();
            assert_eq!(row.state, CommandState::Done, "{row:?}");
            assert_eq!(output.matches("run by").count(), 1, "{output}");
            assert!(output.ends_with("all moved"), "{output}");
            assert_eq!(runs(&id), None);
        }
    });
}

/// Engine was interrupted twice, so nobody works on it any more.
#[test]
fn what_nobody_works_on_is_ended() {
    run(async {
        let mut world = World::new().await;
        let id;
        {
            let app = world.app("shop").await;
            deploy(&app, "one").await;
            id = world.begun(&app.id, "echo begun; sleep 300", "begun").await;
        }
        world.work.kill();
        // An open one is left alone, whoever looks.
        repair(&world.engine).await.unwrap();
        assert_eq!(runs(&id), Some(true));
        let tx = world.cx.db.begin_write().await.unwrap();
        let job = jobs::ActiveModel {
            id: Set(world.command_run(&id).await.job_id.unwrap()),
            state: Set(JobState::Failed),
            ..Default::default()
        };
        job.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.restart_engine();
        // Its checks run once at the start.
        world.work.look().await.unwrap();
        for _ in 0..100 {
            if world.command_run(&id).await.state == CommandState::Failed {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let row = world.command_run(&id).await;
        assert!(row.message.unwrap().contains("interrupted"));
        for _ in 0..50 {
            repair(&world.engine).await.unwrap();
            if runs(&id).is_none() {
                return;
            }
            // Engine's own check removes it at this moment.
            sleep(Duration::from_millis(100)).await;
        }
        panic!("the container stayed");
    });
}

/// Its files must stand still, as those of the app do.
#[test]
fn a_backup_ends_it() {
    run(async {
        let world = World::new().await;
        let places = tempfile::tempdir().unwrap();
        let folder = Secret::from(places.path().to_str().unwrap());
        let settings = Fields::from([("folder".into(), Some(folder))]);
        let team = world.team.id.clone();
        let store = CreateStore::new(team, StoreKind::Local, "places".into(), settings);
        let store = world.act(store).await.id;
        let app = world.app("photos").await;
        world.act(CreateVolume::new(&app.id, "Uploads", "/srv/uploads")).await;
        // An image can have the labels of Podnest too, but they count for nothing.
        app.push(&[
            ("Dockerfile", &format!("{SITE}LABEL dev.podnest.command=cmd_1\n")),
            ("www/a", ""),
        ]);
        let live = app.deploy().await;
        assert_eq!(live.reason, None);
        let live = live.id;

        // It writes the real files of the app.
        let row = world.result(&app.id, "echo cat > /srv/uploads/picture").await;
        assert_eq!(row.state, CommandState::Done, "{row:?}");
        assert_eq!(docker(&["exec", &live, "cat", "/srv/uploads/picture"]), "cat");

        let id = world.begun(&app.id, "echo begun; sleep 300", "begun").await;
        world.act(CreateBackup::new(&app.id, &store).offline(true)).await;
        world.finish().await;
        let row = world.command_run(&id).await;
        assert_eq!(row.state, CommandState::Failed);
        assert!(row.message.unwrap().contains("such as to copy its files for a backup"));
        assert_eq!((runs(&id), runs(&live)), (None, Some(true)));
        let backup = backups::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(backup.state, BackupState::Done, "{backup:?}");
    });
}

/// A migration must get in, also while the app still runs with the password from before.
#[test]
fn it_gets_the_password_that_the_database_has_now() {
    run(async {
        let world = World::new().await;
        let new = NewDatabase {
            environment_id: world.environment.clone(),
            server_id: podnest_actions::LOCAL_SERVER.into(),
            name: new_id("shop").replace('_', "-"),
            engine: "postgres".into(),
            password: Some("first-password-1".into()),
            ..Default::default()
        };
        let database = world.act(CreateDatabase::new(new).unwrap()).await.id;
        world.finish().await;
        let app = world.app("site").await;
        let url = [("DATABASE_URL", DatabasePart::Url)];
        world.act(ConnectDatabase::new(&app.id, &database, url)).await;
        let dockerfile = "FROM postgres:17-alpine\nENTRYPOINT []\n\
                          CMD while :; do printf 'HTTP/1.1 200 OK\\r\\nConnection: close\\r\\n\\r\\nhi' \
                          | nc -l -p $PORT; done\n";
        app.push(&[("Dockerfile", dockerfile)]);
        assert_eq!(app.deploy().await.reason, None);

        world.act(SetPassword::new(&database, Some("second-password-2".into())).unwrap()).await;
        world.finish().await;
        let command =
            "psql -X \"$DATABASE_URL\" -c 'CREATE TABLE orders ()' && echo \"$DATABASE_URL\"";
        let row = world.result(&app.id, command).await;
        let output = row.output.clone().unwrap();
        assert_eq!(row.state, CommandState::Done, "{row:?}");
        assert!(output.contains("CREATE TABLE") && output.contains("***"), "{output}");
        assert!(!output.contains("second"), "{output}");
    });
}

/// Images without a shell.
#[test]
fn an_app_without_a_shell_says_so() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        // Only the program, from an image that every test has.
        let dockerfile = "FROM busybox:1.37-musl AS from\nRUN mkdir /www && echo hello > /www/index.html\n\
                          FROM scratch\nCOPY --from=from /bin/busybox /busybox\n\
                          COPY --from=from /www /www\nEXPOSE 8080\n\
                          CMD [\"/busybox\", \"httpd\", \"-f\", \"-p\", \"8080\", \"-h\", \"/www\"]\n";
        app.push(&[("Dockerfile", dockerfile)]);
        assert_eq!(app.deploy().await.reason, None);
        let row = world.result(&app.id, "echo hello").await;
        assert_eq!(row.state, CommandState::Failed);
        assert!(row.message.clone().unwrap().contains("does not have it"), "{row:?}");
    });
}

#[test]
fn a_container_without_its_run_goes_if_its_app_is_ours() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let live = deploy(&app, "one").await;
        let [ours, theirs, wrong] = [(); 3].map(|()| new_id("cmd"));
        // The last one has the label of another container, which has to stay too.
        for (name, id, service) in
            [(&ours, &ours, &*app.id), (&theirs, &theirs, "svc_other"), (&wrong, &live, &*app.id)]
        {
            let labels =
                [format!("dev.podnest.command={id}"), format!("dev.podnest.service={service}")];
            let [command, service] = &labels;
            let start = [
                &["run", "-d", "--name", name, "--label", "dev.podnest.managed=true"][..],
                &["--label", command, "--label", service, "busybox:1.37", "sleep", "300"],
            ];
            docker(&start.concat());
        }
        repair(&world.engine).await.unwrap();
        let there = [&ours, &theirs, &wrong, &live].map(|name| runs(name));
        docker(&["rm", "-f", &theirs, &wrong]);
        assert_eq!(there, [None, Some(true), Some(true), Some(true)]);
    });
}
