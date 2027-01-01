//! Looks once a day at the servers for which somebody asked for it, and tells the first team when
//! security updates or a restart wait. Only that team can do something about it.

use podnest_actions::{
    Feature,
    areas::server_safety::{self as area, RESTART_WAITS, Report, UPDATES_WAIT},
    instance_team,
};
use podnest_core::Result;
use podnest_db::{
    entities::{alerts, jobs, servers},
    kinds::{AlertState, JobState},
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use podnest_integrations::notifications::{Level, Notice};

use crate::{
    Engine,
    monitoring::{
        answers,
        trouble::{self, Subject},
    },
    work::Every,
};

const DAY: i64 = 24 * 60 * 60 * 1000;
/// Automatic updates need a day or two, and nobody wants a message about those.
const PATIENCE: i64 = 3 * DAY;
const MOST_NAMED: usize = 5;

inventory::submit! {
    Every { name: "daily look", seconds: 5 * 60, run: |engine| Box::pin(async move {
        order_due(&engine).await
    }) }
}

/// Orders the looks whose day is over.
#[doc(hidden)]
pub async fn order_due(engine: &Engine) -> Result<()> {
    let cx = &engine.cx;
    for (server_id, daily) in area::all_daily(cx.db.read()).await? {
        let now = cx.clock.now_ms();
        if daily.ordered_at + DAY > now {
            continue;
        }
        let tx = cx.db.begin_write().await?;
        // Switched off, or looked at, since it was read.
        let Some(daily) = area::daily(&*tx, &server_id).await? else { continue };
        match servers::Entity::find_by_id(&server_id).one(&*tx).await? {
            None => area::forget_daily(&tx, &server_id, now).await?,
            // Of a lost server people hear anyway. It is looked at when it is back.
            Some(server) if !answers(&server) => {}
            // An update of Podnest has left it out.
            Some(_) if cx.features.check(&[Feature::SystemUpdates]).is_err() => {}
            Some(_) => {
                let open = jobs::Entity::find()
                    .filter(jobs::Column::GroupKey.eq(area::group(&server_id)))
                    .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
                if open.count(&*tx).await? == 0 {
                    area::order_daily(&tx, &server_id, daily, now).await?;
                }
            }
        }
        tx.commit().await?;
    }
    Ok(())
}

/// Opens and closes the alerts of a server with a daily look, after any look at it.
#[doc(hidden)]
pub async fn tell(engine: &Engine, server_id: &str, report: &Report) -> Result<()> {
    let db = engine.cx.db.read();
    let Some(daily) = area::daily(db, server_id).await? else { return Ok(()) };
    let Some(server) = servers::Entity::find_by_id(server_id).one(db).await? else { return Ok(()) };
    let name = &server.name;
    if report.updates.known {
        let old = daily.since(report.at - PATIENCE);
        let bad = (!old.is_empty()).then(|| {
            let (what, have) = match old.len() {
                1 => ("A security update".to_owned(), "has"),
                count => (format!("{count} security updates"), "have"),
            };
            let text = format!(
                "For {}. Install them under Server safety. Automatic updates leave Docker out.",
                named(&old)
            );
            (format!("{what} for {name} {have} waited for 3 days"), text)
        });
        let good = ("server.updates_done", format!("No security update for {name} waits any more"));
        set(engine, server_id, UPDATES_WAIT, bad, good).await?;
    }
    let bad = report.updates.restart_needed.then(|| {
        let text = "Some updates count only after a restart. Podnest never restarts a server by \
                    itself. Its sites are offline for a few minutes meanwhile.";
        (format!("The server {name} needs a restart"), text.to_owned())
    });
    let good = ("server.restart_done", format!("The server {name} needs no restart any more"));
    set(engine, server_id, RESTART_WAITS, bad, good).await
}

/// `bad` is the title and the text while there is trouble, `good` the event and the title after it.
async fn set(
    engine: &Engine,
    server_id: &str,
    rule: &'static str,
    bad: Option<(String, String)>,
    good: (&str, String),
) -> Result<()> {
    let (cx, dashboard) = (&engine.cx, engine.config.dashboard_domain.as_deref());
    let known = alerts::Entity::find()
        .filter(alerts::Column::ServerId.eq(server_id))
        .filter(alerts::Column::Rule.eq(rule))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .one(cx.db.read())
        .await?;
    let notice = |event: &str, level, title, text| Notice {
        event: event.to_owned(),
        level,
        title,
        text,
        facts: Vec::new(),
        url: None,
        at_ms: cx.clock.now_ms(),
    };
    match (bad, known) {
        (Some((title, text)), None) => {
            let team = instance_team(cx.db.read()).await?;
            let notice = notice(rule, Level::Warning, title, text);
            let subject = Subject::Server(server_id.to_owned());
            trouble::open(&cx.db, &*cx.clock, dashboard, &team, rule, subject, &notice).await
        }
        (None, Some(alert)) => {
            let notice = notice(good.0, Level::Success, good.1, String::new());
            trouble::close(&cx.db, &*cx.clock, dashboard, &alert, Some(&notice)).await
        }
        _ => Ok(()),
    }
}

/// The names come from the server, which can be a stranger's. So nothing in them may mention a
/// person or format a message.
fn named(programs: &[&str]) -> String {
    let allowed = |c: &char| c.is_ascii_alphanumeric() || "+-.".contains(*c);
    let plain = |name: &&str| name.chars().filter(allowed).take(60).collect::<String>();
    let mut text = programs.iter().take(MOST_NAMED).map(plain).collect::<Vec<_>>().join(", ");
    if programs.len() > MOST_NAMED {
        text.push_str(&format!(" and {} more", programs.len() - MOST_NAMED));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_a_server_cannot_write_into_a_chat() {
        let all = ["libstdc++6", "<!channel>", "[a](b)", "d", "e", "f", "g"];
        assert_eq!(named(&all), "libstdc++6, channel, ab, d, e and 2 more");
    }
}
