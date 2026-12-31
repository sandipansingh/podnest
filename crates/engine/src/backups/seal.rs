//! How a backup looks in its store: encrypted, so that whoever can read the store learns nothing.
//!
//! ```text
//! podnest-backup-1\n
//! {"backup_id":…,"key":…}\n     the file's own key, sealed with the key of this install
//! chunk, chunk, …, last chunk   each 64 KB with its 16 byte tag
//! ```
//!
//! Each chunk is sealed with AES-256-GCM. Its nonce holds its number and whether it is the last
//! one, so chunks cannot be left out, swapped or cut off at the end without being noticed.

use std::io::{Error as IoError, ErrorKind};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, Generate, Key, KeyInit, Payload},
};
use anyhow::anyhow;
use bytes::Bytes;
use futures_util::stream;
use podnest_core::{Error, OrInternal, Result, SecretBox};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio_util::io::StreamReader;

use super::BoxRead;

const MAGIC: &[u8] = b"podnest-backup-1\n";
const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
const LONGEST_HEADER: u64 = 4096;
const DAMAGED: &str = "This backup is damaged, or it was made by another install of Podnest.";

#[derive(Serialize, Deserialize)]
struct Header {
    backup_id: String,
    key: String,
}

struct Chunks {
    cipher: Aes256Gcm,
    /// Ties each chunk to the header.
    header: [u8; 32],
    number: u64,
}

impl Chunks {
    fn new(key: &[u8], header: &[u8]) -> Result<Self> {
        let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("wrong key length"))?;
        Ok(Self { cipher, header: Sha256::digest(header).into(), number: 0 })
    }

    /// The key is used for one file only, so a number never comes twice.
    fn nonce(&mut self, last: bool) -> [u8; 12] {
        let mut nonce = [0; 12];
        nonce[..8].copy_from_slice(&self.number.to_be_bytes());
        nonce[11] = last.into();
        self.number += 1;
        nonce
    }

    fn seal(&mut self, plain: &[u8], last: bool) -> std::io::Result<Vec<u8>> {
        let nonce = Nonce::from(self.nonce(last));
        let payload = Payload { msg: plain, aad: &self.header };
        self.cipher.encrypt(&nonce, payload).map_err(|_| IoError::other("could not encrypt"))
    }

    fn open(&mut self, sealed: &[u8], last: bool) -> std::io::Result<Vec<u8>> {
        let nonce = Nonce::from(self.nonce(last));
        let payload = Payload { msg: sealed, aad: &self.header };
        self.cipher.decrypt(&nonce, payload).map_err(|_| damaged())
    }
}

fn damaged() -> IoError {
    IoError::new(ErrorKind::InvalidData, DAMAGED)
}

fn place(backup_id: &str) -> String {
    format!("backups:{backup_id}")
}

/// Reads up to `size` bytes, and says whether that was all.
async fn next(
    from: &mut (impl AsyncBufRead + Unpin),
    size: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut chunk = Vec::with_capacity(size);
    from.take(size as u64).read_to_end(&mut chunk).await?;
    let last = from.fill_buf().await?.is_empty();
    Ok((chunk, last))
}

/// Encrypts while it is read. If `data` breaks off with an error, so does the result.
pub fn seal(secrets: &SecretBox, backup_id: &str, data: BoxRead) -> Result<BoxRead> {
    let key = Key::<Aes256Gcm>::generate();
    let header =
        Header { backup_id: backup_id.to_owned(), key: secrets.seal(&key, &place(backup_id))? };
    let mut header = serde_json::to_vec(&header).internal()?;
    header.push(b'\n');
    let chunks = Chunks::new(&key, &header)?;
    let start = Bytes::from([MAGIC, &header].concat());

    let rest = (BufReader::with_capacity(CHUNK, data), chunks);
    let sealed = stream::try_unfold(Some(rest), async |state| {
        let Some((mut data, mut chunks)) = state else { return Ok(None) };
        let (plain, last) = next(&mut data, CHUNK).await?;
        let sealed = Bytes::from(chunks.seal(&plain, last)?);
        Ok::<_, IoError>(Some((sealed, (!last).then_some((data, chunks)))))
    });
    let start = std::io::Cursor::new(start);
    Ok(Box::pin(start.chain(StreamReader::new(Box::pin(sealed)))))
}

/// Opens a sealed file. Every piece is checked before it is passed on. Only the last read tells
/// whether the file was complete.
pub async fn open(secrets: &SecretBox, backup_id: &str, file: BoxRead) -> Result<BoxRead> {
    let mut file = BufReader::with_capacity(CHUNK, file);
    let mut start = Vec::new();
    let mut about = (&mut file).take(LONGEST_HEADER);
    about.read_until(b'\n', &mut start).await.internal()?;
    let mut header = Vec::new();
    about.read_until(b'\n', &mut header).await.internal()?;
    let read: Option<Header> = serde_json::from_slice(&header).ok();
    let Some(read) = read.filter(|read| start == MAGIC && read.backup_id == backup_id) else {
        return Err(Error::conflict(DAMAGED));
    };
    let key = secrets.open(&read.key, &place(backup_id)).map_err(|_| Error::conflict(DAMAGED))?;
    let chunks = Chunks::new(&key, &header)?;

    let plain = stream::try_unfold(Some((file, chunks)), async |state| {
        let Some((mut file, mut chunks)) = state else { return Ok(None) };
        let (sealed, last) = next(&mut file, CHUNK + TAG).await?;
        let plain = Bytes::from(chunks.open(&sealed, last)?);
        Ok::<_, IoError>(Some((plain, (!last).then_some((file, chunks)))))
    });
    Ok(Box::pin(StreamReader::new(Box::pin(plain))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secrets() -> SecretBox {
        let folder = tempfile::tempdir().unwrap();
        SecretBox::load_or_create(&folder.path().join("key")).unwrap()
    }

    async fn all(mut from: BoxRead) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        from.read_to_end(&mut bytes).await?;
        Ok(bytes)
    }

    async fn sealed(secrets: &SecretBox, data: Vec<u8>) -> Vec<u8> {
        let data = Box::pin(std::io::Cursor::new(data));
        all(seal(secrets, "bak_1", data).unwrap()).await.unwrap()
    }

    /// What comes out, or `None` if it is refused at the start or at any later point.
    async fn opened(secrets: &SecretBox, id: &str, file: Vec<u8>) -> Option<Vec<u8>> {
        let file = open(secrets, id, Box::pin(std::io::Cursor::new(file))).await.ok()?;
        all(file).await.ok()
    }

    fn data(size: usize) -> Vec<u8> {
        (0..size).map(|i| (i % 251) as u8).collect()
    }

    #[tokio::test]
    async fn every_size_comes_back_as_it_was() {
        let secrets = secrets();
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 3 * CHUNK + 7] {
            let file = sealed(&secrets, data(size)).await;
            assert_eq!(opened(&secrets, "bak_1", file).await.unwrap(), data(size), "{size}");
        }
    }

    #[tokio::test]
    async fn the_file_shows_nothing_of_the_data() {
        let secrets = secrets();
        let plain = b"a customer's address".repeat(100);
        let file = sealed(&secrets, plain.clone()).await;
        assert!(!file.windows(8).any(|part| part == &plain[..8]));
        assert_ne!(file, sealed(&secrets, plain).await, "each file has its own key");
    }

    #[tokio::test]
    async fn a_file_that_was_cut_off_is_refused() {
        let secrets = secrets();
        let file = sealed(&secrets, data(3 * CHUNK)).await;
        let start = file.len() - 3 * (CHUNK + TAG);
        // In the header, right after it, at the end of a chunk, and one byte before the end.
        for end in [0, 5, start - 1, start, start + CHUNK + TAG, file.len() - 1] {
            assert_eq!(opened(&secrets, "bak_1", file[..end].to_vec()).await, None, "{end}");
        }
    }

    #[tokio::test]
    async fn a_file_that_was_changed_is_refused() {
        let secrets = secrets();
        let file = sealed(&secrets, data(3 * CHUNK)).await;
        let start = file.len() - 3 * (CHUNK + TAG);
        for at in [0, MAGIC.len() + 3, start - 5, start, file.len() - 1] {
            let mut file = file.clone();
            file[at] ^= 1;
            assert_eq!(opened(&secrets, "bak_1", file).await, None, "{at}");
        }
        // Two chunks swapped, one left out, and something added.
        let chunk = |n: usize| &file[start + n * (CHUNK + TAG)..start + (n + 1) * (CHUNK + TAG)];
        let head = &file[..start];
        for file in [
            [head, chunk(1), chunk(0), chunk(2)].concat(),
            [head, chunk(0), chunk(2)].concat(),
            [&file[..], b"x"].concat(),
        ] {
            assert_eq!(opened(&secrets, "bak_1", file).await, None);
        }
    }

    #[tokio::test]
    async fn a_file_opens_only_as_its_own_backup_and_with_the_right_key() {
        let mine = secrets();
        let file = sealed(&mine, data(10)).await;
        assert_eq!(opened(&mine, "bak_2", file.clone()).await, None);
        assert_eq!(opened(&secrets(), "bak_1", file.clone()).await, None);
        let text = String::from_utf8_lossy(&file[..MAGIC.len() + 30]).into_owned();
        assert!(text.contains("bak_1"));
        let renamed = String::from_utf8_lossy(&file).contains("bak_1").then(|| {
            let mut file = file.clone();
            let at = file.windows(5).position(|part| part == b"bak_1").unwrap();
            file[at + 4] = b'2';
            file
        });
        assert_eq!(opened(&mine, "bak_2", renamed.unwrap()).await, None);
    }

    #[tokio::test]
    async fn data_that_breaks_off_never_looks_complete() {
        let secrets = secrets();
        let broken = stream::iter([
            Ok(Bytes::from(data(CHUNK))),
            Err(IoError::other("the command ended with code 1")),
        ]);
        let file = seal(&secrets, "bak_1", Box::pin(StreamReader::new(broken))).unwrap();
        assert!(all(file).await.unwrap_err().to_string().contains("code 1"));
    }
}
