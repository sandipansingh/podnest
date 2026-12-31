//! The times of a week when an app is not deployed.

use std::str::FromStr;

use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use podnest_core::{Error, Result};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

const MINUTE_MS: i64 = 60 * 1000;
const DAY: usize = 24 * 60;
const WEEK: usize = 7 * DAY;
/// A deploy that waits behind others must still get its turn before the next quiet time.
const LEAST_OPEN: usize = 60;
const MOST_WINDOWS: usize = 20;

/// When an app is not deployed
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DeployTimes {
    /// Such as Asia/Kolkata
    pub time_zone: String,
    pub quiet: Vec<QuietTime>,
}

/// A time of the day on some days of the week
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct QuietTime {
    /// 1 is Monday and 7 is Sunday
    pub days: Vec<u8>,
    /// Such as 17:00
    pub from: String,
    /// It ends on the next day if this is not after `from`
    pub until: String,
}

/// Each minute of a week, from Monday 00:00 on the clock of one time zone. So a day with 23 or 25
/// hours needs no care: what the clock shows decides.
pub struct Quiet {
    zone: Tz,
    minutes: Vec<bool>,
}

impl Quiet {
    pub fn parse(times: &DeployTimes) -> Result<Self> {
        let zone = zone(&times.time_zone)?;
        if times.quiet.is_empty() || times.quiet.len() > MOST_WINDOWS {
            let message = format!("Give 1 to {MOST_WINDOWS} times without deploys.");
            return Err(Error::invalid("quiet", message));
        }
        let mut minutes = vec![false; WEEK];
        for quiet in &times.quiet {
            if quiet.days.is_empty() || quiet.days.iter().any(|day| !(1..=7).contains(day)) {
                return Err(Error::invalid("quiet", "Choose at least one day of the week."));
            }
            let (from, until) = (minute(&quiet.from)?, minute(&quiet.until)?);
            let length = if until > from { until - from } else { until + DAY - from };
            for day in &quiet.days {
                let start = (usize::from(*day) - 1) * DAY + from;
                (start..start + length).for_each(|at| minutes[at % WEEK] = true);
            }
        }
        // Twice around, because the longest open time may lie around the start of the week.
        let mut open = 0;
        let long_enough = minutes.iter().cycle().take(2 * WEEK).any(|quiet| {
            open = if *quiet { 0 } else { open + 1 };
            open >= LEAST_OPEN
        });
        if !long_enough {
            return Err(Error::invalid(
                "quiet",
                "Leave at least one hour in the week for deploys, or none could ever start.",
            ));
        }
        Ok(Self { zone, minutes })
    }

    fn holds(&self, ms: i64) -> bool {
        let Some(at) = Utc.timestamp_millis_opt(ms).single() else { return false };
        let at = at.with_timezone(&self.zone);
        let day = at.weekday().num_days_from_monday() as usize;
        self.minutes[day * DAY + (at.hour() * 60 + at.minute()) as usize]
    }

    /// When the next deploy may start, if not now.
    pub fn opens_at(&self, now_ms: i64) -> Option<i64> {
        if !self.holds(now_ms) {
            return None;
        }
        let start = now_ms - now_ms.rem_euclid(MINUTE_MS);
        // Two weeks, because the only open hour of one may fall out when the clocks change.
        let later = (1..=2 * WEEK as i64).map(|minutes| start + minutes * MINUTE_MS);
        let last = start + 2 * WEEK as i64 * MINUTE_MS;
        Some(later.into_iter().find(|at| !self.holds(*at)).unwrap_or(last))
    }

    /// Such as "Monday, 4 January, 08:00 (Asia/Kolkata)".
    pub fn in_words(&self, ms: i64) -> String {
        let at = DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_default();
        let at = at.with_timezone(&self.zone);
        format!("{} ({})", at.format("%A, %-d %B, %H:%M"), self.zone.name())
    }
}

fn zone(name: &str) -> Result<Tz> {
    Tz::from_str(name).map_err(|_| {
        Error::invalid("time_zone", "This time zone is not known. Use one like Asia/Kolkata.")
    })
}

/// The minute of the day.
fn minute(time: &str) -> Result<usize> {
    let wrong = || Error::invalid("quiet", "Give a time like 17:00.");
    let (hour, minute) = time.split_once(':').ok_or_else(wrong)?;
    let number = |text: &str, most: usize| {
        let digits = text.len() == 2 && text.chars().all(|c| c.is_ascii_digit());
        let number = text.parse::<usize>().ok().filter(|number| digits && *number <= most);
        number.ok_or_else(wrong)
    };
    Ok(number(hour, 23)? * 60 + number(minute, 59)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text).unwrap().timestamp_millis()
    }

    fn times(zone: &str, quiet: &[(&[u8], &str, &str)]) -> DeployTimes {
        let quiet = quiet.iter().map(|(days, from, until)| QuietTime {
            days: days.to_vec(),
            from: (*from).to_owned(),
            until: (*until).to_owned(),
        });
        DeployTimes { time_zone: zone.to_owned(), quiet: quiet.collect() }
    }

    #[track_caller]
    fn opens(zone: &str, quiet: &[(&[u8], &str, &str)], now: &str, expected: Option<&str>) {
        let quiet = Quiet::parse(&times(zone, quiet)).unwrap();
        assert_eq!(quiet.opens_at(at(now)), expected.map(at), "{now}");
    }

    /// Friday from 17:00 until Monday 08:00. 1 January 2027 is a Friday.
    const WEEKEND: &[(&[u8], &str, &str)] =
        &[(&[5], "17:00", "00:00"), (&[6, 7], "00:00", "00:00"), (&[1], "00:00", "08:00")];

    #[test]
    fn a_weekend_is_one_long_quiet_time_in_its_time_zone() {
        for (now, expected) in [
            ("2027-01-01T16:59:59+05:30", None),
            ("2027-01-01T17:00:00+05:30", Some("2027-01-04T08:00:00+05:30")),
            ("2027-01-03T12:34:56+05:30", Some("2027-01-04T08:00:00+05:30")),
            ("2027-01-04T07:59:59+05:30", Some("2027-01-04T08:00:00+05:30")),
            ("2027-01-04T08:00:00+05:30", None),
        ] {
            opens("Asia/Kolkata", WEEKEND, now, expected);
        }
        // The same moment is Friday noon in London.
        opens("Europe/London", WEEKEND, "2027-01-01T17:30:00+05:30", None);
    }

    #[test]
    fn a_night_ends_on_the_next_day_also_from_sunday_to_monday() {
        let night: &[(&[u8], &str, &str)] = &[(&[1, 7], "22:00", "06:00")];
        opens("UTC", night, "2027-01-03T23:00:00Z", Some("2027-01-04T06:00:00Z"));
        opens("UTC", night, "2027-01-05T05:59:00Z", Some("2027-01-05T06:00:00Z"));
        opens("UTC", night, "2027-01-05T22:30:00Z", None);
    }

    #[test]
    fn the_clock_on_the_wall_decides_when_it_is_changed() {
        let early: &[(&[u8], &str, &str)] = &[(&[7], "01:00", "04:00")];
        // 02:00 to 03:00 does not exist on this day in Berlin.
        let (before, after) = ("2027-03-28T01:30:00+01:00", "2027-03-28T04:00:00+02:00");
        opens("Europe/Berlin", early, before, Some(after));
        // It is there twice on this one.
        let (before, after) = ("2027-10-31T01:30:00+02:00", "2027-10-31T04:00:00+01:00");
        opens("Europe/Berlin", early, before, Some(after));
        // An end that does not exist, too.
        let ends: &[(&[u8], &str, &str)] = &[(&[7], "01:00", "02:30")];
        let (before, after) = ("2027-03-28T01:30:00+01:00", "2027-03-28T03:00:00+02:00");
        opens("Europe/Berlin", ends, before, Some(after));
    }

    #[test]
    fn mistakes_are_named() {
        let all: &[u8] = &[1, 2, 3, 4, 5, 6, 7];
        let many = vec![(all, "01:00", "02:00"); 21];
        for (zone, quiet, field) in [
            ("Mars", WEEKEND, "time_zone"),
            ("UTC", &[], "quiet"),
            ("UTC", &many, "quiet"),
            ("UTC", &[(&[] as &[u8], "01:00", "02:00")], "quiet"),
            ("UTC", &[(&[0], "01:00", "02:00")], "quiet"),
            ("UTC", &[(&[8], "01:00", "02:00")], "quiet"),
            ("UTC", &[(&[1], "24:00", "02:00")], "quiet"),
            ("UTC", &[(&[1], "1:00", "02:00")], "quiet"),
            ("UTC", &[(&[1], "+1:00", "02:00")], "quiet"),
            ("UTC", &[(&[1], "", "02:00")], "quiet"),
            // No time is left, or too little.
            ("UTC", &[(all, "00:00", "00:00")], "quiet"),
            ("UTC", &[(all, "00:30", "00:00")], "quiet"),
        ] {
            let Err(Error::Invalid { field: found, .. }) = Quiet::parse(&times(zone, quiet)) else {
                panic!("{zone} {quiet:?}")
            };
            assert_eq!(found, field, "{zone} {quiet:?}");
        }
        // One hour in the week is enough.
        let most: &[(&[u8], &str, &str)] =
            &[(&[1, 2, 3, 4, 5, 6], "00:00", "00:00"), (&[7], "01:00", "00:00")];
        opens("UTC", most, "2027-01-04T00:00:00Z", Some("2027-01-10T00:00:00Z"));
    }
}
