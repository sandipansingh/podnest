//! The real tunnel program and a real Caddy, against a stand-in for Cloudflare. Needs Docker.

use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use podnest_core::{Config, Secret};
use podnest_engine::{
    host::LocalHost,
    routes::{Caddy, Site, SiteTarget},
    tunnel::{Tunnel, TunnelState},
};
use tokio::time::sleep;

mod edge;

use edge::Edge;

const CADDY: &str = "caddy:2.11.9-alpine";
const PYTHON: &str = "python:3.14-alpine";

/// Repeats the request's headers.
const APP: &str = "
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class App(BaseHTTPRequestHandler):
    def do_GET(self):
        body = f'this is the app at {self.path}\\n{self.headers}'.encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
ThreadingHTTPServer(('0.0.0.0', 8080), App).serve_forever()";

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker runs");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "docker {}: {error}", args.join(" "));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn token(secret: &str) -> Secret {
    let id = "6ff42ae2-765d-4adf-8112-31c55c1551ef";
    let json = format!(r#"{{"a":"account","t":"{id}","s":"{}"}}"#, STANDARD.encode(secret));
    STANDARD.encode(json).into()
}

/// A server with one app, a Caddy and a tunnel, which is still off. No port is open.
struct World {
    id: String,
    dir: tempfile::TempDir,
    caddy: Caddy,
    tunnel: Tunnel,
    edge: Edge,
}

impl World {
    async fn new() -> Self {
        static COUNT: AtomicU8 = AtomicU8::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("tn{}x{count}", std::process::id());
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("run")).unwrap();
        let start = r#"{"admin":{"listen":"unix//run/caddy/admin.sock"}}"#;
        std::fs::write(dir.path().join("caddy.json"), start).unwrap();

        let edge = Edge::start(&format!("http://{id}-caddy:80")).await;
        // The only difference to the real program is whom it connects to.
        let image = format!("{id}-cloudflared");
        std::fs::write(dir.path().join("edge.pem"), &edge.certificate).unwrap();
        let recipe = format!(
            "FROM {}\nCOPY --chmod=644 edge.pem /edge.pem\n\
             ENV TUNNEL_EDGE=10.210.{count}.1:{} TUNNEL_CACERT=/edge.pem \
             TUNNEL_TRANSPORT_PROTOCOL=http2 TUNNEL_NO_PRECHECKS=true\n",
            podnest_engine::tunnel::IMAGE,
            edge.port
        );
        std::fs::write(dir.path().join("Dockerfile"), recipe).unwrap();
        docker(&["build", "-q", "-t", &image, dir.path().to_str().unwrap()]);

        let caddy =
            Caddy::new(dir.path().join("run/admin.sock")).with_container(format!("{id}-caddy"));
        let config = Config::from_env().unwrap();
        let host = Arc::new(LocalHost::from_env(&config).unwrap());
        let tunnel = Tunnel::new(host, caddy.clone()).stand_in(&id, count, &image);
        let world = Self { id, dir, caddy, tunnel, edge };
        docker(&["network", "create", "--label", &world.id, &format!("podnest-{}-env", world.id)]);
        world.start_caddy();
        world.start_app().await;
        world.serve_sites().await;
        world
    }

    fn start_caddy(&self) {
        // As the user running the tests, so that they can open the socket and clean up.
        let owner = self.dir.path().metadata().unwrap();
        let mount = |from: &str, to: &str| format!("{}:{to}", self.dir.path().join(from).display());
        docker(&[
            "run",
            "-d",
            "--name",
            &format!("{}-caddy", self.id),
            "--label",
            &self.id,
            "--network",
            &format!("podnest-{}-env", self.id),
            "--user",
            &format!("{}:{}", owner.uid(), owner.gid()),
            "-v",
            &mount("run", "/run/caddy"),
            "-v",
            &mount("caddy.json", "/caddy.json:ro"),
            CADDY,
            "caddy",
            "run",
            "--config",
            "/caddy.json",
        ]);
    }

    async fn start_app(&self) {
        let app = format!("{}-app", self.id);
        docker(&[
            "run",
            "-d",
            "--name",
            &app,
            "--label",
            &self.id,
            "--network",
            &format!("podnest-{}-env", self.id),
            PYTHON,
            "python",
            "-c",
            APP,
        ]);
        let ready = "import socket; socket.create_connection(('127.0.0.1', 8080), 1)";
        for _ in 0..100 {
            let check = Command::new("docker").args(["exec", &app, "python", "-c", ready]).output();
            if check.unwrap().status.success() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("the app did not start");
    }

    async fn serve_sites(&self) {
        let site = Site {
            host: "shop.test".into(),
            to: SiteTarget::App {
                environment_id: format!("{}-env", self.id),
                container: format!("{}-app", self.id),
                port: 8080,
            },
            headers: BTreeMap::new(),
        };
        let start = Instant::now();
        while let Err(error) =
            self.caddy.apply(std::slice::from_ref(&site), &self.tunnel.tls()).await
        {
            assert!(start.elapsed() < Duration::from_secs(10), "{error}");
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn wait_until_connected(&self) {
        let start = Instant::now();
        while self.tunnel.state().await.unwrap() != TunnelState::Connected {
            if start.elapsed() > Duration::from_secs(20) {
                let logs = Command::new("docker").args(["logs", &self.container()]).output();
                panic!("the tunnel does not connect: {logs:?}");
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    fn container(&self) -> String {
        format!("podnest-{}", self.id)
    }

    /// The IDs of the tunnel's containers and networks.
    fn left(&self) -> String {
        let name = format!("name=^/?{}$", self.container());
        docker(&["ps", "-aq", "--filter", &name])
            + &docker(&["network", "ls", "-q", "--filter", &name.replace("/?", "")])
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let run = |args: &[&str]| Command::new("docker").args(args).output();
        let _ = run(&["rm", "-f", "-v", &self.container()]);
        for name in ["caddy", "app"] {
            let _ = run(&["rm", "-f", "-v", &format!("{}-{name}", self.id)]);
        }
        let _ = run(&["network", "rm", &format!("podnest-{}-env", self.id), &self.container()]);
        let _ = run(&["rmi", "-f", &format!("{}-cloudflared", self.id)]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_site_is_reachable_through_the_tunnel() {
    let world = World::new().await;
    world.tunnel.switch_on(&token("open sesame")).await.unwrap();
    world.wait_until_connected().await;
    assert!(world.edge.signed_in_with(b"open sesame"));

    let answer = world.edge.visit("shop.test", "/cart?a=b", &[]).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(answer.body.starts_with("this is the app at /cart?a=b\n"), "{}", answer.body);
    let headers = answer.body.to_lowercase();
    assert!(headers.contains("x-forwarded-for: 203.0.113.7"), "{headers}");
    assert!(headers.contains("x-forwarded-proto: https"), "{headers}");

    let plain = world.edge.visit("shop.test", "/cart", &[("x-forwarded-proto", "http")]).await;
    assert_eq!((plain.status, plain.headers["location"].as_str()), (308, "https://shop.test/cart"));
    assert_eq!(world.edge.visit("unknown.test", "/", &[]).await.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_that_is_off_uses_no_memory() {
    let world = World::new().await;
    assert_eq!(world.tunnel.state().await.unwrap(), TunnelState::Off);
    // Switching off what was never on is fine.
    world.tunnel.switch_off().await.unwrap();
    assert_eq!(world.left(), "");

    world.tunnel.switch_on(&token("one")).await.unwrap();
    world.wait_until_connected().await;
    assert_ne!(world.left(), "");
    world.tunnel.switch_off().await.unwrap();
    assert_eq!(world.tunnel.state().await.unwrap(), TunnelState::Off);
    assert_eq!(world.left(), "", "a container or a network is still there");

    world.tunnel.switch_on(&token("one")).await.unwrap();
    world.wait_until_connected().await;
    assert_eq!(world.edge.visit("shop.test", "/", &[]).await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_on_again_changes_only_what_is_different() {
    let world = World::new().await;
    let id = || docker(&["inspect", "-f", "{{.Id}}", &world.container()]);
    world.tunnel.switch_on(&token("one")).await.unwrap();
    let first = id();
    world.tunnel.switch_on(&token("one")).await.unwrap();
    assert_eq!(id(), first, "the tunnel was interrupted for nothing");

    // Somebody stopped it by hand.
    docker(&["stop", "-t", "0", &world.container()]);
    world.tunnel.switch_on(&token("one")).await.unwrap();
    world.wait_until_connected().await;

    world.tunnel.switch_on(&token("the second")).await.unwrap();
    world.wait_until_connected().await;
    assert!(world.edge.signed_in_with(b"the second"));

    // An update of Caddy makes a new container, which is not in the tunnel's network yet.
    docker(&["rm", "-f", &format!("{}-caddy", world.id)]);
    world.start_caddy();
    world.serve_sites().await;
    world.tunnel.switch_on(&token("the second")).await.unwrap();
    assert_eq!(world.edge.visit("shop.test", "/", &[]).await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tunnel_can_reach_nothing_but_caddy() {
    let world = World::new().await;
    world.tunnel.switch_on(&token("one")).await.unwrap();
    let inspect = |format: &str| docker(&["inspect", "-f", format, &world.container()]);
    assert_eq!(
        inspect("{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}"),
        world.container()
    );
    let members = docker(&[
        "network",
        "inspect",
        "-f",
        "{{range .Containers}}{{.Name}} {{end}}",
        &world.container(),
    ]);
    let mut members: Vec<_> = members.split_whitespace().collect();
    members.sort_unstable();
    let mut expected = [format!("{}-caddy", world.id), world.container()];
    expected.sort_unstable();
    assert_eq!(members, expected);

    assert_eq!(
        inspect(
            "{{.HostConfig.Privileged}} {{.HostConfig.ReadonlyRootfs}} {{.HostConfig.CapDrop}} \
             {{.HostConfig.SecurityOpt}} {{.HostConfig.Memory}} {{len .Mounts}} \
             {{.HostConfig.PortBindings}} {{.HostConfig.RestartPolicy.Name}}"
        ),
        "false true [ALL] [no-new-privileges] 268435456 0 map[] unless-stopped"
    );
    // Everybody on the server can see a program's arguments.
    assert!(!inspect("{{.Args}}").contains(token("one").expose()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_token_is_refused_before_anything_starts() {
    let world = World::new().await;
    for wrong in ["", "hunter2", "eyJhIjoieCJ9", "cloudflared tunnel run"] {
        let error = world.tunnel.switch_on(&wrong.to_owned().into()).await.unwrap_err();
        assert_eq!(error.code(), "invalid", "{wrong}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
    assert_eq!(world.left(), "");
    // Cloudflare's own page offers the token only inside a command.
    let command = format!("sudo cloudflared service install {}", token("one").expose());
    world.tunnel.switch_on(&command.into()).await.unwrap();
    world.wait_until_connected().await;
}
