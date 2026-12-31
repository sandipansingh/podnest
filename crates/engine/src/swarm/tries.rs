//! What fails on a server is not tried again every minute. On Podnest's own server, each try needs a
//! container with full rights.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use tokio::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum What {
    /// The firewall for the containers.
    Guard,
    /// Whom the server's own firewall lets in.
    LetIn,
}

/// How often in a row it failed, and when it may be tried again by itself.
type Failed = HashMap<(What, String), (usize, Instant)>;
static FAILED: Mutex<Option<Failed>> = Mutex::new(None);

fn wait_after(failures: usize) -> Duration {
    let minutes = [1, 5, 30];
    Duration::from_secs(60 * minutes[failures.clamp(1, minutes.len()) - 1])
}

pub(super) fn may_try(what: What, server_id: &str) -> bool {
    let failed = FAILED.lock().unwrap_or_else(|broken| broken.into_inner());
    let last = failed.as_ref().and_then(|all| all.get(&(what, server_id.to_owned())));
    last.is_none_or(|(_, next)| Instant::now() >= *next)
}

pub(super) fn remember(what: What, server_id: &str, worked: bool) {
    let mut failed = FAILED.lock().unwrap_or_else(|broken| broken.into_inner());
    let all = failed.get_or_insert_default();
    let key = (what, server_id.to_owned());
    if worked {
        all.remove(&key);
    } else {
        let failures = all.get(&key).map_or(0, |(failures, _)| *failures) + 1;
        all.insert(key, (failures, Instant::now() + wait_after(failures)));
    }
}

#[cfg(test)]
mod tests {
    use super::{What::*, *};

    #[test]
    fn a_failure_is_not_tried_again_at_once() {
        let minutes: Vec<u64> = (1..=5).map(|n| wait_after(n).as_secs() / 60).collect();
        assert_eq!(minutes, [1, 5, 30, 30, 30]);
        assert!(may_try(LetIn, "srv_a"));
        remember(LetIn, "srv_a", false);
        assert!(!may_try(LetIn, "srv_a") && may_try(LetIn, "srv_b"));
        // Each counts for itself.
        assert!(may_try(Guard, "srv_a"));
        remember(Guard, "srv_a", true);
        assert!(!may_try(LetIn, "srv_a"));
        remember(LetIn, "srv_a", true);
        assert!(may_try(LetIn, "srv_a"));
    }
}
