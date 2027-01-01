//! A backup of a database inside a project, for a person's computer. Each of its databases becomes a
//! file of the database's own programs. Several come as a zip file, because that is the one kind of
//! archive that can begin before anybody knows how large a file in it will be.

use std::{
    collections::{HashMap, HashSet},
    io,
};

use bytes::{BufMut, Bytes, BytesMut};
use flate2::Crc;
use futures_util::stream;
use podnest_core::{Error, Result};
use podnest_integrations::{
    Settings,
    databases::{DatabaseEngine, Inside},
    open,
};
use tokio::sync::mpsc;
use tokio_util::io::StreamReader;

use super::{
    BoxRead,
    inside::{Pieces, opened},
};

/// More files than this help nobody.
const MOST: usize = 10_000;

/// What the name of the file of such a backup ends with, and its data. **Read it to the end:** only
/// the last read tells whether it was whole.
pub(super) async fn plain(data: BoxRead) -> Result<(&'static str, BoxRead)> {
    let (kind, names, pieces) = opened(data).await?;
    if names.len() > MOST {
        return Err(Error::conflict(format!(
            "This backup holds more than {MOST} databases, so it cannot be one download."
        )));
    }
    let several = names.len() > 1;
    let ending = if several { "zip" } else { ending_of(kind)? };
    let (to, from) = mpsc::channel(2);
    tokio::spawn(async move {
        let sent =
            if several { zip(kind, &names, pieces, &to).await } else { one(pieces, &to).await };
        // If nobody listens any more, there is nobody to tell.
        to.send(sent.map(|()| None).map_err(|error| io::Error::other(error.public_message())))
            .await
            .ok();
    });
    let pieces = stream::unfold(Some(from), async |from| {
        let mut from = from?;
        match from.recv().await {
            Some(Ok(Some(piece))) => Some((Ok(piece), Some(from))),
            Some(Ok(None)) => None,
            Some(Err(error)) => Some((Err(error), None)),
            None => Some((Err(io::Error::other("The backup could not be read.")), None)),
        }
    });
    Ok((ending, Box::pin(StreamReader::new(Box::pin(pieces)))))
}

/// Of a file of its own programs.
fn ending_of(kind: Inside) -> Result<&'static str> {
    Ok(open::<dyn DatabaseEngine>(kind.id(), Settings::new())?.dump_ending())
}

/// Nothing at the very end.
type To = mpsc::Sender<io::Result<Option<Bytes>>>;

async fn send(to: &To, piece: Bytes) -> Result<()> {
    to.send(Ok(Some(piece))).await.map_err(|_| Error::conflict("Nobody takes it any more."))
}

async fn one(mut pieces: Pieces, to: &To) -> Result<()> {
    while let Some(piece) = pieces.next().await? {
        send(to, piece).await?;
    }
    pieces.end().await
}

/// A file in the archive, for the list at its end.
struct Entry {
    name: String,
    crc: u32,
    size: u64,
    at: u64,
}

// The signatures and fields are those of APPNOTE.TXT, the description of the format. Everything is in
// the form for more than 4 GB. Nothing is packed again, because the dumps are packed already.
const FILE: u32 = 0x0403_4b50;
const AFTER_FILE: u32 = 0x0807_4b50;
const IN_LIST: u32 = 0x0201_4b50;
const LARGE_END: u32 = 0x0606_4b50;
const LARGE_END_PLACE: u32 = 0x0706_4b50;
const END: u32 = 0x0605_4b50;
const VERSION: u16 = 45;
/// The size comes after the data, and the name is in UTF-8.
const FLAGS: u16 = 0x0808;
/// 1 January 1980, the first day that the format knows. The time is in the name of the archive.
const DAY: u16 = 0x0021;
const LARGE: u16 = 1;
const LATER: u32 = u32::MAX;

async fn zip(kind: Inside, parts: &[String], mut pieces: Pieces, to: &To) -> Result<()> {
    let ending = ending_of(kind)?;
    let (mut entries, mut at) = (Vec::new(), 0);
    for name in file_names(parts) {
        let name = format!("{name}.{ending}");
        let mut head = BytesMut::new();
        head.put_u32_le(FILE);
        put_about(&mut head, 0);
        head.put_u32_le(LATER);
        head.put_u32_le(LATER);
        head.put_u16_le(length(&name)?);
        head.put_u16_le(20);
        head.extend_from_slice(name.as_bytes());
        head.put_u16_le(LARGE);
        head.put_u16_le(16);
        head.put_u64_le(0);
        head.put_u64_le(0);
        let mut next = at + head.len() as u64;
        send(to, head.freeze()).await?;

        pieces.next_part();
        let (mut crc, mut size) = (Crc::new(), 0);
        while let Some(piece) = pieces.next().await? {
            crc.update(&piece);
            size += piece.len() as u64;
            send(to, piece).await?;
        }
        let crc = crc.sum();
        let mut after = BytesMut::new();
        after.put_u32_le(AFTER_FILE);
        after.put_u32_le(crc);
        after.put_u64_le(size);
        after.put_u64_le(size);
        next += size + after.len() as u64;
        send(to, after.freeze()).await?;
        entries.push(Entry { name, crc, size, at });
        at = next;
    }
    // Before the list, so that half a backup never becomes an archive that opens.
    pieces.end().await?;

    let mut list = BytesMut::new();
    for Entry { name, crc, size, at } in &entries {
        list.put_u32_le(IN_LIST);
        list.put_u16_le(VERSION);
        put_about(&mut list, *crc);
        list.put_u32_le(LATER);
        list.put_u32_le(LATER);
        list.put_u16_le(length(name)?);
        list.put_u16_le(28);
        // No comment, the first disk, and no properties.
        list.put_bytes(0, 10);
        list.put_u32_le(LATER);
        list.extend_from_slice(name.as_bytes());
        list.put_u16_le(LARGE);
        list.put_u16_le(24);
        list.put_u64_le(*size);
        list.put_u64_le(*size);
        list.put_u64_le(*at);
    }
    let (count, length) = (entries.len() as u64, list.len() as u64);
    list.put_u32_le(LARGE_END);
    list.put_u64_le(44);
    list.put_u16_le(VERSION);
    list.put_u16_le(VERSION);
    list.put_u64_le(0);
    list.put_u64_le(count);
    list.put_u64_le(count);
    list.put_u64_le(length);
    list.put_u64_le(at);
    list.put_u32_le(LARGE_END_PLACE);
    list.put_u32_le(0);
    list.put_u64_le(at + length);
    list.put_u32_le(1);
    list.put_u32_le(END);
    list.put_u32_le(0);
    list.put_u16_le(u16::MAX);
    list.put_u16_le(u16::MAX);
    list.put_u32_le(LATER);
    list.put_u32_le(LATER);
    list.put_u16_le(0);
    send(to, list.freeze()).await
}

/// What is the same before a file and in the list. It is stored as it is.
fn put_about(to: &mut BytesMut, crc: u32) {
    for field in [VERSION, FLAGS, 0, 0, DAY] {
        to.put_u16_le(field);
    }
    to.put_u32_le(crc);
}

fn length(name: &str) -> Result<u16> {
    name.len().try_into().map_err(|_| Error::conflict("The name of a database is too long."))
}

/// Each has a name of its own, also where capital and small letters are the same.
fn file_names(parts: &[String]) -> Vec<String> {
    let mut used = HashSet::new();
    let mut next = HashMap::<String, usize>::new();
    let free = |part: &String| {
        let start = file_name(part);
        let small = start.to_lowercase();
        if used.insert(small.clone()) {
            return start;
        }
        let number = next.entry(small.clone()).or_insert(1);
        loop {
            *number += 1;
            if used.insert(format!("{small}-{number}")) {
                return format!("{start}-{number}");
            }
        }
    };
    parts.iter().map(free).collect()
}

/// Anybody can name a database, so the name must not lead out of the folder on somebody's computer.
fn file_name(part: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || "-_".contains(c);
    part.chars().map(|c| if safe(c) { c } else { '-' }).collect()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use tokio::io::AsyncReadExt;

    use super::*;

    fn backup(engine: &str, about: &str, rest: &[u8]) -> BoxRead {
        let line = serde_json::json!({
            "podnest_database": 1, "engine": engine, "part": "db", "about": about,
        });
        Box::pin(io::Cursor::new([format!("{line}\n").as_bytes(), rest].concat()))
    }

    async fn read(data: BoxRead) -> (&'static str, io::Result<Vec<u8>>) {
        let (ending, mut data) = plain(data).await.unwrap();
        let mut all = Vec::new();
        let read = data.read_to_end(&mut all).await;
        (ending, read.map(|_| all))
    }

    #[tokio::test]
    async fn one_database_is_its_plain_file() {
        let whole = b"\0\0\0\x02ab\0\0\0\x01c\0\0\0\0podnest-end";
        let (ending, data) = read(backup("mysql", "shop\nblog\n\n", whole)).await;
        assert_eq!((ending, &*data.unwrap()), ("sql.gz", &b"abc"[..]));
        for length in [5, 8, 15, 20] {
            let half = backup("mysql", "shop\n\n", &whole[..length]);
            assert!(read(half).await.1.is_err(), "{length}");
        }
    }

    #[test]
    fn each_file_has_a_name_of_its_own() {
        let names = ["shop-2", "shop", "Shop", "SHOP", "a/b", "a b", "Shop-2"].map(String::from);
        let wanted = ["shop-2", "shop", "Shop-3", "SHOP-4", "a-b", "a-b-2", "Shop-2-2"];
        assert_eq!(file_names(&names), wanted);
        // Many that are the same take no long search.
        let many = vec!["shop".to_owned(); MOST];
        assert_eq!(file_names(&many).last().unwrap(), &format!("shop-{MOST}"));
    }

    #[tokio::test]
    async fn too_many_are_refused() {
        let about = "a\n".repeat(MOST + 1);
        let error = plain(backup("mongodb", &about, b"")).await.err().unwrap().public_message();
        assert!(error.contains("more than 10000"), "{error}");
        let error = plain(backup("mongodb", "", b"")).await.err().unwrap().public_message();
        assert!(error.contains("no data"), "{error}");
    }

    #[tokio::test]
    async fn several_become_a_zip_file_that_other_programs_open() {
        let whole = b"\0\0\0\x02ab\0\0\0\x01c\0\0\0\0\0\0\0\0\0\0\0\x01d\0\0\0\0\0\0\0\x01e\0\0\0\0podnest-end";
        let about = "../../Shop\nempty\n..\u{2215}..-shop\ngr\u{fc}n\n";
        let (ending, data) = read(backup("mongodb", about, whole)).await;
        assert_eq!(ending, "zip");
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.zip");
        std::fs::write(&file, data.unwrap()).unwrap();
        let script = "import sys, zipfile\n\
            z = zipfile.ZipFile(sys.argv[1]); assert z.testzip() is None\n\
            for n in z.namelist(): print(n, z.read(n).decode())";
        let out = Command::new("python3").args(["-c", script]).arg(&file).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let wanted = "------Shop.archive.gz abc\nempty.archive.gz \n\
            ------shop-2.archive.gz d\ngr\u{fc}n.archive.gz e\n";
        assert_eq!(text, wanted);

        // Half a backup never becomes an archive that opens.
        let half = backup("mongodb", about, &whole[..whole.len() - 1]);
        assert!(read(half).await.1.is_err());
    }
}
