//! Carries the bytes of a database connection between a WebSocket and `engine`.

use std::{path::Path, time::Duration};

use axum::{
    body::Body,
    extract::ws::{Message, WebSocket},
    http::{Request, header},
};
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Limited};
use hyper::{client::conn::http1, upgrade::Upgraded};
use hyper_util::rt::TokioIo;
use podnest_core::{Error, OrInternal, Result};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, split},
    net::UnixStream,
    sync::watch,
    time::{Instant, sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(15);
/// A computer that went to sleep says nothing at all, not even goodbye.
const ASK_EVERY: Duration = Duration::from_secs(30);
/// How often to check that the person or key may still use the database.
const CHECK_EVERY: Duration = Duration::from_secs(60);
const SILENT_FOR: Duration = Duration::from_secs(90);
/// Every message is held in memory until the database takes it.
pub const LARGEST_MESSAGE: usize = 1024 * 1024;

/// Asks `engine` for the connection. The error is written for the person who wants it.
pub async fn connect(socket: &Path, path: &str) -> Result<Upgraded> {
    let ask = async {
        let gone = |_| Error::conflict("The part of Podnest that runs databases does not answer.");
        let stream = UnixStream::connect(socket).await.map_err(gone)?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.internal()?;
        tokio::spawn(connection.with_upgrades());
        let request = Request::get(path)
            .header(header::HOST, "engine")
            .header(header::CONNECTION, "upgrade")
            .header(header::UPGRADE, "tcp")
            .body(Body::empty())
            .internal()?;
        let mut answer = sender.send_request(request).await.internal()?;
        let status = answer.status().as_u16();
        if status == 101 {
            return hyper::upgrade::on(&mut answer).await.internal();
        }
        let body = Limited::new(answer.into_body(), 64 * 1024).collect().await;
        let body = body.map_err(|error| anyhow::anyhow!(error))?.to_bytes();
        let body: Value = serde_json::from_slice(&body).internal()?;
        let message = body["error"]["message"].as_str().unwrap_or_default();
        Err(match status {
            404 => Error::not_found("database"),
            409 => Error::conflict(message),
            429 => Error::conflict("Too many connections are open. Close some and try again."),
            _ => anyhow::anyhow!("engine answered {status} for a tunnel: {message}").into(),
        })
    };
    timeout(WAIT, ask).await.internal()?
}

/// Until one side closes or goes silent, or `may_stay` says no. If that cannot be found out, it also
/// ends.
pub async fn carry<F>(socket: WebSocket, database: Upgraded, may_stay: impl Fn() -> F + Send)
where
    F: Future<Output = Result<bool>> + Send,
{
    let (mut to_person, mut from_person) = socket.split();
    let (mut from_database, mut to_database) = split(TokioIo::new(database));
    let (heard, last_heard) = watch::channel(Instant::now());

    // Both directions run side by side. Otherwise each could wait for the other forever.
    let up = async {
        while let Some(Ok(message)) = from_person.next().await {
            heard.send_replace(Instant::now());
            match message {
                Message::Binary(bytes) => {
                    if to_database.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Text(_) | Message::Close(_) => break,
            }
        }
    };
    let down = async {
        let mut buffer = vec![0; 16 * 1024];
        loop {
            let message = tokio::select! {
                read = from_database.read(&mut buffer) => match read {
                    Ok(0) | Err(_) => break,
                    Ok(count) => Message::Binary(buffer[..count].to_vec().into()),
                },
                () = sleep(ASK_EVERY) => {
                    if last_heard.borrow().elapsed() > SILENT_FOR {
                        break;
                    }
                    Message::Ping(Default::default())
                }
            };
            if to_person.send(message).await.is_err() {
                break;
            }
        }
    };
    let lost = async {
        loop {
            sleep(CHECK_EVERY).await;
            match may_stay().await {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    tracing::debug!("a tunnel is closed, because its rights are unknown: {error}");
                    break;
                }
            }
        }
    };
    tokio::select! {
        () = lost => {}
        () = up => {}
        () = down => {}
    }
    to_person.send(Message::Close(None)).await.ok();
}
