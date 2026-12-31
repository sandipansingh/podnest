//! Terminals that go on for a moment after their page is gone, so that the same person can join them
//! again: after a look at another page, or when the internet was gone.
//!
//! The key of each one holds the session of who opened it. So nobody else can even ask for it, and
//! whoever joins has gone through the same checks as for a new one.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use axum::extract::ws::WebSocket;
use podnest_core::{Error, Result};
use tokio::{
    sync::{
        Notify,
        mpsc::{self, error::TrySendError},
    },
    time::Instant,
};

pub(super) const KEPT_FOR: Duration = Duration::from_secs(2 * 60);
/// Terminals that nobody looks at. They also count for the limits that `engine` has for all.
const PER_PERSON: usize = 5;
const PER_TEAM: usize = 8;
/// How much of what was shown last is there again.
const HISTORY: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Key {
    pub session_id: String,
    pub service_id: String,
    /// Chosen by the page.
    pub name: String,
}

impl Key {
    pub fn new(session_id: String, service_id: String, name: String) -> Result<Self> {
        let fits = (16..=64).contains(&name.len());
        if !fits || !name.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(Error::invalid("keep", "Use 16 to 64 letters and digits."));
        }
        Ok(Self { session_id, service_id, name })
    }
}

/// A page that wants to show a terminal again, with its columns and rows.
pub(super) struct Joining {
    pub socket: WebSocket,
    pub size: (u16, u16),
}

/// A terminal that may be kept, whether somebody looks at it or not.
struct Seat {
    person_id: String,
    team_id: String,
    joins: mpsc::Sender<Joining>,
    /// Since when nobody looks at it.
    left: Option<Instant>,
    no_room: Arc<Notify>,
}

static SEATS: LazyLock<Mutex<HashMap<Key, Seat>>> = LazyLock::new(Mutex::default);

fn seats() -> MutexGuard<'static, HashMap<Key, Seat>> {
    SEATS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Gives a new page to a terminal. Gives it back if the terminal has ended.
pub(super) fn join(key: &Key, page: Joining) -> Option<Joining> {
    let mut seats = seats();
    let Some(seat) = seats.get_mut(key) else { return Some(page) };
    match seat.joins.try_send(page) {
        Ok(()) => {
            seat.left = None;
            None
        }
        Err(TrySendError::Full(page) | TrySendError::Closed(page)) => Some(page),
    }
}

/// The terminal's own side. When it goes, nobody can join any more.
pub(super) struct Kept {
    key: Key,
    pub joins: mpsc::Receiver<Joining>,
    /// Another one needs the room.
    pub no_room: Arc<Notify>,
}

impl Kept {
    pub fn new(key: Key, person_id: &str, team_id: &str) -> Result<Self> {
        let mut seats = seats();
        if seats.contains_key(&key) {
            return Err(Error::conflict("This terminal is open already."));
        }
        let (sender, joins) = mpsc::channel(1);
        let no_room = Arc::new(Notify::new());
        let seat = Seat {
            person_id: person_id.to_owned(),
            team_id: team_id.to_owned(),
            joins: sender,
            left: None,
            no_room: no_room.clone(),
        };
        seats.insert(key.clone(), seat);
        Ok(Self { key, joins, no_room })
    }

    /// Nobody looks at it from now on. `false` if there is no room to keep it.
    ///
    /// The one that the same person left first makes room. Nobody ends those of a colleague.
    pub fn leave(&self) -> bool {
        let mut seats = seats();
        let Some(seat) = seats.get(&self.key) else { return false };
        let (person, team) = (seat.person_id.clone(), seat.team_id.clone());
        let left = || seats.iter().filter(|(_, seat)| seat.left.is_some());
        let own = left().filter(|(_, seat)| seat.person_id == person);
        let full = own.clone().count() >= PER_PERSON
            || left().filter(|(_, seat)| seat.team_id == team).count() >= PER_TEAM;
        if full {
            // For room in the team, one that was left in another team is no help.
            let in_team = left().filter(|(_, seat)| seat.team_id == team).count() >= PER_TEAM;
            let first = own
                .filter(|(_, seat)| !in_team || seat.team_id == team)
                .min_by_key(|(_, seat)| seat.left)
                .map(|(key, _)| key.clone());
            let Some(seat) = first.and_then(|key| seats.remove(&key)) else { return false };
            seat.no_room.notify_one();
        }
        if let Some(seat) = seats.get_mut(&self.key) {
            seat.left = Some(Instant::now());
        }
        true
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        let mut seats = seats();
        // The name may already belong to a new one.
        if seats.get(&self.key).is_some_and(|seat| Arc::ptr_eq(&seat.no_room, &self.no_room)) {
            seats.remove(&self.key);
        }
    }
}

/// The last part of what a terminal has shown.
#[derive(Default)]
pub(super) struct History {
    bytes: VecDeque<u8>,
    cut: bool,
}

impl History {
    pub fn add(&mut self, bytes: &[u8]) {
        self.bytes.extend(bytes);
        let over = self.bytes.len().saturating_sub(HISTORY);
        self.cut |= over > 0;
        self.bytes.drain(..over);
    }

    /// From the start of a line, so that it does not begin in the middle of a letter or color.
    pub fn shown(&self) -> Vec<u8> {
        let line = self.bytes.iter().position(|byte| *byte == b'\n').filter(|_| self.cut);
        self.bytes.iter().skip(line.map_or(0, |at| at + 1)).copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_starts_with_a_whole_line_once_it_is_cut() {
        let mut history = History::default();
        history.add(b"one\ntwo");
        assert_eq!(history.shown(), b"one\ntwo");
        history.add(&vec![b'x'; HISTORY - 1]);
        history.add(b"\nthe end");
        assert_eq!(history.bytes.len(), HISTORY);
        assert_eq!(history.shown(), b"the end");
        history.add(&vec![b'y'; HISTORY + 1]);
        assert_eq!(history.shown().len(), HISTORY);
    }
}
