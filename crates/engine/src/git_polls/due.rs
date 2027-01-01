//! When it is time to look again, and at what first.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

/// Of one round. The next one starts a minute later.
pub const MOST_PER_HOST: usize = 20;
/// So that one team does not use up the round.
pub const MOST_PER_TEAM: usize = 10;
/// Of the questions at the same moment, so that slow hosts of one team leave room for the others.
const TEAM_AT_ONCE: usize = 2;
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Question {
    pub host: String,
    pub team_id: String,
    /// The code it is about.
    pub place: String,
    /// When it was asked last. Empty comes first.
    pub last: Option<i64>,
    pub services: Vec<String>,
}

/// The questions of one round, in their order: the first one of each team before the second one of
/// any. Those left out come first in the next round, because they waited longest by then.
pub fn round(mut questions: Vec<Question>) -> Vec<Question> {
    questions.sort_by_key(|question| question.last);
    let mut teams = BTreeMap::<String, usize>::new();
    let mut ordered: Vec<(usize, Question)> = Vec::with_capacity(questions.len());
    for question in questions {
        let of_team = teams.entry(question.team_id.clone()).or_default();
        ordered.push((*of_team, question));
        *of_team += 1;
    }
    ordered.sort_by_key(|(number, question)| (*number, question.last));
    let (mut hosts, mut teams) = (BTreeMap::<String, usize>::new(), BTreeMap::new());
    ordered.retain(|(_, question)| {
        let of_host = hosts.entry(question.host.clone()).or_default();
        let of_team: &mut usize = teams.entry(question.team_id.clone()).or_default();
        let fits = *of_host < MOST_PER_HOST && *of_team < MOST_PER_TEAM;
        *of_host += usize::from(fits);
        *of_team += usize::from(fits);
        fits
    });
    ordered.into_iter().map(|(_, question)| question).collect()
}

/// Which question may start while these others wait for their answers. Each host gets its questions
/// one after the other.
pub fn next(waiting: &[Question], asking: &[Question]) -> Option<usize> {
    waiting.iter().position(|question| {
        let of_team = asking.iter().filter(|other| other.team_id == question.team_id).count();
        of_team < TEAM_AT_ONCE && asking.iter().all(|other| other.host != question.host)
    })
}

/// A name for the host in an address, the same for all ways to write it.
pub fn host_in(address: &str) -> String {
    let host = match url::Url::parse(address) {
        Ok(url) => url.host_str().unwrap_or_default().to_lowercase(),
        // user@host:path
        Err(_) => {
            let name = address.split(':').next().unwrap_or_default();
            name.rsplit('@').next().unwrap_or_default().to_lowercase()
        }
    };
    match host.trim_end_matches('.') {
        // As the providers of connections are called.
        "github.com" => "github".into(),
        "gitlab.com" => "gitlab".into(),
        "bitbucket.org" => "bitbucket".into(),
        host => host.into(),
    }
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
        Question { host: host.into(), team_id, last, ..Default::default() }
    }

    fn hosts(asked: &[Question]) -> Vec<&str> {
        asked.iter().map(|question| &*question.host).collect()
    }

    #[test]
    fn neither_a_host_nor_a_team_gets_too_much_of_a_round() {
        let one_team = (0..50).map(|n| question(&format!("host {n}"), 1, Some(n))).collect();
        let asked = round(one_team);
        assert_eq!(asked.len(), MOST_PER_TEAM);
        assert_eq!(asked[0].last, Some(0));

        let mut one_host: Vec<_> =
            (0..50).map(|n| question("github", n, Some(100 - n as i64))).collect();
        one_host.push(question("github", 60, None));
        one_host.push(question("other", 61, Some(500)));
        let asked = round(one_host);
        let (github, other) = asked.split_at(MOST_PER_HOST);
        assert!(hosts(github).iter().all(|host| *host == "github"));
        assert_eq!(hosts(other), ["other"]);
        // Who waited longest comes first.
        assert_eq!((asked[0].last, asked[1].last), (None, Some(51)));

        // A team that has no question left takes no place of a host away from the others.
        let mut mixed: Vec<_> = (0..40).map(|n| question("a", 1, Some(n))).collect();
        mixed.push(question("a", 2, Some(50)));
        assert_eq!(round(mixed).len(), MOST_PER_TEAM + 1);
    }

    #[test]
    fn the_first_question_of_each_team_comes_before_the_second_of_any() {
        // The first team waited longer with all of its questions, or chose new branches just now.
        let mut all: Vec<_> = (0..10).map(|n| question(&format!("a{n}"), 1, None)).collect();
        all.extend([question("b0", 2, Some(7)), question("b1", 2, Some(8))]);
        all.push(question("c0", 3, Some(6)));
        assert_eq!(hosts(&round(all))[..5], ["a0", "c0", "b0", "a1", "b1"]);
    }

    #[test]
    fn slow_hosts_of_one_team_leave_room_for_others() {
        let waiting = [
            question("a", 1, None),
            question("b", 1, None),
            question("github", 2, None),
            question("github", 3, None),
            question("c", 3, None),
        ];
        assert_eq!(next(&waiting, &[]), Some(0));
        let mut asking = vec![question("x", 1, None)];
        assert_eq!(next(&waiting, &asking), Some(0));
        asking.push(question("y", 1, None));
        assert_eq!(next(&waiting, &asking), Some(2));
        // A host has one question at a time, whoever asks.
        asking.push(question("github", 2, None));
        assert_eq!(next(&waiting, &asking), Some(4));
        assert_eq!(next(&waiting[..4], &asking), None);
    }

    #[test]
    fn a_host_has_one_name() {
        for (address, name) in [
            ("https://github.com/acme/shop", "github"),
            ("https://ada:secret@GitHub.com.:443/acme/shop.git", "github"),
            ("git@gitlab.com:acme/shop.git", "gitlab"),
            ("ssh://git@Git.acme.test:2222/shop", "git.acme.test"),
            ("https://git.acme.test/other", "git.acme.test"),
        ] {
            assert_eq!(host_in(address), name, "{address}");
        }
    }
}
