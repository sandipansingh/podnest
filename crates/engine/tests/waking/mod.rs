//! What tests of sleeping apps share: the real API behind the name that Caddy knows, which wakes them.
#![allow(dead_code)]

use std::{net::SocketAddr, process::Command, time::Duration};

use podnest_api::EngineClient;
use podnest_core::Config;
use podnest_engine::work::Every;
use reqwest::Response;
use tokio::time::sleep;

use crate::world::{World, docker};

/// Takes the place of the container `podnest-web` and passes everything on to this test.
const WEB: &str = r#"
import socket, sys, threading
def copy(a, b):
    try:
        while data := a.recv(65536): b.sendall(data)
        b.shutdown(socket.SHUT_WR)
    except OSError: pass
server = socket.create_server(("0.0.0.0", 3000))
while True:
    a, _ = server.accept()
    b = socket.create_connection(("host.docker.internal", int(sys.argv[1])))
    for pair in ((a, b), (b, a)): threading.Thread(target=copy, args=pair, daemon=True).start()
"#;

/// The real API behind the name that Caddy knows. Gone with this value.
pub struct Web(String);

impl Web {
    pub async fn start(world: &World) -> Self {
        let engine = EngineClient::new(world.engine.config.engine_socket.clone());
        // The gate sends visitors there to sign in.
        let dashboard_domain = Some("podnest.test".to_owned());
        let config = Config { dashboard_domain, ..world.engine.config.clone() };
        let (router, _) = podnest_api::app(world.cx.clone(), engine, &config);
        let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let router = router.into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, router).await });
        let name = world.caddy().replace("-caddy", "-web");
        let network = world.caddy().replace("-caddy", "-base");
        docker(
            &[
                &["run", "-d", "--name", &name, "--network", &network][..],
                &["--network-alias", "podnest-web.podnest"],
                &["--add-host", "host.docker.internal:host-gateway"],
                &["python:3.14-alpine", "python", "-c", WEB, &port],
            ]
            .concat(),
        );
        Self(name)
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-f", "-v", &self.0]).output().ok();
    }
}

pub async fn every(world: &World, name: &str) {
    let every = inventory::iter::<Every>.into_iter().find(|every| every.name == name).unwrap();
    (every.run)(world.engine.clone()).await.unwrap();
}

/// Sends a request while engine works, as it always does outside of tests.
pub async fn send(world: &World, request: reqwest::RequestBuilder) -> Response {
    let work = async {
        loop {
            world.work.look().await.unwrap();
            sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        answer = request.timeout(Duration::from_secs(60)).send() => answer.unwrap(),
        () = work => unreachable!(),
    }
}
