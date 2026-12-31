//! What the browser keeps between two steps of a sign-in. Nothing is saved on the server, so
//! nobody can fill its memory by starting many sign-ins.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
};

use podnest_actions::Cx;
use podnest_core::{OrInternal, Result, new_id};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Serialize, Deserialize)]
struct Ticket<T> {
    ends_at: i64,
    value: T,
}

fn place(step: &str) -> String {
    format!("ticket:{step}")
}

/// Encrypts `value` for one step, such as `two_factor`. It cannot be opened for another step.
pub fn seal<T: Serialize>(cx: &Cx, step: &str, value: T, lasts_ms: i64) -> Result<String> {
    let ticket = Ticket { ends_at: cx.clock.now_ms() + lasts_ms, value };
    cx.secrets.seal(&serde_json::to_vec(&ticket).internal()?, &place(step))
}

/// Empty if it was made up, is for another step, or is too old.
pub fn open<T: DeserializeOwned>(cx: &Cx, step: &str, ticket: &str) -> Option<T> {
    let text = cx.secrets.open(ticket, &place(step)).ok()?;
    let ticket: Ticket<T> = serde_json::from_slice(&text).ok()?;
    (ticket.ends_at > cx.clock.now_ms()).then_some(ticket.value)
}

/// Put this into a ticket that must work only once. Which ones were used is kept in memory, so one
/// from before a restart is refused.
#[derive(Serialize, Deserialize)]
pub struct Once {
    id: String,
    start: String,
}

/// Changes with every start of the program.
static THIS_START: LazyLock<String> = LazyLock::new(|| new_id("start"));

/// The used ones, and when their tickets end.
static USED: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

impl Once {
    #[expect(clippy::new_without_default, reason = "every one is different")]
    pub fn new() -> Self {
        Self { id: new_id("once"), start: THIS_START.clone() }
    }

    /// False if it was already used. `ends_at` must not be before the end of the ticket.
    ///
    /// Each one stays in memory until then, so a stranger must not be able to use up many.
    pub fn use_up(&self, ends_at: i64, now_ms: i64) -> bool {
        let mut used = USED.lock().unwrap_or_else(PoisonError::into_inner);
        let used = used.get_or_insert_default();
        used.retain(|_, ends_at| *ends_at > now_ms);
        self.start == *THIS_START && used.insert(self.id.clone(), ends_at).is_none()
    }
}
