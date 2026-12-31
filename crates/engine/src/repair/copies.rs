//! Copies of Podnest's own SQLite database, in case its file is damaged one day. A backup to
//! another place is still needed: these are on the same disk.

use std::path::PathBuf;

use podnest_actions::LOCAL_SERVER;
use podnest_core::Result;
use time::{
    Duration, OffsetDateTime, format_description::BorrowedFormatItem, macros::format_description,
};

use crate::{Engine, work::Every};

const KEEP: usize = 4;
const NAME: &[BorrowedFormatItem<'_>] =
    format_description!("podnest-[year][month][day]T[hour][minute][second]Z");
/// A new copy each time engine starts would push out the older ones.
const HOURS_BETWEEN: i64 = 5;

inventory::submit! {
    Every {
        name: "database.copy",
        seconds: 6 * 60 * 60,
        run: |engine| Box::pin(async move { copy(&engine).await }),
    }
}

/// Makes a copy, unless the newest one is young or the disk is almost full.
async fn copy(engine: &Engine) -> Result<()> {
    let db = &engine.cx.db;
    let now = OffsetDateTime::from_unix_timestamp(engine.cx.clock.now_ms() / 1000);
    let now = now.unwrap_or(OffsetDateTime::UNIX_EPOCH);
    if has_recent(&db.copies()?, now) {
        return Ok(());
    }
    if engine.host(LOCAL_SERVER).await?.disk().await?.is_full() {
        tracing::warn!("no copy of Podnest's database is made, because the disk is almost full");
        return Ok(());
    }
    // podnest-admin must not give a version the tables of a newer one.
    let name = format!("{}_{}", name_of(now), env!("CARGO_PKG_VERSION"));
    db.copy(&name, KEEP).await.map(drop)
}

/// A copy from the future was made while the clock was wrong, so it says nothing.
fn has_recent(copies: &[PathBuf], now: OffsetDateTime) -> bool {
    let recent = name_of(now - Duration::hours(HOURS_BETWEEN))..=name_of(now);
    copies.iter().any(|copy| {
        let name = copy.file_name().unwrap_or_default().to_string_lossy();
        name.split('_').next().is_some_and(|name| recent.contains(&name.to_owned()))
    })
}

fn name_of(time: OffsetDateTime) -> String {
    time.format(NAME).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn only_a_copy_from_the_last_hours_counts() {
        let now = datetime!(2027-01-04 12:00 UTC);
        let has = |name: &str| has_recent(&[format!("/copies/{name}_0.1.0.db").into()], now);
        assert!(!has_recent(&[], now));
        assert!(has("podnest-20270104T120000Z"));
        assert!(has("podnest-20270104T080000Z"));
        assert!(!has("podnest-20270104T060000Z"));
        assert!(!has("podnest-20310104T120000Z"), "the clock was wrong once");
    }
}
