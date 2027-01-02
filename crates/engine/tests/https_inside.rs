//! Apps that speak only HTTPS at their port, with a certificate that they made themselves. These
//! need Docker.

mod world;

use podnest_actions::areas::{
    compose::{CreateCompose, Stack, Web},
    deploys::CreateDeploy,
};
use podnest_db::{kinds::DeployState, testing::both};
use serde_json::json;
use world::{World, run};

/// Answers with the name that it was asked for in the handshake and in the request.
const APP: &str = r#"
import ssl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
asked = {}
class App(BaseHTTPRequestHandler):
    def do_GET(self):
        body = f"{asked.get(self.client_address)} {self.headers['Host'].split(':')[0]} {self.path}".encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
def name(connection, name, context): asked[connection.getpeername()] = name
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("/app/cert.pem", "/app/key.pem")
context.sni_callback = name
server = ThreadingHTTPServer(("", 8443), App)
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
"#;
const IMAGE: &str = "python:3.14-alpine";

/// The certificate and its key. Neither the name nor who signed it is right for visitors.
fn certificate() -> (String, String) {
    let made = rcgen::generate_simple_self_signed(["inside.invalid".to_owned()]).unwrap();
    (made.cert.pem(), made.signing_key.serialize_pem())
}

#[test]
fn an_app_that_speaks_only_https_answers_at_its_addresses() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        let (cert, key) = certificate();
        let dockerfile = format!(
            "FROM {IMAGE}\nCOPY . /app\nEXPOSE 8443\nCMD [\"python\", \"-u\", \"/app/app.py\"]\n"
        );
        app.push(&[
            ("Dockerfile", &dockerfile),
            ("app.py", APP),
            ("cert.pem", &cert),
            ("key.pem", &key),
        ]);
        app.set("health_timeout_seconds", json!(5)).await;
        assert_eq!(app.deploy().await.state, DeployState::Failed);

        app.set("health_timeout_seconds", json!(60)).await;
        app.set("https_inside", json!(true)).await;
        let deploy = app.deploy().await;
        let log = world.log(&deploy.id).await.join("\n");
        assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{log}", deploy.reason);
        let right = "shop.apps.test shop.apps.test /hello".to_owned();
        assert_eq!(app.visit("/hello").await, (200, right));
    }));
}

#[test]
fn so_does_a_page_of_a_compose_project() {
    run(async {
        let world = World::new().await;
        let (cert, key) = certificate();
        let file = format!(
            "services:\n  web:\n    image: {IMAGE}\n    init: true\n    command: python -u /app/app.py\n    \
             volumes: ['./app.py:/app/app.py', './cert.pem:/app/cert.pem', './key.pem:/app/key.pem']\n"
        );
        let mut stack = Stack::new(file);
        stack.web = vec![Web { https: true, ..Web::new("web", 8443) }];
        for (name, text) in [("app.py", APP), ("cert.pem", &cert), ("key.pem", &key)] {
            stack.files.insert(name.into(), text.into());
        }
        let id = world.act(CreateCompose::new(&world.environment, "shop", stack)).await.id;
        let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
        world.finish().await;
        let row = world.deploy(&deploy).await;
        let log = world.log(&deploy).await.join("\n");
        assert_eq!(row.state, DeployState::Ready, "{:?}\n{log}", row.reason);
        let right = "shop.apps.test shop.apps.test /hello".to_owned();
        assert_eq!(world.visit("shop.apps.test", "/hello").await.unwrap(), (200, right));
    });
}
