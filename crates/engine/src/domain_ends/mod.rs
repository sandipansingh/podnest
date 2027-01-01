//! Tells a team weeks before the registration of one of its domains ends. Without a new one, the
//! site and the mail of this domain stop, and somebody else can buy it.
//!
//! It asks nobody until a team switches it on, and keeps nothing in memory.

pub mod rdap;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    time::Duration,
};

use podnest_actions::{
    Cx,
    areas::{
        domain_ends::{self as area, End, EndState, look_up},
        domains::ACTIVE,
        environments::Place,
    },
};
use podnest_core::Result;
use podnest_db::{
    entities::{alerts, domains, services, teams},
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::notifications::{Level, Notice};
use tokio::time::sleep;

use self::rdap::{Rdap, Registries, Said};
use crate::{
    monitoring::trouble::{Subject, close, open},
    work::Every,
};

const HOUR: i64 = 60 * 60 * 1000;
const DAY: i64 = 24 * HOUR;
const SOON: i64 = 30 * DAY;
const LAST: i64 = 7 * DAY;
/// Most registries slow down who asks too much. The others get their turn an hour later.
const AT_ONCE: usize = 20;
const PAUSE: Duration = Duration::from_secs(1);

// Not `domain.`, because `domain_alerts` closes what it does not know there.
const OURS: &str = "registration.";
const ENDING: &str = "registration.ending:";
const LAST_DAYS: &str = "registration.last_days:";

inventory::submit! {
    Every {
        name: "domain ends",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move {
            let cx = &engine.cx;
            let ours = ours(cx).await?;
            let found = area::found(cx.db.read()).await?;
            if !due(&ours, &found, cx.clock.now_ms()).is_empty() && let Some(real) = Rdap::open().await? {
                ask(cx, &real, PAUSE).await?;
            }
            tell(cx, engine.config.dashboard_domain.as_deref()).await
        }),
    }
}

/// The active domains of a team that wants this: the team, the service and the host.
struct Ours {
    team_id: String,
    service_id: String,
    host: String,
}

async fn ours(cx: &Cx) -> Result<Vec<Ours>> {
    let db = cx.db.read();
    let on = area::teams(db).await?;
    if on.is_empty() {
        return Ok(Vec::new());
    }
    let rows = domains::Entity::find()
        .filter(domains::Column::Status.eq(ACTIVE))
        .order_by_asc(domains::Column::Id)
        .all(db)
        .await?;
    let found = services::Entity::find()
        .filter(services::Column::Id.is_in(rows.iter().map(|row| &row.service_id)))
        .filter(services::Column::DeletedAt.is_null());
    let mut of: HashMap<String, Option<String>> = HashMap::new();
    for service in found.all(db).await? {
        let place = Place::find(db, &service.environment_id).await?;
        let team = place.is_active().then_some(place.project.team_id);
        of.insert(service.id, team.filter(|team| on.contains(team)));
    }
    let ours = rows.into_iter().filter_map(|row| {
        let team_id = of.get(&row.service_id)?.clone()?;
        Some(Ours { team_id, service_id: row.service_id, host: row.host })
    });
    Ok(ours.collect())
}

/// The names to ask for now. Teams take turns, so that one with many domains never holds up the
/// others, and each begins with those that end soon.
fn due(ours: &[Ours], found: &BTreeMap<String, End>, now: i64) -> Vec<String> {
    let soon = |end: &End| end.ends_at.is_some_and(|at| at - now < 2 * SOON);
    let wait = |end: &End| match end.state {
        EndState::Failed => 6 * HOUR,
        EndState::Known if soon(end) => DAY,
        // Nobody can take a year away, so once a week is enough.
        _ => 7 * DAY,
    };
    let mut teams: BTreeMap<&str, BTreeSet<_>> = BTreeMap::new();
    for one in ours {
        let Some((name, end)) = look_up(&one.host, found) else { continue };
        if end.is_none_or(|end| now - end.asked_at >= wait(end)) {
            let order = (!end.is_some_and(soon), end.map(|end| end.asked_at), name);
            teams.entry(&one.team_id).or_default().insert(order);
        }
    }
    let turns = teams.into_values().flat_map(|names| names.into_iter().enumerate());
    let mut turns: Vec<_> = turns.collect();
    turns.sort_unstable();
    let mut seen = BTreeSet::new();
    let names = turns.into_iter().map(|(_, (.., name))| name);
    names.filter(|name| seen.insert(*name)).map(str::to_owned).collect()
}

/// Asks for the names that are due, a few at a time.
pub async fn ask(cx: &Cx, registries: &dyn Registries, pause: Duration) -> Result<()> {
    let ours = ours(cx).await?;
    let mut found = area::found(cx.db.read()).await?;
    let mut asked = BTreeSet::new();
    while asked.len() < AT_ONCE {
        // Again each time: an answer can show that a longer name is the right one.
        let names = due(&ours, &found, cx.clock.now_ms());
        let Some(name) = names.into_iter().find(|name| !asked.contains(name)) else {
            return Ok(());
        };
        if !asked.is_empty() {
            sleep(pause).await;
        }
        let said = registries.ask(&name).await;
        let before = found.get(&name).and_then(|end| end.ends_at);
        let (state, ends_at) = match (said, before) {
            (Said::Ends(at), _) => (EndState::Known, Some(at)),
            (Said::NoAnswer, _) => (EndState::Failed, before),
            // It was registered, so now it is lost, or its registry stopped telling. Either way the
            // last known end still counts.
            (_, Some(_)) => (EndState::Known, before),
            (Said::NotRegistered, None) => (EndState::NotRegistered, None),
            (Said::Nothing, None) => (EndState::Silent, None),
        };
        let end = End { state, asked_at: cx.clock.now_ms(), ends_at };
        let tx = cx.db.begin_write().await?;
        area::save(&tx, &name, Some(&end)).await?;
        tx.commit().await?;
        found.insert(name.clone(), end);
        asked.insert(name);
    }
    Ok(())
}

/// Opens and closes the alerts, from what is saved. The dashboard's domain is for the links.
pub async fn tell(cx: &Cx, dashboard: Option<&str>) -> Result<()> {
    let db = cx.db.read();
    let known = alerts::Entity::find()
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::Rule.starts_with(OURS))
        .all(db)
        .await?;
    let found = area::found(db).await?;
    let on = area::teams(db).await?;
    if known.is_empty() && found.is_empty() && on.is_empty() {
        return Ok(());
    }
    let ours = ours(cx).await?;
    tidy(cx, &ours, &found, &on).await?;

    // Each name once for each team, with the first app that uses it.
    let mut names: BTreeMap<(&str, &str), (&str, i64)> = BTreeMap::new();
    for one in &ours {
        if let Some((name, Some(End { ends_at: Some(at), .. }))) = look_up(&one.host, &found) {
            names.entry((&one.team_id, name)).or_insert((&one.service_id, *at));
        }
    }
    let now = cx.clock.now_ms();
    for ((team, name), (service_id, at)) in &names {
        let left = at - now;
        let wanted = if left <= LAST {
            Some(LAST_DAYS)
        } else if left <= SOON {
            Some(ENDING)
        } else {
            None
        };
        let Some(wanted) = wanted.map(|rule| format!("{rule}{name}")) else { continue };
        if !known.iter().any(|alert| alert.team_id == *team && alert.rule == wanted) {
            let subject = Subject::Service((*service_id).to_owned());
            let notice = ends(cx, name, left);
            open(&cx.db, &*cx.clock, dashboard, team, &wanted, subject, &notice).await?;
        }
    }
    for alert in &known {
        let name = alert.rule.split_once(':').map_or("", |(_, name)| name);
        let left = names.get(&(&*alert.team_id, name)).map(|(_, at)| at - now);
        let (over, renewed) = match left {
            // The domain is gone, or the team switched this off.
            None => (true, false),
            Some(left) if left > SOON => (true, true),
            // The message about the last days takes its place.
            Some(left) => (left <= LAST && alert.rule.starts_with(ENDING), false),
        };
        if over {
            let notice = renewed.then(|| {
                let title = format!("The domain {name} was renewed");
                let days = left.unwrap_or_default() / DAY;
                notice(
                    cx,
                    "domain.registration_renewed",
                    Level::Success,
                    title,
                    format!("It is registered for {days} more days."),
                )
            });
            close(&cx.db, &*cx.clock, dashboard, alert, notice.as_ref()).await?;
        }
    }
    Ok(())
}

/// Forgets names that no domain needs any more, and teams that are gone.
async fn tidy(
    cx: &Cx,
    ours: &[Ours],
    found: &BTreeMap<String, End>,
    on: &BTreeSet<String>,
) -> Result<()> {
    let needed: BTreeSet<_> = ours.iter().flat_map(|one| area::names_of(&one.host)).collect();
    let old: Vec<_> = found.keys().filter(|name| !needed.contains(name.as_str())).collect();
    let there = teams::Entity::find().filter(teams::Column::Id.is_in(on)).all(cx.db.read()).await?;
    let gone: Vec<_> = on.iter().filter(|id| !there.iter().any(|team| team.id == **id)).collect();
    if old.is_empty() && gone.is_empty() {
        return Ok(());
    }
    let tx = cx.db.begin_write().await?;
    for name in old {
        area::save(&tx, name, None).await?;
    }
    for id in gone {
        area::forget_team(&tx, id).await?;
    }
    tx.commit().await
}

fn ends(cx: &Cx, name: &str, left: i64) -> Notice {
    let when = match left / DAY {
        _ if left <= 0 => "has ended".to_owned(),
        0 => "ends in less than a day".to_owned(),
        1 => "ends in 1 day".to_owned(),
        days => format!("ends in {days} days"),
    };
    let level = if left <= LAST { Level::Error } else { Level::Warning };
    let text = "Renew it where you bought it. Otherwise its sites and its mail stop, and somebody \
                else can buy it. If it renews by itself, check that the payment there still works."
        .to_owned();
    notice(cx, "domain.registration_ending", level, format!("The domain {name} {when}"), text)
}

fn notice(cx: &Cx, event: &str, level: Level, title: String, text: String) -> Notice {
    Notice {
        event: event.to_owned(),
        level,
        title,
        text,
        facts: Vec::new(),
        url: None,
        at_ms: cx.clock.now_ms(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teams_take_turns_and_what_ends_soon_goes_first() {
        let now = 1000 * DAY;
        let one = |team: &str, host: &str| Ours {
            team_id: team.into(),
            service_id: "svc".into(),
            host: host.into(),
        };
        let mut ours: Vec<_> = (0..50).map(|at| one("big", &format!("new{at:02}.test"))).collect();
        ours.extend([one("small", "later.test"), one("small", "soon.test")]);
        // Both teams use this one, and it is asked for once.
        ours.push(one("small", "new00.test"));
        let known = |asked_ago: i64, left: i64| End {
            state: EndState::Known,
            asked_at: now - asked_ago * DAY,
            ends_at: Some(now + left * DAY),
        };
        let found = BTreeMap::from([
            ("later.test".to_owned(), known(8, 300)),
            ("soon.test".to_owned(), known(1, 20)),
        ]);
        let names = due(&ours, &found, now);
        assert_eq!(names.len(), 52);
        assert_eq!(names[0], "soon.test");
        assert!(names[..5].contains(&"later.test".to_owned()), "{names:?}");
    }
}
