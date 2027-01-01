//! Asks `engine` about containers and volumes. It checks again that they belong to the service.

use std::{path::Path, time::Duration};

use axum::body::Body;
use form_urlencoded::Serializer;
use http_body_util::{BodyExt, Limited};
use hyper::{
    Request, Response,
    body::Incoming,
    client::conn::http1,
    header::{CONNECTION, HOST, UPGRADE},
    upgrade::Upgraded,
};
use hyper_util::rt::TokioIo;
use podnest_core::{Error, OrInternal, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::{net::UnixStream, time::timeout};

/// `engine` gives up on Docker after a minute.
const WAIT: Duration = Duration::from_secs(90);
/// A little more than `engine` gives a file.
const LONGEST_UPLOAD: Duration = Duration::from_secs(60 * 60);
const LARGEST_ANSWER: usize = 32 * 1024 * 1024;

/// An address in `engine`, for one server.
pub fn address(server_id: &str, what: &str, query: &[(&str, &str)]) -> Result<String> {
    if !server_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(Error::not_found("server"));
    }
    let query = Serializer::new(String::new()).extend_pairs(query).finish();
    Ok(format!("/inspect/{server_id}/{what}?{query}"))
}

pub async fn read<T: DeserializeOwned>(socket: &Path, address: &str) -> Result<T> {
    let work = async {
        let answer = open(socket, address).await?;
        let body = Limited::new(answer.into_body(), LARGEST_ANSWER).collect().await;
        let body = body.map_err(|error| anyhow::anyhow!(error))?.to_bytes();
        serde_json::from_slice(&body).internal()
    };
    timeout(WAIT, work).await.internal()?
}

/// The answer, whose content is still on its way.
pub async fn open(socket: &Path, address: &str) -> Result<Response<Incoming>> {
    let answer = send(socket, Request::get(address)).await?;
    if answer.status().is_success() { Ok(answer) } else { Err(refusal(answer).await) }
}

/// Passes a file on as it comes. `engine` ends it if the sender is silent for too long.
pub async fn send_file(socket: &Path, address: &str, body: Body) -> Result<()> {
    let answer = send_body(socket, Request::put(address), body, LONGEST_UPLOAD).await?;
    if answer.status().is_success() { Ok(()) } else { Err(refusal(answer).await) }
}

/// For a terminal, which goes both ways.
pub async fn connect(socket: &Path, address: &str) -> Result<Upgraded> {
    let ask = Request::get(address).header(CONNECTION, "upgrade").header(UPGRADE, "tcp");
    let mut answer = send(socket, ask).await?;
    if answer.status().as_u16() == 101 {
        hyper::upgrade::on(&mut answer).await.internal()
    } else {
        Err(refusal(answer).await)
    }
}

async fn send(socket: &Path, request: hyper::http::request::Builder) -> Result<Response<Incoming>> {
    send_body(socket, request, Body::empty(), WAIT).await
}

async fn send_body(
    socket: &Path,
    request: hyper::http::request::Builder,
    body: Body,
    longest: Duration,
) -> Result<Response<Incoming>> {
    let gone = |_| Error::conflict("The part of Podnest that runs apps does not answer.");
    let work = async {
        let stream = UnixStream::connect(socket).await.map_err(gone)?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.internal()?;
        tokio::spawn(connection.with_upgrades());
        let request = request.header(HOST, "engine").body(body).internal()?;
        sender.send_request(request).await.internal()
    };
    timeout(longest, work).await.internal()?
}

/// The same error that `engine` had. Its messages are written for people.
async fn refusal(answer: Response<Incoming>) -> Error {
    let status = answer.status().as_u16();
    let body = Limited::new(answer.into_body(), 64 * 1024).collect();
    let body = match timeout(Duration::from_secs(5), body).await {
        Ok(Ok(body)) => serde_json::from_slice(&body.to_bytes()).unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let error = &body["error"];
    let message = error["message"].as_str().unwrap_or_default();
    match status {
        400 => Error::invalid(error["field"].as_str().unwrap_or_default(), message),
        404 => {
            let what =
                message.strip_prefix("This ").and_then(|it| it.strip_suffix(" was not found."));
            Error::not_found(what.unwrap_or("address"))
        }
        409 => Error::conflict(message),
        429 => Error::conflict("Too many of these are open at once. Close some and try again."),
        _ => anyhow::anyhow!("engine answered {status}: {message}").into(),
    }
}
