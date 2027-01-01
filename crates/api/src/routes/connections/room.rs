//! Limits for questions to a provider while a person waits. A provider can be slow on purpose, and
//! its answer is held in memory, so one team must not be able to keep many of them open.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use podnest_core::{Error, Result};
use podnest_integrations::at_most;
use tokio::time::timeout;

/// Enough for all questions of one request together, such as the pages of a list.
pub(crate) const LONGEST: Duration = Duration::from_secs(30);
/// For a list that can have a hundred pages.
pub(crate) const LONGEST_LIST: Duration = Duration::from_secs(60);
/// Of all answers to one request together. Ten thousand repositories at GitHub still fit.
const MOST_BYTES: usize = 64 * 1024 * 1024;
/// For each team.
const AT_ONCE: usize = 2;

/// How many run now, by team. A team without one is not in it.
static RUNNING: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

struct Place(String);

fn running() -> MutexGuard<'static, Option<HashMap<String, usize>>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Place {
    fn take(team_id: &str) -> Result<Self> {
        let mut running = running();
        let count = running.get_or_insert_default().entry(team_id.to_owned()).or_default();
        if *count >= AT_ONCE {
            return Err(Error::TooMany);
        }
        *count += 1;
        Ok(Self(team_id.to_owned()))
    }
}

/// Also when the person goes away in the middle.
impl Drop for Place {
    fn drop(&mut self) {
        let mut running = running();
        let Some(teams) = running.as_mut() else { return };
        if let Some(count) = teams.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                teams.remove(&self.0);
            }
        }
    }
}

/// Asks a provider for a team, with one limit for everything that `question` does. `TooMany` if the
/// team asks for too much at once.
pub(crate) async fn ask<T>(
    team_id: &str,
    longest: Duration,
    question: impl Future<Output = Result<T>>,
) -> Result<T> {
    let _place = Place::take(team_id)?;
    let late = |_| Err(Error::conflict("The provider did not answer in time."));
    timeout(longest, at_most(MOST_BYTES, question)).await.unwrap_or_else(late)
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use super::*;

    #[tokio::test]
    async fn a_team_has_two_places_and_gets_them_back() {
        let hangs = || ask::<()>("team_room", LONGEST, pending());
        let (mut one, mut two) = (Box::pin(hangs()), Box::pin(hangs()));
        assert!(futures_util::poll!(&mut one).is_pending());
        assert!(futures_util::poll!(&mut two).is_pending());
        let third = ask("team_room", LONGEST, async { Ok(1) });
        assert!(matches!(third.await, Err(Error::TooMany)));
        assert_eq!(ask("team_other", LONGEST, async { Ok(1) }).await.unwrap(), 1);
        // The person closed the page.
        drop(one);
        assert_eq!(ask("team_room", LONGEST, async { Ok(1) }).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_slow_provider_is_given_up() {
        let slow = ask::<()>("team_slow", Duration::from_millis(20), pending()).await;
        assert!(slow.unwrap_err().public_message().contains("in time"));
        assert!(running().as_ref().is_none_or(|teams| !teams.contains_key("team_slow")));
    }
}
