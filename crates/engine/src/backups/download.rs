//! The data of a backup on its way to a person's computer.
//!
//! `web` has checked who asks, and cannot open a backup itself. The data is opened here while it is
//! sent, so it is never on this server's disk.

use std::{io, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};
use bytes::Bytes;
use futures_util::{TryStreamExt, stream};
use podnest_actions::areas::backups::{FILE_ENDING, is_own};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::services,
    kinds::{BackupState, ServiceKind},
    sea_orm::EntityTrait,
};
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use tokio_util::{io::ReaderStream, sync::CancellationToken};

use super::{Backups, BoxRead, plain, project};
use crate::{
    inspect::{Refusal, Room},
    monitoring::Hosts,
};

const PIECE: usize = 64 * 1024;
/// Each one keeps a connection to the place that holds the backup.
const MOST: usize = 6;
const MOST_OF_A_PLACE: usize = 3;
/// How long the other side may take nothing.
const PATIENCE: Duration = Duration::from_secs(120);

#[derive(Clone)]
struct Downloads {
    servers: Arc<dyn Hosts>,
    room: Room,
    stop: CancellationToken,
}

/// What `web` can ask for. Everything ends with `stop`.
pub fn routes(servers: Arc<dyn Hosts>, stop: CancellationToken) -> Router {
    let room = Room::new(MOST, MOST_OF_A_PLACE);
    Router::new().route("/backups/{id}/content", get(content)).with_state(Downloads {
        servers,
        room,
        stop,
    })
}

async fn content(
    State(downloads): State<Downloads>,
    Path(id): Path<String>,
) -> Result<Response, Refusal> {
    let starting = || Error::conflict("Podnest is still starting. Try again in a moment.");
    let engine = downloads.servers.engine().ok_or_else(starting)?;
    let backups = Backups::new(&engine);
    let row = backups.find(&id).await?;
    let room = downloads.room.take(&row.store_id)?;
    let (ending, data) = backups.for_people(&id).await?;
    let mut about = HeaderMap::new();
    about.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    if let Some(ending) = ending {
        about.insert(FILE_ENDING, HeaderValue::from_static(ending));
    }
    Ok((about, Body::from_stream(send(data, room, downloads.stop, PATIENCE))).into_response())
}

impl Backups<'_> {
    /// The data of a backup in the form that other programs know, and what its name ends with if only
    /// the backup itself tells. **Read it to the end:** only the last read tells whether it was whole.
    pub async fn for_people(&self, id: &str) -> Result<(Option<&'static str>, BoxRead)> {
        let row = self.find(id).await?;
        if row.state != BackupState::Done || is_own(&row) {
            return Err(Error::conflict("This backup cannot be downloaded."));
        }
        let data = self.read(id).await?;
        if row.part.is_some() {
            let (ending, data) = plain::plain(data).await?;
            return Ok((Some(ending), data));
        }
        let service = match &row.service_id {
            Some(id) => services::Entity::find_by_id(id).one(self.engine.cx.db.read()).await?,
            None => None,
        };
        match service {
            // Without Podnest's own first line it is a normal archive.
            Some(service) if service.kind != ServiceKind::Database => {
                Ok((None, project::files_in(data).await?))
            }
            _ => Ok((None, data)),
        }
    }
}

/// Reads ahead a little. Whatever goes wrong becomes an error at the end, never a normal end, so that
/// half a file cannot look like a whole one. The room is free again as soon as reading ends.
fn send(
    data: BoxRead,
    room: [OwnedSemaphorePermit; 2],
    stop: CancellationToken,
    patience: Duration,
) -> impl futures_util::Stream<Item = io::Result<Bytes>> + Send + use<> {
    let (to, from) = mpsc::channel(4);
    tokio::spawn(async move {
        let _room = room;
        let mut data = ReaderStream::with_capacity(data, PIECE);
        loop {
            let piece = tokio::select! {
                piece = data.try_next() => piece,
                () = stop.cancelled() => Err(io::Error::other("Podnest stops.")),
                () = to.closed() => return,
            };
            let (last, piece) = match piece {
                Ok(Some(piece)) => (false, Ok(Some(piece))),
                Ok(None) => (true, Ok(None)),
                Err(error) => {
                    tracing::warn!("a download of a backup broke off: {error}");
                    (true, Err(error))
                }
            };
            // If nobody takes it, the other end sees that the last piece is missing.
            if to.send_timeout(piece, patience).await.is_err() || last {
                return;
            }
        }
    });
    stream::unfold(Some(from), async |from| {
        let mut from = from?;
        match from.recv().await {
            Some(Ok(Some(piece))) => Some((Ok(piece), Some(from))),
            Some(Ok(None)) => None,
            Some(Err(error)) => Some((Err(error), None)),
            None => Some((Err(io::Error::other("The download took too long.")), None)),
        }
    })
}

#[cfg(test)]
mod tests {
    use futures_util::StreamExt;

    use super::*;

    fn sent(
        data: BoxRead,
        stop: &CancellationToken,
    ) -> (Room, impl futures_util::Stream<Item = io::Result<Bytes>> + Send + use<>) {
        let room = Room::new(1, 1);
        let taken = room.take("a").ok().unwrap();
        (room, send(data, taken, stop.clone(), Duration::from_millis(50)))
    }

    fn never() -> CancellationToken {
        CancellationToken::new()
    }

    async fn is_free(room: &Room) -> bool {
        for _ in 0..100 {
            if room.take("a").is_ok() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[tokio::test]
    async fn everything_arrives_and_then_the_room_is_free() {
        let data = vec![7; 10 * PIECE + 3];
        let (room, stream) = sent(Box::pin(io::Cursor::new(data.clone())), &never());
        let pieces: Vec<Bytes> = Box::pin(stream).try_collect().await.unwrap();
        assert_eq!(pieces.concat(), data);
        assert!(is_free(&room).await);
    }

    #[tokio::test]
    async fn a_file_that_breaks_off_never_ends_normally() {
        // Damaged at its end.
        let broken = tokio_util::io::StreamReader::new(stream::iter([
            Ok(Bytes::from_static(b"half")),
            Err(io::Error::other("damaged")),
        ]));
        let (_room, stream) = sent(Box::pin(broken), &never());
        assert!(Box::pin(stream).try_collect::<Vec<_>>().await.is_err());

        // engine stops.
        let stop = CancellationToken::new();
        let (_room, stream) = sent(Box::pin(tokio::io::repeat(1)), &stop);
        let mut stream = Box::pin(stream);
        assert!(stream.next().await.unwrap().is_ok());
        stop.cancel();
        assert!(stream.try_collect::<Vec<_>>().await.is_err());
    }

    #[tokio::test]
    async fn someone_who_takes_nothing_does_not_keep_the_room() {
        let (room, stream) = sent(Box::pin(tokio::io::repeat(1)), &never());
        assert!(is_free(&room).await);
        assert!(Box::pin(stream).try_collect::<Vec<_>>().await.is_err());

        let (room, stream) = sent(Box::pin(tokio::io::repeat(1)), &never());
        drop(stream);
        assert!(is_free(&room).await);
    }
}
