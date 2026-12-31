//! A terminal in a container, between a browser and `engine`.

use std::time::Duration;

use axum::{
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, header},
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use podnest_actions::{
    Access, Target,
    areas::{
        inspect::{OpenTerminal, on_server},
        services::Found,
    },
};
use podnest_core::{Error, Result as CoreResult};
use podnest_db::{
    entities::sessions,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, split},
    sync::watch,
    time::{Instant, sleep, timeout},
};
use utoipa::IntoParams;

use super::engine;
use crate::{ApiError, AppState, Caller, Query, answer};

/// A computer that went to sleep says nothing at all, not even goodbye.
const ASK_EVERY: Duration = Duration::from_secs(30);
const SILENT_FOR: Duration = Duration::from_secs(90);
/// How often to check that the person may still use it.
const CHECK_EVERY: Duration = Duration::from_secs(15);
const GOODBYE: Duration = Duration::from_secs(5);
const LARGEST_MESSAGE: usize = 1024 * 1024;
/// `engine` takes no larger ones.
const LARGEST_FRAME: usize = 64 * 1024;
const INPUT: u8 = 0;
const SIZE: u8 = 1;

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Wanted {
    /// The name of one of the service's containers
    container: String,
    /// 80 by default
    columns: Option<u16>,
    /// 24 by default
    rows: Option<u16>,
}

#[derive(Deserialize)]
struct Size {
    columns: u16,
    rows: u16,
}

/// A terminal in a container of a service, as a WebSocket
///
/// Only for signed-in people in the dashboard, not for keys and not for an AI. Send what is typed as
/// binary messages, and `{"columns": 80, "rows": 24}` as text when the size changes. The output comes
/// back as binary messages. If it cannot be opened, `{"error": "..."}` comes as text. That somebody
/// opened it is in the history, but not what they did.
#[utoipa::path(get, path = "/services/{id}/terminal", operation_id = "open_terminal",
    params(("id" = String, Path), Wanted),
    responses((status = 101, description = "Connected")))]
pub async fn open(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(wanted): Query<Wanted>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let found = Found::find_active(state.cx.db.read(), &id).await?;
    for (permission, target) in OpenTerminal::all_needs(state.cx.db.read(), &found).await? {
        caller.require(&permission, &target)?;
    }
    caller.person()?;
    if !is_own_page(&headers) {
        return Ok(other_page());
    }
    let upgrade = upgrade.map_err(|_| Error::invalid("", "This address needs a WebSocket."))?;

    let service = &found.service;
    let address = engine::address(
        &service.server_id,
        "terminal",
        &[
            ("container", &wanted.container),
            ("service_id", &id),
            ("environment_id", &service.environment_id),
            ("columns", &sized(wanted.columns, 80)),
            ("rows", &sized(wanted.rows, 24)),
        ],
    )?;
    let record = OpenTerminal { service_id: id.clone(), container: wanted.container };
    podnest_actions::run(&state.cx, &caller.actor, record).await?;
    Ok(start(upgrade, state, caller, Place::Service(id), address))
}

pub(super) fn other_page() -> Response {
    let message = "Only the dashboard can open a terminal, not another website.";
    answer::error(403, "forbidden", message, None)
}

/// Where a terminal is.
pub(super) enum Place {
    Service(String),
    Server(String),
}

impl Place {
    /// What it needs now. An error if it may not be open at all.
    async fn needs(&self, db: &impl ConnectionTrait) -> CoreResult<Vec<(String, Target)>> {
        match self {
            Self::Service(id) => {
                OpenTerminal::all_needs(db, &Found::find_active(db, id).await?).await
            }
            Self::Server(id) => {
                on_server::check(db, id).await?;
                on_server::all_needs(db, id).await
            }
        }
    }
}

/// Connects the browser with `engine`. A page cannot read why a WebSocket was refused, so it is
/// told inside.
pub(super) fn start(
    upgrade: WebSocketUpgrade,
    state: AppState,
    caller: Caller,
    place: Place,
    address: String,
) -> Response {
    upgrade.max_message_size(LARGEST_MESSAGE).on_upgrade(async move |socket| match engine::connect(
        &state.config.engine_socket,
        &address,
    )
    .await
    {
        Ok(shell) => carry(socket, shell, || may_stay(&state, &caller, &place)).await,
        Err(error) => {
            if matches!(error, Error::Internal(_)) {
                tracing::error!("a terminal did not open: {error}");
            }
            refuse(socket, json!({ "error": error.public_message() })).await;
        }
    })
}

pub(super) async fn refuse(mut socket: WebSocket, why: Value) {
    socket.send(Message::Text(why.to_string().into())).await.ok();
    socket.send(Message::Close(None)).await.ok();
}

pub(super) fn sized(size: Option<u16>, usual: u16) -> String {
    size.unwrap_or(usual).clamp(1, 1000).to_string()
}

/// A browser sends the session cookie also when another website on the same domain opens a
/// WebSocket, and those can be apps of other people. It always says which website it was.
pub(super) fn is_own_page(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let origin = text(header::ORIGIN).and_then(|origin| origin.split_once("://"));
    origin.is_some_and(|(_, host)| Some(host) == text(header::HOST))
}

/// Whether the person with an open terminal may still have it.
async fn may_stay(state: &AppState, caller: &Caller, place: &Place) -> CoreResult<bool> {
    let (db, now) = (state.cx.db.read(), state.cx.clock.now_ms());
    let session = sessions::Entity::find_by_id(caller.session_id.as_deref().unwrap_or_default())
        .filter(sessions::Column::ExpiresAt.gt(now))
        .one(db)
        .await?;
    let access = Access::load(db, &caller.actor, now).await?;
    let needs = place.needs(db).await?;
    let allowed = needs.iter().all(|(permission, target)| access.allows(permission, target));
    Ok(session.is_some() && access.is_active() && allowed)
}

/// Until one side closes or goes silent, or `may_stay` says no. If that cannot be found out, it
/// also ends.
async fn carry<F>(socket: WebSocket, shell: Upgraded, may_stay: impl Fn() -> F + Send)
where
    F: Future<Output = CoreResult<bool>> + Send,
{
    let (mut to_person, mut from_person) = socket.split();
    let (mut from_shell, mut to_shell) = split(TokioIo::new(shell));
    let (heard, last_heard) = watch::channel(Instant::now());

    // Both directions run side by side. Otherwise each could wait for the other forever.
    let up = async {
        while let Some(Ok(message)) = from_person.next().await {
            heard.send_replace(Instant::now());
            let sent = match message {
                Message::Binary(bytes) => send(&mut to_shell, INPUT, &bytes).await,
                Message::Text(text) => {
                    let Ok(Size { columns, rows }) = serde_json::from_str(&text) else { break };
                    let size = [columns.clamp(1, 1000), rows.clamp(1, 1000)];
                    send(&mut to_shell, SIZE, &size.map(u16::to_be_bytes).concat()).await
                }
                Message::Ping(_) | Message::Pong(_) => Ok(()),
                Message::Close(_) => break,
            };
            if sent.is_err() {
                break;
            }
        }
    };
    let down = async {
        let mut buffer = vec![0; 16 * 1024];
        loop {
            let message = tokio::select! {
                read = from_shell.read(&mut buffer) => match read {
                    Ok(0) | Err(_) => break,
                    Ok(count) => Message::Binary(buffer[..count].to_vec().into()),
                },
                () = sleep(ASK_EVERY) => Message::Ping(Default::default()),
            };
            if last_heard.borrow().elapsed() > SILENT_FOR || to_person.send(message).await.is_err()
            {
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
                    tracing::debug!("a terminal is closed, its rights are unknown: {error}");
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
    // Whoever stopped reading must not keep the shell open by that.
    timeout(GOODBYE, to_person.send(Message::Close(None))).await.ok();
}

async fn send(to: &mut (impl AsyncWrite + Unpin), kind: u8, bytes: &[u8]) -> std::io::Result<()> {
    for part in bytes.chunks(LARGEST_FRAME) {
        to.write_u8(kind).await?;
        to.write_u32(part.len().try_into().unwrap_or(u32::MAX)).await?;
        to.write_all(part).await?;
    }
    to.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_dashboard_itself_may_open_one() {
        let headers = |origin: Option<&str>| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, "podnest.example.com".parse().unwrap());
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            headers
        };
        assert!(is_own_page(&headers(Some("https://podnest.example.com"))));
        for other in [
            None,
            Some("null"),
            Some("https://shop.example.com"),
            Some("https://podnest.example.com.evil.com"),
            Some("https://podnest.example.com:444"),
            Some("https://"),
        ] {
            assert!(!is_own_page(&headers(other)), "{other:?}");
        }
        assert!(!is_own_page(&HeaderMap::new()));
    }

    #[tokio::test]
    async fn large_input_is_split() {
        let mut out = Vec::new();
        send(&mut out, INPUT, &vec![7; LARGEST_FRAME + 1]).await.unwrap();
        assert_eq!(out.len(), LARGEST_FRAME + 1 + 2 * 5);
        assert_eq!(out[..5], [0, 0, 1, 0, 0]);
        assert_eq!(out[LARGEST_FRAME + 5..], [0, 0, 0, 0, 1, 7]);
    }
}
