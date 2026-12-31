//! What the browser keeps between two steps of a sign-in. Nothing is saved on the server, so
//! nobody can fill its memory by starting many sign-ins.

use podnest_actions::Cx;
use podnest_core::{OrInternal, Result};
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
