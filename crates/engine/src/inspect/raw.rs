//! Starts terminals without the library, which holds back what they write until the end of a line.

use std::{path::Path, time::Duration};

use anyhow::anyhow;
use axum::body::Body;
use hyper::{
    Method, Request, Response,
    body::Incoming,
    client::conn::http1,
    header::{CONNECTION, CONTENT_TYPE, HOST, UPGRADE},
    upgrade::Upgraded,
};
use hyper_util::rt::TokioIo;
use podnest_core::{OrInternal, Result};
use tokio::{net::UnixStream, time::timeout};

const WAIT: Duration = Duration::from_secs(60);

async fn send(socket: &Path, request: Request<Body>) -> Result<Response<Incoming>> {
    let stream = UnixStream::connect(socket).await?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.internal()?;
    tokio::spawn(connection.with_upgrades());
    sender.send_request(request).await.internal()
}

/// Starts a prepared command that has a terminal, and returns its input and output as they are.
pub async fn start_terminal(
    socket: &Path,
    exec_id: &str,
    (columns, rows): (u16, u16),
) -> Result<Upgraded> {
    let start = serde_json::json!({ "Detach": false, "Tty": true, "ConsoleSize": [rows, columns] });
    connect(socket, format!("/exec/{exec_id}/start"), start.to_string()).await
}

/// The input and output of a whole container that has a terminal, which may not have started yet.
pub async fn attach(socket: &Path, container: &str) -> Result<Upgraded> {
    let what = "stream=1&stdin=1&stdout=1&stderr=1";
    connect(socket, format!("/containers/{container}/attach?{what}"), String::new()).await
}

async fn connect(socket: &Path, path: String, body: String) -> Result<Upgraded> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(HOST, "docker")
        .header(CONTENT_TYPE, "application/json")
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "tcp")
        .body(Body::from(body))
        .internal()?;
    let work = async {
        let mut answer = send(socket, request).await?;
        if answer.status().as_u16() != 101 {
            return Err(anyhow!("Docker answered {} for a terminal", answer.status()).into());
        }
        hyper::upgrade::on(&mut answer).await.internal()
    };
    timeout(WAIT, work).await.internal()?
}
