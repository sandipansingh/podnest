//! Files of volumes take less room in a backup: each piece of the archive is made smaller, if that
//! helps. Two at once, because one core alone may be slower than the place for backups, and the app
//! is offline meanwhile. Pictures, films and archives stay as they are, because trying costs time.
//!
//! ```text
//! 0 or 1, length, piece          0: as it is, 1: deflate. The length is 4 bytes, the first is the highest
//! …
//! ```
//!
//! It has no checksum and no mark for its end, because `seal` already finds out whether something is
//! changed or missing.

use std::io::{Error, ErrorKind, Read, Result, Write};

use bytes::Bytes;
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use futures_util::{Stream, TryStreamExt, stream};
use tokio::{io::AsyncReadExt, sync::mpsc, task::spawn_blocking};
use tokio_util::io::StreamReader;

use super::BoxRead;

/// What is made smaller at once. The memory that a backup needs is a few times this.
const PIECE: usize = 1024 * 1024;
const AT_ONCE: usize = 2;
/// Parts of a piece that tell whether the rest is worth the time.
const LOOKS: usize = 4;
const LOOK: usize = 4 * 1024;
const PLAIN: u8 = 0;
const DEFLATE: u8 = 1;
const HEAD: usize = 5;

/// If `data` breaks off with an error, so does the result.
pub(super) fn pack(data: BoxRead) -> BoxRead {
    let pieces = stream::try_unfold(data, async |mut data| {
        // With room for the head, so that a piece that stays as it is is never copied.
        let mut piece = Vec::with_capacity(HEAD + PIECE);
        piece.resize(HEAD, 0);
        (&mut data).take(PIECE as u64).read_to_end(&mut piece).await?;
        Ok((piece.len() > HEAD).then_some((piece, data)))
    });
    let packed = pieces
        .map_ok(async |piece| spawn_blocking(|| pack_piece(piece)).await.map_err(Error::other)?)
        .try_buffered(AT_ONCE);
    Box::pin(StreamReader::new(Box::pin(ahead(packed))))
}

/// Goes on with the next piece while somebody works with the last one. It lets go of the data soon
/// after nobody wants it any more.
fn ahead(
    pieces: impl Stream<Item = Result<Bytes>> + Send + 'static,
) -> impl Stream<Item = Result<Bytes>> + Send {
    let (to, from) = mpsc::channel(1);
    tokio::spawn(async move {
        let mut pieces = Box::pin(pieces);
        loop {
            let piece = tokio::select! {
                piece = pieces.try_next() => piece,
                () = to.closed() => return,
            };
            let last = !matches!(piece, Ok(Some(_)));
            if to.send(piece).await.is_err() || last {
                return;
            }
        }
    });
    stream::try_unfold(from, async |mut from| match from.recv().await {
        Some(piece) => Ok(piece?.map(|piece| (piece, from))),
        // Never like an end, or half a file would look like a whole one.
        None => Err(Error::other("The files could not be read to their end.")),
    })
}

/// Both begin with room for the head.
fn pack_piece(mut piece: Vec<u8>) -> Result<Bytes> {
    let mut kind = PLAIN;
    if let Some(body) = smaller(&piece[HEAD..])? {
        (kind, piece) = (DEFLATE, body);
    }
    let length = u32::try_from(piece.len() - HEAD).map_err(Error::other)?;
    piece[0] = kind;
    piece[1..HEAD].copy_from_slice(&length.to_be_bytes());
    Ok(piece.into())
}

/// With room for the head. Nothing if it is not worth it.
fn smaller(piece: &[u8]) -> Result<Option<Vec<u8>>> {
    let helps = |before: usize, after: usize| after < before / 20 * 19;
    if piece.len() > LOOKS * LOOK {
        let parts = piece.chunks(piece.len().div_ceil(LOOKS));
        let some =
            parts.flat_map(|part| &part[..part.len().min(LOOK)]).copied().collect::<Vec<_>>();
        if !helps(some.len(), deflate(&some)?.len() - HEAD) {
            return Ok(None);
        }
    }
    let after = deflate(piece)?;
    Ok(helps(piece.len(), after.len() - HEAD).then_some(after))
}

fn deflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut room = Vec::with_capacity(HEAD + data.len() / 2);
    room.resize(HEAD, 0);
    let mut to = DeflateEncoder::new(room, Compression::fast());
    to.write_all(data)?;
    to.finish()
}

/// The archive again. What is wrong in it is an error of the kind `InvalidData`. Also two pieces at
/// once, because the app is offline while its files are put back.
pub(super) fn unpack(data: BoxRead) -> BoxRead {
    let pieces = stream::try_unfold(data, async |mut data| {
        let mut head = Vec::with_capacity(HEAD);
        (&mut data).take(HEAD as u64).read_to_end(&mut head).await?;
        let &[kind, a, b, c, d] = &head[..] else {
            return if head.is_empty() { Ok(None) } else { Err(wrong()) };
        };
        let length = u32::from_be_bytes([a, b, c, d]) as usize;
        if length > PIECE {
            return Err(wrong());
        }
        let mut body = vec![0; length];
        data.read_exact(&mut body).await?;
        Ok(Some(((kind, body), data)))
    });
    let unpacked = pieces
        .map_ok(async |(kind, body)| match kind {
            PLAIN => Ok(body.into()),
            DEFLATE => spawn_blocking(move || inflate(&body).map(Bytes::from))
                .await
                .map_err(Error::other)?,
            _ => Err(wrong()),
        })
        .try_buffered(AT_ONCE);
    Box::pin(StreamReader::new(Box::pin(ahead(unpacked))))
}

fn inflate(body: &[u8]) -> Result<Vec<u8>> {
    let mut piece = Vec::with_capacity(PIECE);
    DeflateDecoder::new(body)
        .take(PIECE as u64 + 1)
        .read_to_end(&mut piece)
        .map_err(|_| wrong())?;
    if piece.len() > PIECE { Err(wrong()) } else { Ok(piece) }
}

fn wrong() -> Error {
    Error::new(ErrorKind::InvalidData, "The files in this backup are damaged.")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use aes_gcm::{
        Aes256Gcm,
        aead::{Generate, Key},
    };

    use tokio::io::AsyncWriteExt;

    use super::*;

    fn from(data: Vec<u8>) -> BoxRead {
        Box::pin(std::io::Cursor::new(data))
    }

    async fn all(mut data: BoxRead) -> Result<Vec<u8>> {
        let mut all = Vec::new();
        data.read_to_end(&mut all).await?;
        Ok(all)
    }

    /// Nothing makes it smaller.
    fn noise(length: usize) -> Vec<u8> {
        let mut noise = Vec::new();
        while noise.len() < length {
            noise.extend_from_slice(&Key::<Aes256Gcm>::generate());
        }
        noise.truncate(length);
        noise
    }

    #[tokio::test]
    async fn everything_comes_back_as_it_was() {
        let text = |length| b"a line of a log file\n".repeat(length / 21 + 1)[..length].to_vec();
        for length in [0, 1, 4, 5, LOOKS * LOOK, PIECE - 1, PIECE, PIECE + 1, 5 * PIECE + 7] {
            for (name, data) in [("text", text(length)), ("noise", noise(length))] {
                let packed = all(pack(from(data.clone()))).await.unwrap();
                assert!(packed.len() <= length + HEAD * length.div_ceil(PIECE), "{name} {length}");
                if name == "text" && length > 100 {
                    assert!(packed.len() < length / 5, "{length} became {}", packed.len());
                }
                assert!(all(unpack(from(packed))).await.unwrap() == data, "{name} {length}");
            }
        }
        let mixed = [text(PIECE), noise(2 * PIECE), text(3 * PIECE), noise(9)].concat();
        let packed = all(pack(from(mixed.clone()))).await.unwrap();
        assert!(packed.len() < 3 * PIECE);
        assert!(all(unpack(from(packed))).await.unwrap() == mixed);
    }

    #[tokio::test]
    async fn an_error_of_the_data_is_passed_on() {
        let broken = stream::iter([Ok(Bytes::from(noise(PIECE + 3))), Err(Error::other("gone"))]);
        let data: BoxRead = Box::pin(StreamReader::new(broken));
        assert_eq!(all(pack(data)).await.unwrap_err().to_string(), "gone");
    }

    #[tokio::test]
    async fn the_data_is_let_go_when_nobody_reads_on() {
        let (ours, theirs) = tokio::io::duplex(64);
        let mut packed = pack(Box::pin(theirs));
        let mut ours = Box::pin(ours);
        // It waits for more.
        let first = tokio::time::timeout(Duration::from_millis(50), packed.read_u8()).await;
        assert!(first.is_err());
        drop(packed);
        let gone = async { while ours.write_all(b"more").await.is_ok() {} };
        tokio::time::timeout(Duration::from_secs(5), gone).await.expect("nobody holds it");
    }

    #[tokio::test]
    async fn what_is_damaged_is_refused() {
        let good = all(pack(from(b"words ".repeat(50_000)))).await.unwrap();
        let bomb = deflate(&vec![0; PIECE + 1]).unwrap();
        let bomb = &bomb[HEAD..];
        let bomb = [&[DEFLATE][..], &(bomb.len() as u32).to_be_bytes(), bomb].concat();
        for bad in [
            good[..good.len() - 1].to_vec(),
            good[..3].to_vec(),
            [&[7], &good[1..]].concat(),
            [&good[..], b"x"].concat(),
            vec![PLAIN, 255, 255, 255, 255, 1],
            bomb,
        ] {
            assert!(all(unpack(from(bad))).await.is_err());
        }
    }
}
