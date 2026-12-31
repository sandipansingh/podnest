//! Requests to Docker that the library cannot make: it holds back what a terminal writes until the
//! end of a line, and does not know how older versions tell the size of a volume.

use std::{path::Path, time::Duration};

use anyhow::anyhow;
use axum::body::Body;
use http_body_util::{BodyExt, Limited};
use hyper::{
    Method, Request, Response,
    body::Incoming,
    client::conn::http1,
    header::{CONNECTION, CONTENT_TYPE, HOST, UPGRADE},
    upgrade::Upgraded,
};
use hyper_util::rt::TokioIo;
use podnest_core::{OrInternal, Result};
use serde_json::Value;
use tokio::{net::UnixStream, time::timeout};

/// Docker adds up the size of every file.
const WAIT: Duration = Duration::from_secs(60);
const LARGEST_ANSWER: usize = 32 * 1024 * 1024;

async fn send(socket: &Path, request: Request<Body>) -> Result<Response<Incoming>> {
    let stream = UnixStream::connect(socket).await?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.internal()?;
    tokio::spawn(connection.with_upgrades());
    sender.send_request(request).await.internal()
}

pub async fn get(socket: &Path, path: &str) -> Result<Value> {
    let request = Request::get(path).header(HOST, "docker").body(Body::empty()).internal()?;
    let work = async {
        let answer = send(socket, request).await?;
        let status = answer.status();
        let body = Limited::new(answer.into_body(), LARGEST_ANSWER).collect().await;
        let body = body.map_err(|error| anyhow!(error))?.to_bytes();
        if !status.is_success() {
            return Err(anyhow!("Docker answered {status} for {path}").into());
        }
        serde_json::from_slice(&body).internal()
    };
    timeout(WAIT, work).await.internal()?
}

/// Starts a prepared command that has a terminal, and returns its input and output as they are.
pub async fn start_terminal(
    socket: &Path,
    exec_id: &str,
    (columns, rows): (u16, u16),
) -> Result<Upgraded> {
    let start = serde_json::json!({ "Detach": false, "Tty": true, "ConsoleSize": [rows, columns] });
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/exec/{exec_id}/start"))
        .header(HOST, "docker")
        .header(CONTENT_TYPE, "application/json")
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "tcp")
        .body(Body::from(start.to_string()))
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
