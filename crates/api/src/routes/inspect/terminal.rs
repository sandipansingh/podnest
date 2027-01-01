//! A terminal in a container, between a browser and `engine`.

use std::{future::pending, io, time::Duration};

use axum::{
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket, close_code, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, header},
    response::Response,
};
use bytes::{BufMut, BytesMut};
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
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf, split},
    sync::watch,
    time::{Instant, sleep, sleep_until, timeout},
};
use utoipa::IntoParams;

use super::{
    engine,
    kept::{self, History, Joining, Kept, Key},
};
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
/// After signing out, a terminal without a page ends within this time.
const SIGNED_OUT_WITHIN: Duration = Duration::from_secs(2);
/// The page closes with this code if the person wants the terminal to end.
const CLOSED_BY_PERSON: u16 = 4000;
const ENDED: &str = "This terminal has ended. One is kept for 2 minutes after you leave its page.";
const TAKEN: &str = "This terminal was opened on another page.";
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
    /// A name of 16 to 64 random letters and digits, to keep the terminal for 2 minutes when the
    /// connection is lost
    keep: Option<String>,
    /// Join the kept terminal with this name again, instead of opening a new one
    #[serde(default)]
    join: bool,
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
///
/// With `keep`, a terminal in which something was typed goes on for 2 minutes after the connection is
/// lost. Only the same person in the same browser session can join it again, with the same `keep` and
/// `join=true`. Then `{"history": true}` comes as text, and the next binary message is what was shown
/// last. Close with the code 4000 to end it at once. There is room for 5 such terminals per person and
/// 8 per team.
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
    let size = (sized(wanted.columns, 80), sized(wanted.rows, 24));
    let session_id = caller.session_id.clone().unwrap_or_default();
    let key = wanted.keep.map(|name| Key::new(session_id, id.clone(), name)).transpose()?;
    if wanted.join {
        let key = key.ok_or_else(|| Error::invalid("keep", "Say which terminal to join."))?;
        return Ok(upgrade.max_message_size(LARGEST_MESSAGE).on_upgrade(async move |socket| {
            if let Some(socket) = kept::join(&key, Joining { socket, size }) {
                refuse(socket.socket, json!({ "error": ENDED, "code": "ended" })).await;
            }
        }));
    }
    let kept = key.map(|key| Kept::new(key, &caller.actor.id, &found.target().team_id));
    let kept = kept.transpose()?;
    let address = engine::address(
        &service.server_id,
        "terminal",
        &[
            ("container", &wanted.container),
            ("service_id", &id),
            ("environment_id", &service.environment_id),
            ("columns", &size.0.to_string()),
            ("rows", &size.1.to_string()),
        ],
    )?;
    let record = OpenTerminal { service_id: id.clone(), container: wanted.container };
    podnest_actions::run(&state.cx, &caller.actor, record).await?;
    Ok(start(upgrade, Rights { state, caller, place: Place::Service(id) }, address, kept))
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

/// Who has a terminal, and where.
pub(super) struct Rights {
    pub state: AppState,
    pub caller: Caller,
    pub place: Place,
}

impl Rights {
    async fn is_signed_in(&self) -> CoreResult<bool> {
        let (db, now) = (self.state.cx.db.read(), self.state.cx.clock.now_ms());
        let id = self.caller.session_id.as_deref().unwrap_or_default();
        let session = sessions::Entity::find_by_id(id)
            .filter(sessions::Column::ExpiresAt.gt(now))
            .one(db)
            .await?;
        Ok(session.is_some())
    }

    /// Whether the person with an open terminal may still have it.
    async fn hold(&self) -> CoreResult<bool> {
        let (db, now) = (self.state.cx.db.read(), self.state.cx.clock.now_ms());
        let access = Access::load(db, &self.caller.actor, now).await?;
        let needs = self.place.needs(db).await?;
        let allowed = needs.iter().all(|(permission, target)| access.allows(permission, target));
        Ok(self.is_signed_in().await? && access.is_active() && allowed)
    }
}

/// Connects the browser with `engine`. A page cannot read why a WebSocket was refused, so it is
/// told inside.
pub(super) fn start(
    upgrade: WebSocketUpgrade,
    rights: Rights,
    address: String,
    kept: Option<Kept>,
) -> Response {
    upgrade.max_message_size(LARGEST_MESSAGE).on_upgrade(async move |socket| match engine::connect(
        &rights.state.config.engine_socket,
        &address,
    )
    .await
    {
        Ok(shell) => carry(socket, shell, &rights, kept).await,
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

pub(super) fn sized(size: Option<u16>, usual: u16) -> u16 {
    size.unwrap_or(usual).clamp(1, 1000)
}

/// A browser sends the session cookie also when another website on the same domain opens a
/// WebSocket, and those can be apps of other people. It always says which website it was.
pub(super) fn is_own_page(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let origin = text(header::ORIGIN).and_then(|origin| origin.split_once("://"));
    origin.is_some_and(|(_, host)| Some(host) == text(header::HOST))
}

/// Why a page and its terminal part.
enum Parted {
    /// The page is gone, wanted or not.
    Left,
    /// The shell or the right to it is gone, or the person closed it.
    Ended,
    /// The same person has it on a newer page.
    Taken(Box<Joining>),
}

fn taken_by(page: Joining) -> Parted {
    Parted::Taken(Box::new(page))
}

/// The way to the shell, which outlives a page.
struct Shell {
    from: ReadHalf<TokioIo<Upgraded>>,
    to: WriteHalf<TokioIo<Upgraded>>,
    /// Frames on their way. They must never be cut off in the middle, or the next ones make no sense.
    waiting: BytesMut,
    /// Without somebody who types, nothing can run in it that is worth keeping.
    typed: bool,
    history: History,
    next_check: Instant,
}

/// Until the shell ends, or the person has left and does not come back. It also ends when `rights`
/// do not hold any more, or if that cannot be found out.
async fn carry(socket: WebSocket, shell: Upgraded, rights: &Rights, mut kept: Option<Kept>) {
    let (from, to) = split(TokioIo::new(shell));
    let mut shell = Shell {
        from,
        to,
        waiting: BytesMut::new(),
        typed: false,
        history: History::default(),
        next_check: Instant::now() + CHECK_EVERY,
    };
    let mut page = Some((socket, false));
    loop {
        let parted = match page.take() {
            Some((socket, again)) => {
                with_page(socket, again, &mut shell, rights, kept.as_mut()).await
            }
            None => {
                let Some(kept) = kept.as_mut().filter(|kept| shell.typed && kept.leave()) else {
                    return;
                };
                alone(&mut shell, rights, kept).await
            }
        };
        match parted {
            Parted::Left => {}
            Parted::Ended => return,
            Parted::Taken(joining) => {
                let Joining { socket, size: (columns, rows) } = *joining;
                // Full-screen programs only draw everything again when the size changes.
                for rows in [rows.saturating_sub(1).max(1), rows] {
                    frame(&mut shell.waiting, SIZE, &size(columns, rows));
                }
                page = Some((socket, true));
            }
        }
    }
}

/// While a page shows the terminal. Both sides can go silent.
async fn with_page(
    socket: WebSocket,
    again: bool,
    shell: &mut Shell,
    rights: &Rights,
    mut kept: Option<&mut Kept>,
) -> Parted {
    let (mut to_person, mut from_person) = socket.split();
    let (heard, last_heard) = watch::channel(Instant::now());
    let Shell { from, to, waiting, typed, history, next_check } = shell;
    let is_kept = kept.is_some();

    // Both directions run side by side. Otherwise each could wait for the other forever.
    let up = async {
        loop {
            if pass_on(to, waiting).await.is_err() {
                return Parted::Ended;
            }
            let Some(Ok(message)) = from_person.next().await else { return Parted::Left };
            heard.send_replace(Instant::now());
            match message {
                Message::Binary(bytes) => {
                    *typed |= !bytes.is_empty();
                    frame(waiting, INPUT, &bytes);
                }
                Message::Text(text) => {
                    let Ok(Size { columns, rows }) = serde_json::from_str(&text) else {
                        return Parted::Ended;
                    };
                    let (columns, rows) = (columns.clamp(1, 1000), rows.clamp(1, 1000));
                    frame(waiting, SIZE, &size(columns, rows));
                }
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Close(Some(CloseFrame { code: CLOSED_BY_PERSON, .. })) => {
                    return Parted::Ended;
                }
                Message::Close(_) => return Parted::Left,
            }
        }
    };
    let down = async {
        let mut messages = Vec::new();
        if again {
            messages.push(Message::Text(json!({ "history": true }).to_string().into()));
            messages.push(Message::Binary(history.shown().into()));
        }
        let mut buffer = vec![0; 16 * 1024];
        loop {
            for message in messages.drain(..) {
                let sent = timeout(SILENT_FOR, to_person.send(message)).await;
                if !matches!(sent, Ok(Ok(()))) {
                    return Parted::Left;
                }
            }
            messages.push(tokio::select! {
                read = from.read(&mut buffer) => match read {
                    Ok(0) | Err(_) => return Parted::Ended,
                    Ok(count) => {
                        if is_kept {
                            history.add(&buffer[..count]);
                        }
                        Message::Binary(buffer[..count].to_vec().into())
                    }
                },
                () = sleep(ASK_EVERY) => Message::Ping(Default::default()),
            });
            if last_heard.borrow().elapsed() > SILENT_FOR {
                return Parted::Left;
            }
        }
    };
    let taken = async {
        match kept.as_mut() {
            Some(kept) => kept.joins.recv().await.map_or(Parted::Ended, taken_by),
            None => pending().await,
        }
    };
    let parted = tokio::select! {
        () = until_lost(rights, next_check) => Parted::Ended,
        parted = taken => parted,
        parted = up => parted,
        parted = down => parted,
    };
    // Whoever stopped reading must not keep the shell open by that, or let a newer page wait.
    let taken = matches!(parted, Parted::Taken(_));
    tokio::spawn(timeout(GOODBYE, async move {
        if taken {
            let why = json!({ "error": TAKEN, "code": "taken" }).to_string();
            to_person.send(Message::Text(why.into())).await?;
        }
        let frame = CloseFrame { code: close_code::NORMAL, reason: "".into() };
        to_person.send(Message::Close(Some(frame))).await
    }));
    parted
}

/// While no page shows the terminal. What runs in it goes on.
async fn alone(shell: &mut Shell, rights: &Rights, kept: &mut Kept) -> Parted {
    let Shell { from, to, waiting, history, next_check, .. } = shell;
    let up = async {
        if pass_on(to, waiting).await.is_ok() {
            pending::<()>().await;
        }
    };
    let down = async {
        let mut buffer = vec![0; 16 * 1024];
        while let Ok(count @ 1..) = from.read(&mut buffer).await {
            history.add(&buffer[..count]);
            // Nobody reads it, so a program that never stops talking gets no whole core.
            sleep(Duration::from_millis(5)).await;
        }
    };
    let signed_out = async {
        loop {
            sleep(SIGNED_OUT_WITHIN).await;
            if !matches!(rights.is_signed_in().await, Ok(true)) {
                break;
            }
        }
    };
    let Kept { joins, no_room, .. } = kept;
    tokio::select! {
        joined = joins.recv() => joined.map_or(Parted::Ended, taken_by),
        () = sleep(kept::KEPT_FOR) => Parted::Ended,
        () = no_room.notified() => Parted::Ended,
        () = until_lost(rights, next_check) => Parted::Ended,
        () = signed_out => Parted::Ended,
        () = up => Parted::Ended,
        () = down => Parted::Ended,
    }
}

/// Goes on where it was, so that nobody gets around a check by coming and going.
async fn until_lost(rights: &Rights, next_check: &mut Instant) {
    loop {
        sleep_until(*next_check).await;
        match rights.hold().await {
            Ok(true) => *next_check = Instant::now() + CHECK_EVERY,
            Ok(false) => break,
            Err(error) => {
                tracing::debug!("a terminal is closed, its rights are unknown: {error}");
                break;
            }
        }
    }
}

fn size(columns: u16, rows: u16) -> Vec<u8> {
    [columns, rows].map(u16::to_be_bytes).concat()
}

fn frame(to: &mut BytesMut, kind: u8, bytes: &[u8]) {
    for part in bytes.chunks(LARGEST_FRAME) {
        to.put_u8(kind);
        to.put_u32(part.len().try_into().unwrap_or(u32::MAX));
        to.put_slice(part);
    }
}

/// Whatever stops this, `waiting` holds exactly what is not sent yet.
async fn pass_on(to: &mut (impl AsyncWrite + Unpin), waiting: &mut BytesMut) -> io::Result<()> {
    while !waiting.is_empty() {
        to.write_buf(waiting).await?;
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

    #[test]
    fn large_input_is_split() {
        let mut out = BytesMut::new();
        frame(&mut out, INPUT, &vec![7; LARGEST_FRAME + 1]);
        assert_eq!(out.len(), LARGEST_FRAME + 1 + 2 * 5);
        assert_eq!(out[..5], [0, 0, 1, 0, 0]);
        assert_eq!(out[LARGEST_FRAME + 5..], [0, 0, 0, 0, 1, 7]);
    }

    #[tokio::test]
    async fn a_frame_that_is_interrupted_goes_on_where_it_was() {
        let (mut from, mut to) = tokio::io::duplex(8);
        let mut waiting = BytesMut::new();
        frame(&mut waiting, INPUT, b"0123456789");
        let mut got = vec![0; 15];
        let half = timeout(Duration::from_millis(20), pass_on(&mut to, &mut waiting)).await;
        assert!(half.is_err());
        let (sent, read) = tokio::join!(pass_on(&mut to, &mut waiting), from.read_exact(&mut got));
        assert!(sent.is_ok() && read.is_ok());
        assert_eq!(got, b"\0\0\0\0\x0a0123456789");
    }
}
