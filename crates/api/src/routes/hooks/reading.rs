//! Reads messages that nobody has checked yet, without filling the memory of a small server.
//!
//! What counts is how much is held and not how many are read, so an open connection that sends
//! nothing blocks nobody. Each sender and each receiver only gets a share, so that no one address
//! can take all of it.
//!
//! Four addresses together can, also with made-up names of apps. Then every push gets "too many"
//! for as long as they keep sending, and the regular look at each branch finds it later.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{LazyLock, Mutex, MutexGuard},
    time::Duration,
};

use axum::body::{Body, HttpBody};
use http_body_util::BodyExt;
use podnest_core::{Error, Result};
use tokio::time::{sleep, timeout};

/// Large pushes list every changed file. GitHub sends up to 25 MB. A push that is not read is found
/// by the regular look at each branch.
const LARGEST: usize = 10 * MB;
const LONGEST: Duration = Duration::from_secs(10);

const MB: usize = 1024 * 1024;
/// For all messages, those for one app or connection, and those from one address.
const SHARES: [usize; 3] = [40 * MB, 20 * MB, 10 * MB];

/// How many bytes are held under each name.
static HELD: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Mutex::default);

fn held() -> MutexGuard<'static, HashMap<String, usize>> {
    HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The memory of one message. It is free again when this is dropped.
pub struct Room {
    names: [String; 3],
    bytes: usize,
}

impl Room {
    fn new(to: &str, from: Option<IpAddr>) -> Self {
        let from = match from {
            // Whoever has one IPv6 address has a whole /64 of them.
            Some(IpAddr::V6(ip)) if ip.to_ipv4_mapped().is_none() => {
                format!("{:?}", &ip.segments()[..4])
            }
            Some(ip) => ip.to_canonical().to_string(),
            None => String::new(),
        };
        Self { names: ["all".into(), format!("to {to}"), format!("from {from}")], bytes: 0 }
    }

    fn take(&mut self, bytes: usize) -> bool {
        let mut held = held();
        let fits = |(name, share): (&String, usize)| {
            held.get(name).copied().unwrap_or_default() + bytes <= share
        };
        if !self.names.iter().zip(SHARES).all(fits) {
            return false;
        }
        for name in &self.names {
            *held.entry(name.clone()).or_default() += bytes;
        }
        self.bytes += bytes;
        true
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let mut held = held();
        for name in &self.names {
            if let Some(bytes) = held.get_mut(name) {
                *bytes -= self.bytes;
                if *bytes == 0 {
                    held.remove(name);
                }
            }
        }
    }
}

/// Reads a whole message. `None` if it is too large or came too slowly. Keep the room for as long as
/// the message.
pub async fn read(
    mut body: Body,
    to: &str,
    from: Option<IpAddr>,
) -> Result<Option<(Vec<u8>, Room)>> {
    if body.size_hint().lower() > LARGEST as u64 {
        return Ok(None);
    }
    let mut room = Room::new(to, from);
    let mut full = false;
    let whole = async {
        let mut all = Vec::new();
        while let Some(frame) = body.frame().await {
            let Some(data) = frame.ok()?.into_data().ok() else { continue };
            if all.len() + data.len() > LARGEST {
                return None;
            }
            while !room.take(data.len()) {
                full = true;
                sleep(Duration::from_millis(50)).await;
            }
            full = false;
            all.extend_from_slice(&data);
        }
        Some(all)
    };
    let whole = timeout(LONGEST, whole).await;
    if full {
        return Err(Error::TooMany);
    }
    Ok(whole.ok().flatten().map(|all| (all, room)))
}
