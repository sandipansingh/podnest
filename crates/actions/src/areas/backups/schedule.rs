use std::str::FromStr;

use chrono::{DateTime, TimeZone, Utc};
use chrono_tz::Tz;
use croner::{
    Cron,
    parser::{CronParser, Seconds, Year},
};
use podnest_core::{Error, Result};

/// When a plan runs: five cron fields, read in one time zone.
pub struct Schedule {
    cron: Cron,
    zone: Tz,
}

impl Schedule {
    pub fn parse(schedule: &str, time_zone: &str) -> Result<Self> {
        let zone = Tz::from_str(time_zone).map_err(|_| {
            Error::invalid("time_zone", "This time zone is not known. Use one like Asia/Kolkata.")
        })?;
        let parser = CronParser::builder().seconds(Seconds::Disallowed).year(Year::Disallowed);
        let cron = parser.build().parse(schedule).map_err(|_| {
            Error::invalid(
                "schedule",
                "This is not a schedule. Use five fields, such as \"0 3 * * *\" for every day at 3.",
            )
        })?;
        let schedule = Self { cron, zone };
        // Such as 30 February.
        if schedule.after(0).is_none() {
            return Err(Error::invalid("schedule", "This time never comes."));
        }
        Ok(schedule)
    }

    /// The first time after this one, in milliseconds.
    pub fn after(&self, ms: i64) -> Option<i64> {
        let from: DateTime<Utc> = Utc.timestamp_millis_opt(ms).single()?;
        let next = self.cron.find_next_occurrence(&from.with_timezone(&self.zone), false).ok()?;
        Some(next.timestamp_millis())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text).unwrap().timestamp_millis()
    }

    #[track_caller]
    fn next(schedule: &str, zone: &str, from: &str, expected: &str) {
        let schedule = Schedule::parse(schedule, zone).unwrap();
        assert_eq!(schedule.after(at(from)), Some(at(expected)));
    }

    #[test]
    fn a_schedule_is_read_in_its_time_zone() {
        next("0 3 * * *", "UTC", "2027-01-04T02:59:59Z", "2027-01-04T03:00:00Z");
        next("0 3 * * *", "UTC", "2027-01-04T03:00:00Z", "2027-01-05T03:00:00Z");
        next("0 3 * * *", "Asia/Kolkata", "2027-01-04T00:00:00Z", "2027-01-04T21:30:00Z");
        // 1 is Monday, and 4 January 2027 is one.
        next("30 2 * * 1", "UTC", "2027-01-04T02:30:00Z", "2027-01-11T02:30:00Z");
    }

    #[test]
    fn a_day_with_another_length_still_has_its_backup() {
        // 02:30 does not exist on this day in Berlin.
        next("30 2 * * *", "Europe/Berlin", "2027-03-27T12:00:00Z", "2027-03-28T01:00:00Z");
        // 02:30 is there twice on this day, and counts once.
        next("30 2 * * *", "Europe/Berlin", "2027-10-30T12:00:00Z", "2027-10-31T00:30:00Z");
        next("30 2 * * *", "Europe/Berlin", "2027-10-31T00:30:00Z", "2027-11-01T01:30:00Z");
    }

    #[test]
    fn mistakes_are_named() {
        for (schedule, zone, field) in [
            ("", "UTC", "schedule"),
            ("0 3 * *", "UTC", "schedule"),
            ("0 0 3 * * *", "UTC", "schedule"),
            ("61 3 * * *", "UTC", "schedule"),
            ("0 0 30 2 *", "UTC", "schedule"),
            ("0 3 * * *", "Mars", "time_zone"),
        ] {
            let Err(Error::Invalid { field: found, .. }) = Schedule::parse(schedule, zone) else {
                panic!("{schedule} {zone}")
            };
            assert_eq!(found, field, "{schedule} {zone}");
        }
    }
}
