//! An app in the server's own network, with real Docker.

mod world;

use std::{
    io::Read,
    net::{TcpListener, TcpStream},
    process::Command,
    time::{Duration, Instant},
};

use podnest_actions::areas::{
    commands::RunCommand,
    deploys::Rollback,
    host_network::{self, ChangeHostNetwork, may_be_there},
};
use podnest_db::{kinds::DeployState, testing::both};
use podnest_engine::{host_network::leave, repair::repair};
use serde_json::json;
use tokio::time::sleep;
use world::{World, docker, run, runs};

fn free_port() -> u16 {
    TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port()
}

/// What answers on a port of the server itself.
fn ask(port: u16) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).ok()?;
    Some(text)
}

fn network_of(deploy: &str) -> String {
    docker(&["inspect", "-f", "{{.HostConfig.NetworkMode}}", deploy])
}

impl World {
    /// Waits until this version runs outside the server's network. The restart and the check of
    /// `work` do the same beside the test, so it can see the app in the middle of it.
    async fn left(&self, deploy: &str) {
        let start = Instant::now();
        let state = || {
            let args = ["inspect", "-f", "{{.State.Running}} {{.HostConfig.NetworkMode}}", deploy];
            let out = Command::new("docker").args(args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        loop {
            leave(&self.engine).await.unwrap();
            let state = state();
            let waits = host_network::all_leaving(self.cx.db.read()).await.unwrap();
            if waits.is_empty() && state.starts_with("true") && !state.ends_with(" host") {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "{state}, {waits:?}");
            sleep(Duration::from_millis(200)).await;
        }
    }
}

/// Runs something in a container, and says whether it worked and what it wrote.
fn inside(deploy: &str, script: &str) -> (bool, String) {
    let output = Command::new("docker").args(["exec", deploy, "sh", "-c", script]).output();
    let output = output.unwrap();
    (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn an_app_in_the_servers_network_opens_its_ports_there() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("home").await;
        let port = free_port();
        let file = format!(
            "FROM busybox:1.37\nCOPY . /app\n\
             CMD trap exit TERM; nc -lk -p {port} -e cat /app/www/index.html & wait\n"
        );
        let push = |text: &str| app.push(&[("Dockerfile", &*file), ("www/index.html", text)]);
        app.set("reach", json!("nobody")).await;
        app.set("stop_first", json!(true)).await;
        push("one");
        let one = app.deploy().await;
        assert_eq!(one.reason, None);
        assert_eq!(ask(port), None);

        // The live version was there before the yes, so it stays where it is, also when it starts
        // again.
        let switch = |on| ChangeHostNetwork { service_id: app.id.clone(), on };
        world.act(switch(true)).await;
        docker(&["rm", "-f", &one.id]);
        repair(&world.engine).await.unwrap();
        world.finish().await;
        assert_eq!(runs(&one.id), Some(true));
        assert_ne!(network_of(&one.id), "host");

        push("two");
        let two = app.deploy().await;
        assert_eq!(two.reason, None);
        assert_eq!(network_of(&two.id), "host");
        assert_eq!(ask(port).as_deref(), Some("two"));
        assert_ne!(runs(&one.id), Some(true));
        // It reaches what only the server itself can reach.
        let private = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = private.local_addr().unwrap().port();
        assert!(inside(&two.id, &format!("nc -z -w 5 127.0.0.1 {at}")).0);
        // But it never takes the ports of the server's own programs and of all websites.
        let (opened, said) = inside(&two.id, "timeout 2 nc -l -p 81");
        assert!(!opened && said.contains("ermission denied"), "{said}");

        // The next one has the same port, so they do not run together.
        push("three");
        let three = app.deploy().await;
        assert_eq!(three.reason, None);
        assert_eq!(ask(port).as_deref(), Some("three"));
        assert_ne!(runs(&two.id), Some(true));
        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD exit 3\n")]);
        assert_eq!(app.deploy().await.state, DeployState::Failed);
        assert_eq!(ask(port).as_deref(), Some("three"));

        // One from before the yes does not get it either when somebody goes back to it.
        world.act(Rollback { deploy_id: one.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.live().await, Some(one.id.clone()));
        assert_ne!(network_of(&one.id), "host");
        assert_eq!(ask(port), None);
        world.act(Rollback { deploy_id: three.id.clone() }).await;
        world.finish().await;
        assert_eq!(ask(port).as_deref(), Some("three"));

        // Switched off, it is gone at once.
        world.act(switch(false)).await;
        world.finish().await;
        world.left(&three.id).await;
        assert_eq!(ask(port), None);
        assert!(!may_be_there(world.cx.db.read(), &app.id).await.unwrap());
    }));
}

#[test]
fn whatever_runs_there_leaves_when_it_is_switched_off() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("home").await;
        app.set("reach", json!("nobody")).await;
        app.set("stop_first", json!(true)).await;
        app.push(&[("Dockerfile", "FROM busybox:1.37\nCMD trap exit TERM; sleep 9999 & wait\n")]);
        let switch = |on| ChangeHostNetwork { service_id: app.id.clone(), on };
        let there = async || may_be_there(world.cx.db.read(), &app.id).await.unwrap();
        world.act(switch(true)).await;

        // In the middle of the first deploy, when no version is live that could restart.
        let off = async {
            let of_app = format!("label=dev.podnest.host-network={}", app.id);
            while docker(&["ps", "-q", "--filter", &of_app]).is_empty() {
                sleep(Duration::from_millis(100)).await;
            }
            world.act(switch(false)).await;
            leave(&world.engine).await.unwrap();
            assert!(there().await, "it was forgotten while a container was there");
        };
        let (one, ()) = tokio::join!(app.deploy(), off);
        assert_eq!(one.reason, None);
        assert_eq!(network_of(&one.id), "host");
        // As if an earlier try had ended after it had stopped the app.
        docker(&["stop", "-t", "0", &one.id]);
        world.left(&one.id).await;
        assert!(!there().await);

        // A command in a copy of the app, which can run for a day.
        world.act(switch(true)).await;
        let two = app.deploy().await;
        assert_eq!(network_of(&two.id), "host");
        let command = world.act(RunCommand::new(&app.id, "sleep 9999", 60)).await.id;
        world.work.look().await.unwrap();
        while runs(&command) != Some(true) {
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(network_of(&command), "host");
        world.act(switch(false)).await;
        world.left(&two.id).await;
        world.finish().await;
        world.left(&two.id).await;
        assert!(!there().await);
        assert_ne!(runs(&command), Some(true));
    }));
}
