//! When an app gets more copies, and when fewer. Quick to help, slow to take away.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use tokio::time::Instant;

/// Percent of what one copy may use.
const BUSY: u64 = 70;
/// How busy the copies should be after a change.
const GOOD: u64 = 50;
/// One look can catch a short moment.
const BUSY_LOOKS: u8 = 2;
/// New copies need the processor to start, and that is no reason for even more.
const REST_MS: i64 = 60 * 1000;
/// For each copy that goes.
const QUIET_MS: i64 = 5 * 60 * 1000;
/// What a server keeps free for everything else.
const SPARE_BYTES: u64 = 256 * 1024 * 1024;
/// Less says nothing.
const SHORTEST: Duration = Duration::from_secs(2);

/// What is known about an app from the looks before.
#[derive(Default)]
pub(crate) struct App {
    pub deploy_id: String,
    /// When it had its last turn.
    pub looked_ms: i64,
    /// The copies that end, and since when they get no visitors.
    pub closing: BTreeMap<String, i64>,
    last: Option<(Instant, HashMap<String, u64>)>,
    busy_looks: u8,
    quiet_since: Option<i64>,
    rest_until: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    Stay,
    To(u16),
}

impl App {
    pub fn new(deploy_id: String, looked_ms: i64) -> Self {
        Self { deploy_id, looked_ms, ..Self::default() }
    }

    /// While somebody else works on the app, its numbers say nothing.
    pub fn forget(&mut self) {
        self.last = None;
        self.busy_looks = 0;
        self.quiet_since = None;
    }

    /// Takes the processor time of each container until now. Returns what one used since the look
    /// before, on average. 1000 is a whole core.
    pub fn measure(&mut self, cpu: HashMap<String, u64>, at: Instant) -> Option<u64> {
        let since = self.last.as_ref().map(|(before, _)| at.duration_since(*before));
        if since.is_some_and(|since| since < SHORTEST) {
            return None;
        }
        let (before, old) = self.last.replace((at, cpu))?;
        let (_, new) = self.last.as_ref()?;
        // One that started again has a smaller number, and one that is new has none.
        let used: Vec<u64> =
            new.iter().filter_map(|(id, now)| now.checked_sub(*old.get(id)?)).collect();
        let nanos = at.duration_since(before).as_nanos() as u64;
        let sum: u64 = used.iter().sum();
        (!used.is_empty()).then(|| sum / used.len() as u64 * 1000 / nanos.max(1))
    }

    /// `percent` is how busy one copy is on average, and `now` how many there are.
    pub fn decide(&mut self, percent: u64, now: u16, least: u16, most: u16, now_ms: i64) -> Next {
        let all = percent * u64::from(now);
        if percent >= BUSY {
            self.quiet_since = None;
            self.busy_looks = self.busy_looks.saturating_add(1);
            if self.busy_looks < BUSY_LOOKS || now >= most || now_ms < self.rest_until {
                return Next::Stay;
            }
            self.busy_looks = 0;
            self.rest_until = now_ms + REST_MS;
            // At most twice as many at once.
            let enough = all.div_ceil(GOOD).try_into().unwrap_or(u16::MAX);
            return Next::To(enough.clamp(now + 1, now.saturating_mul(2)).min(most));
        }
        self.busy_looks = 0;
        if now <= least || all / u64::from(now - 1) >= GOOD {
            self.quiet_since = None;
            return Next::Stay;
        }
        let since = *self.quiet_since.get_or_insert(now_ms);
        if now_ms - since < QUIET_MS {
            return Next::Stay;
        }
        self.quiet_since = Some(now_ms);
        Next::To(now - 1)
    }
}

/// How many copies the server has room for, if there are `now` and there should be `more`. Each needs
/// `used` bytes. `promised` is for others that started a moment ago and use little yet.
pub(crate) fn fit(now: u16, more: u16, used: u64, free: u64, promised: u64) -> u16 {
    let room = free.saturating_sub(SPARE_BYTES).saturating_sub(promised) / used.max(1);
    now.saturating_add(room.try_into().unwrap_or(u16::MAX)).min(more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_of_all_apps_share_the_free_memory() {
        const MB: u64 = 1024 * 1024;
        assert_eq!(fit(2, 4, 100 * MB, 10_000 * MB, 0), 4);
        assert_eq!(fit(2, 4, 100 * MB, 400 * MB, 0), 3);
        assert_eq!(fit(2, 4, 100 * MB, 400 * MB, 100 * MB), 2);
        assert_eq!(fit(2, 4, 100 * MB, 100 * MB, 0), 2);
        assert_eq!(fit(2, 4, 0, 400 * MB, 0), 4);
    }

    #[test]
    fn only_a_longer_load_brings_more_copies() {
        let mut app = App::default();
        assert_eq!(app.decide(100, 1, 1, 8, 0), Next::Stay);
        assert_eq!(app.decide(30, 1, 1, 8, 0), Next::Stay);
        assert_eq!(app.decide(100, 1, 1, 8, 0), Next::Stay);
        assert_eq!(app.decide(100, 1, 1, 8, 0), Next::To(2));
        // They start now.
        for _ in 0..3 {
            assert_eq!(app.decide(100, 2, 1, 8, REST_MS - 1), Next::Stay);
        }
        assert_eq!(app.decide(100, 2, 1, 8, REST_MS), Next::To(4));
        // As many as it needs, and never above the highest number.
        let much = 10 * REST_MS;
        app.decide(75, 4, 1, 8, much);
        assert_eq!(app.decide(75, 4, 1, 8, much), Next::To(6));
        app.decide(400, 6, 1, 8, 2 * much);
        assert_eq!(app.decide(400, 6, 1, 8, 2 * much), Next::To(8));
        for _ in 0..3 {
            assert_eq!(app.decide(400, 8, 1, 8, 3 * much), Next::Stay);
        }
    }

    #[test]
    fn copies_go_slowly_and_only_if_the_others_can_do_it() {
        let mut app = App::default();
        // Two would have 60 percent each.
        assert_eq!(app.decide(40, 3, 1, 8, 0), Next::Stay);
        assert_eq!(app.decide(40, 3, 1, 8, QUIET_MS), Next::Stay);
        let start = QUIET_MS;
        assert_eq!(app.decide(30, 3, 1, 8, start), Next::Stay);
        assert_eq!(app.decide(30, 3, 1, 8, start + QUIET_MS - 1), Next::Stay);
        // A short load starts the time again.
        assert_eq!(app.decide(60, 3, 1, 8, start + QUIET_MS - 1), Next::Stay);
        let start = start + QUIET_MS;
        assert_eq!(app.decide(0, 3, 1, 8, start), Next::Stay);
        assert_eq!(app.decide(0, 3, 1, 8, start + QUIET_MS), Next::To(2));
        assert_eq!(app.decide(0, 2, 2, 8, start + 2 * QUIET_MS), Next::Stay);
        assert_eq!(app.decide(0, 2, 1, 8, start + 2 * QUIET_MS), Next::Stay);
        assert_eq!(app.decide(0, 2, 1, 8, start + 3 * QUIET_MS), Next::To(1));
        assert_eq!(app.decide(0, 1, 1, 8, start + 9 * QUIET_MS), Next::Stay);
    }

    #[test]
    fn the_use_of_a_copy_is_an_average() {
        let mut app = App::default();
        let start = Instant::now();
        let cpu = |all: &[(&str, u64)]| {
            all.iter().map(|(id, seconds)| ((*id).to_owned(), seconds * 1_000_000_000)).collect()
        };
        assert_eq!(app.measure(cpu(&[("a", 5), ("b", 5)]), start), None);
        // Too short.
        assert_eq!(app.measure(cpu(&[("a", 9)]), start + Duration::from_secs(1)), None);
        let now = start + Duration::from_secs(10);
        // One worked all the time and one half of it. One is new, so nobody knows.
        assert_eq!(app.measure(cpu(&[("a", 15), ("b", 10), ("c", 9)]), now), Some(750));
        // One started again.
        let now = now + Duration::from_secs(10);
        assert_eq!(app.measure(cpu(&[("a", 1), ("b", 12)]), now), Some(200));
        assert_eq!(app.measure(cpu(&[]), now + Duration::from_secs(10)), None);
    }
}
