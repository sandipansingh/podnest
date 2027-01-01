//! Who may open the dashboard, with a real Caddy. `web` is not there, so whoever gets in sees 502.

mod world;

use podnest_actions::areas::{dashboard_addresses::SetDashboardAddresses, gate::SetLoginGate};
use world::{World, docker, run};

const HOST: &str = "podnest.test";

/// Asks from a container beside Caddy, which Caddy sees with its own address. It prints that one and
/// the status of each path, which is sent as it is.
const VISITOR: &str = r#"
import socket, ssl, sys
caddy, host, paths = sys.argv[1], sys.argv[2], sys.argv[3:]
context = ssl._create_unverified_context()
said = []
for path in paths:
    raw = socket.create_connection((caddy, 443))
    mine = raw.getsockname()[0]
    with context.wrap_socket(raw, server_hostname=host) as connection:
        ask = f"GET {path} HTTP/1.1\r\nHost: {host}\r\nX-Forwarded-For: 203.0.113.7\r\nConnection: close\r\n\r\n"
        connection.sendall(ask.encode())
        said.append(connection.recv(100).split()[1].decode())
print(mine, *said)
"#;

/// The visitor's address, and what each path answers.
fn visit(world: &World, paths: &[&str]) -> (String, Vec<u16>) {
    let network = world.caddy().replace("-caddy", "-base");
    let format = format!("{{{{(index .NetworkSettings.Networks \"{network}\").IPAddress}}}}");
    let caddy = docker(&["inspect", "-f", &format, &world.caddy()]);
    let mut args = vec!["run", "--rm", "--network", &network, "python:3.14-alpine", "python", "-c"];
    args.extend([VISITOR, &caddy, HOST]);
    args.extend(paths);
    let said = docker(&args);
    let mut said = said.split_whitespace();
    let mine = said.next().unwrap().to_owned();
    (mine, said.map(|status| status.parse().unwrap()).collect())
}

async fn allow(world: &World, all: &[&str]) {
    let allow = all.iter().map(|one| one.to_string()).collect();
    world.act(SetDashboardAddresses { allow, from: None }).await;
    world.finish().await;
}

#[test]
fn others_get_only_to_what_has_to_stay_open() {
    run(async {
        let mut world = World::new().await;
        world.has_dashboard();
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        world.engine.apply_routes("srv_local").await.unwrap();
        let closed = [
            "/",
            "/api/v1/me",
            "/api/v1/projects",
            "/api/v1/hooks/../projects",
            "/api/v1/hooks/..%2fprojects",
            "/api/v1/projects/%2e%2e/hooks/github",
            "//api/v1/projects",
            "/api/v1/projects?/api/v1/hooks/github",
        ];
        let open = [
            "/api/v1/hooks/github",
            "/api/v1/hooks/deploy/abc",
            "/api/v1/gate/start?ticket=a%20b",
            "/api/v1/system/health",
            "/api/v1/status/page_1",
            "/assets/index.js",
        ];
        // A company login and other accounts end at `/`, which leads on to the app.
        let sign_in =
            ["/sign-in?next=x", "/api/v1/sign-in", "/", "/api/v1/sign-in/with/gitlab/start"];
        let all = |paths: &[&str]| visit(&world, paths).1;
        assert_eq!(all(&closed), [502; 8], "everyone gets in at first");

        allow(&world, &["203.0.113.0/24"]).await;
        let (mine, answers) = visit(&world, &closed);
        assert_eq!(answers, [403; 8]);
        assert_eq!(all(&open), [502; 6]);
        assert_eq!(all(&sign_in), [403; 4]);
        assert_eq!(app.visit("/").await, (200, "hello".into()), "apps are as open as before");
        // Docker's gateway brings this test. Nobody knows who that is.
        assert_eq!(world.visit(HOST, "/").await.unwrap().0, 403);

        // The visitors of an app with a gate sign in at the dashboard.
        world.act(SetLoginGate { service_id: app.id.clone(), on: true }).await;
        world.finish().await;
        assert_eq!(all(&sign_in), [502; 4]);
        assert_eq!(all(&["/projects", "/api/v1/projects"]), [403; 2]);

        allow(&world, &["203.0.113.0/24", &mine]).await;
        assert_eq!(all(&["/projects", "/api/v1/projects"]), [502; 2]);
        allow(&world, &[]).await;
        assert_eq!(world.visit(HOST, "/").await.unwrap().0, 502);
    });
}
