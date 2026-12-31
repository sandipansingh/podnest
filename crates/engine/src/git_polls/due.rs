//! When it is time to look again, and at what first.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

/// Of one round. The next one starts a minute later.
pub const MOST_PER_HOST: usize = 20;
/// So that one team does not use up the round.
pub const MOST_PER_TEAM: usize = 10;
/// A host that is away is asked at least this often.
const LONGEST_MINUTES: i64 = 6 * 60;

/// Whether a service has to look again.
///
/// Every place has its own moments, spread over the hour. Those for every 60 minutes are also some of
/// those for every 5 minutes, so apps with the same code can share one answer.
pub fn is_due(place: &str, every_minutes: u32, last: Option<(i64, u32)>, now: i64) -> bool {
    let Some((at, fails)) = last else { return true };
    let longest = LONGEST_MINUTES.max(every_minutes.into());
    // Twice as long after each look that did not work.
    let minutes = i64::from(every_minutes).saturating_mul(1 << fails.min(20)).min(longest);
    let every = minutes * 60_000;
    let moment = |at: i64| (at - offset(place)).div_euclid(every);
    // A clock that was set back must not stop it.
    moment(now) != moment(at)
}

fn offset(place: &str) -> i64 {
    let hash = Sha256::digest(place.as_bytes());
    let number = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
    i64::from(number % 3_600_000)
}

/// A question to a Git host, for all services that wait for its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub host: String,
    pub team_id: String,
    /// When it was asked last. Empty comes first.
    pub last: Option<i64>,
    pub services: Vec<String>,
}

/// The questions of one round, by host. Those left out come first in the next one, because they
/// waited longest by then.
pub fn round(mut questions: Vec<Question>) -> Vec<Vec<Question>> {
    questions.sort_by_key(|question| question.last);
    let (mut hosts, mut teams) = (BTreeMap::<String, usize>::new(), BTreeMap::new());
    let mut round: Vec<Vec<Question>> = Vec::new();
    for question in questions {
        let of_team: &mut usize = teams.entry(question.team_id.clone()).or_default();
        if *of_team == MOST_PER_TEAM {
            continue;
        }
        let of_host = *hosts.entry(question.host.clone()).or_insert_with(|| {
            round.push(Vec::new());
            round.len() - 1
        });
        if round[of_host].len() < MOST_PER_HOST {
            *of_team += 1;
            round[of_host].push(question);
        }
    }
    round
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    /// The minutes of a day at which it looks.
    fn looks(place: &str, every: u32, fails: u32) -> Vec<i64> {
        let mut last = Some((0, fails));
        let mut looks = Vec::new();
        for minute in 1..=24 * 60 {
            if is_due(place, every, last, minute * MINUTE) {
                last = Some((minute * MINUTE, fails));
                looks.push(minute);
            }
        }
        looks
    }

    #[test]
    fn it_looks_as_often_as_wanted_and_apps_with_the_same_code_together() {
        assert!(is_due("a", 60, None, 0));
        let often = looks("a", 5, 0);
        assert_eq!(often.len(), 288);
        for (every, count) in [(15, 96), (60, 24)] {
            let some = looks("a", every, 0);
            assert_eq!(some.len(), count);
            assert!(some.iter().all(|minute| often.contains(minute)), "{some:?}");
        }
    }

    #[test]
    fn places_are_spread_out() {
        let mut minutes: Vec<_> = (0..50).map(|n| looks(&format!("place {n}"), 60, 0)[0]).collect();
        minutes.sort_unstable();
        minutes.dedup();
        assert!(minutes.len() > 20, "{minutes:?}");
    }

    #[test]
    fn after_errors_it_looks_less_often_but_never_stops() {
        assert_eq!(looks("a", 5, 1).len(), 144);
        assert_eq!(looks("a", 5, 4).len(), 18);
        for every in [5, 15, 60] {
            assert_eq!(looks("a", every, u32::MAX).len(), 4);
        }
    }

    #[test]
    fn a_clock_that_was_set_back_does_not_stop_it() {
        assert!(is_due("a", 5, Some((1000 * MINUTE, 0)), 10 * MINUTE));
    }

    fn question(host: &str, team: usize, last: Option<i64>) -> Question {
        let team_id = format!("team {team}");
        Question { host: host.into(), team_id, last, services: vec![] }
    }

    #[test]
    fn neither_a_host_nor_a_team_gets_too_much_of_a_round() {
        let one_team = (0..50).map(|n| question(&format!("host {n}"), 1, Some(n))).collect();
        let asked: Vec<_> = round(one_team).into_iter().flatten().collect();
        assert_eq!(asked.len(), MOST_PER_TEAM);
        assert_eq!(asked[0].last, Some(0));

        let mut one_host: Vec<_> =
            (0..50).map(|n| question("github", n, Some(100 - n as i64))).collect();
        one_host.push(question("github", 60, None));
        one_host.push(question("other", 1, Some(500)));
        let asked = round(one_host);
        assert_eq!(asked.iter().map(Vec::len).collect::<Vec<_>>(), [MOST_PER_HOST, 1]);
        // A team that has no question left takes no place away from the others.
        let mut mixed: Vec<_> = (0..11).map(|n| question("a", 1, Some(n))).collect();
        mixed.extend([question("b", 1, Some(11)), question("c", 2, Some(12))]);
        assert_eq!(round(mixed).iter().map(Vec::len).collect::<Vec<_>>(), [MOST_PER_TEAM, 1]);
        // Who waited longest comes first.
        assert_eq!((asked[0][0].last, asked[0][1].last), (None, Some(51)));
    }
}
