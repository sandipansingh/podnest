//! Tells a team about its domains before visitors notice: one that does not lead here any more, one
//! that gets no certificate or no new one in time, and a certificate of its own that ends soon.
//!
//! It asks nobody. It reads what `domains` found out and what the certificates say, and keeps
//! nothing in memory.

mod own;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use podnest_actions::{
    Cx,
    areas::{
        domains::{ACTIVE, Check, checks},
        services::Found,
        site_rules::certificates::{OF_DATABASES, facts},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{alerts, certificates, domains},
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::notifications::{Level, Notice};

pub use own::check as check_own;

use crate::{
    monitoring::trouble::{Subject, close, open},
    work::Every,
};

const HOUR: i64 = 60 * 60 * 1000;
const DAY: i64 = 24 * HOUR;
/// The names of all alerts here start with this, and end with a colon and what they are about.
const OURS: &str = "domain.";
const ENDING: &str = "domain.certificate_ending:";
const LAST_DAYS: &str = "domain.certificate_last_days:";

inventory::submit! {
    Every {
        name: "domain alerts",
        seconds: 5 * 60,
        run: |engine| Box::pin(async move { check(&engine.cx, engine.config.dashboard_domain.as_deref()).await }),
    }
}

enum State {
    Wrong,
    /// It is too early to say, or nobody knows.
    Unsure,
    Fine,
}

/// Something that can be wrong, and what to say then and when it is over.
struct Look {
    service_id: String,
    state: State,
    wrong: Notice,
    /// `None` if another message says it already.
    fine: Option<Notice>,
}

/// Looks at everything once. The dashboard's domain is for the links in the messages.
pub async fn check(cx: &Cx, dashboard: Option<&str>) -> Result<()> {
    let db = cx.db.read();
    let known = alerts::Entity::find()
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::Rule.starts_with(OURS))
        .all(db)
        .await?;
    let rows = domains::Entity::find()
        .filter(domains::Column::Status.eq(ACTIVE))
        .filter(domains::Column::IsOff.eq(false))
        .order_by_asc(domains::Column::Id)
        .all(db)
        .await?;
    if known.is_empty() && rows.is_empty() {
        return Ok(());
    }

    let mut looks = Looks::new();
    let checks = checks(db, rows.iter().map(|row| &*row.id)).await?;
    for row in &rows {
        if let Some(check) = checks.get(&row.id) {
            at_domain(cx, row, check, &mut looks);
        }
    }
    at_certificates(cx, &rows, &known, &mut looks).await?;

    let mut failed = None;
    for ((rule, service_id), look) in &looks {
        let alert = known
            .iter()
            .find(|alert| alert.rule == *rule && alert.service_id.as_deref() == Some(service_id));
        // One that cannot be told must not hide the others.
        if let Err(error) = tell(cx, dashboard, rule, look, alert).await {
            failed = Some(error);
        }
    }
    // The domain was deleted, or uses another certificate.
    for alert in &known {
        let service_id = alert.service_id.clone().unwrap_or_default();
        if !looks.contains_key(&(alert.rule.clone(), service_id.clone())) {
            let other = another(cx, &rows, &alert.rule, &service_id, &looks).await?;
            close(&cx.db, &*cx.clock, dashboard, alert, other.as_ref()).await?;
        }
    }
    failed.map_or(Ok(()), Err)
}

/// By the name of the alert and the service.
type Looks = BTreeMap<(String, String), Look>;

async fn tell(
    cx: &Cx,
    dashboard: Option<&str>,
    rule: &str,
    look: &Look,
    alert: Option<&alerts::Model>,
) -> Result<()> {
    if alert.is_none() && !matches!(look.state, State::Wrong) {
        return Ok(());
    }
    let found = match Found::find_active(cx.db.read(), &look.service_id).await {
        Ok(found) => Some(found),
        // It is in the bin.
        Err(Error::NotFound { .. }) => None,
        Err(error) => return Err(error),
    };
    match (found, alert, &look.state) {
        (None, Some(alert), _) => close(&cx.db, &*cx.clock, dashboard, alert, None).await,
        (Some(_), Some(alert), State::Fine) => {
            close(&cx.db, &*cx.clock, dashboard, alert, look.fine.as_ref()).await
        }
        (Some(found), None, State::Wrong) => {
            let subject = Subject::Service(look.service_id.clone());
            let team = &found.place.project.team_id;
            open(&cx.db, &*cx.clock, dashboard, team, rule, subject, &look.wrong).await
        }
        _ => Ok(()),
    }
}

fn at_domain(cx: &Cx, row: &domains::Model, check: &Check, looks: &mut Looks) {
    let host = &row.host;
    // Only a second look, at least an hour later, tells that it stays like this.
    let state = |since: Option<i64>| match since {
        None => State::Fine,
        Some(since) if check.checked_at - since >= HOUR => State::Wrong,
        Some(_) => State::Unsure,
    };
    let mut add = |kind: &str, state, wrong: Notice, fine: Option<Notice>| {
        let service_id = row.service_id.clone();
        let look = Look { service_id: service_id.clone(), state, wrong, fine };
        looks.insert((format!("{OURS}{kind}:{host}"), service_id), look);
    };
    let why = check.problem.clone().unwrap_or_default();
    add(
        "away",
        state(check.away_since),
        notice(
            cx,
            "domain.away",
            Level::Error,
            format!("{host} does not lead here as it should"),
            format!("Visitors may not find the site. {why}"),
        ),
        Some(notice(
            cx,
            "domain.back",
            Level::Success,
            format!("{host} leads here again"),
            String::new(),
        )),
    );
    let certificate = match state(check.no_certificate_since) {
        // The other message has the reason.
        State::Wrong if check.away_since.is_some() => State::Unsure,
        state => state,
    };
    add(
        "no_certificate",
        certificate,
        notice(
            cx,
            "domain.no_certificate",
            Level::Error,
            format!("{host} has no certificate"),
            format!("Browsers do not open the site. {why}"),
        ),
        Some(notice(
            cx,
            "domain.certificate_ok",
            Level::Success,
            format!("{host} has a certificate"),
            String::new(),
        )),
    );
    add(
        "not_renewed",
        // Caddy may just have begun to look after an old one that it still had.
        match state(check.not_renewed_since) {
            // The domain has to lead here first, and that has a message.
            State::Wrong if check.away_since.is_some() => State::Unsure,
            state => state,
        },
        notice(
            cx,
            "domain.not_renewed",
            Level::Error,
            format!("{host} gets no new certificate"),
            format!("Browsers do not open the site without one. {why}"),
        ),
        // Once it ended, there is a message about that.
        check.ready.then(|| {
            notice(
                cx,
                "domain.certificate_ok",
                Level::Success,
                format!("{host} has a new certificate"),
                String::new(),
            )
        }),
    );
}

/// What to say if the app's domains go on without the certificate of this alert. Nothing if none is
/// left, or if the new one ends soon too, which has a message of its own.
async fn another(
    cx: &Cx,
    rows: &[domains::Model],
    rule: &str,
    service_id: &str,
    looks: &Looks,
) -> Result<Option<Notice>> {
    let of_certificate = |rule: &str| rule.starts_with(ENDING) || rule.starts_with(LAST_DAYS);
    let is_wrong = |((rule, service), look): (&(String, String), &Look)| {
        service == service_id && of_certificate(rule) && matches!(look.state, State::Wrong)
    };
    let hosts = hosts_of(rows.iter().filter(|row| row.service_id == service_id));
    if !of_certificate(rule)
        || hosts.is_empty()
        || looks.iter().any(is_wrong)
        || !is_active(cx, service_id).await?
    {
        return Ok(None);
    }
    let title = "A certificate that ends soon is not used any more".to_owned();
    let text = format!("{} went on to another one.", hosts.join(", "));
    Ok(Some(notice(cx, "domain.certificate_replaced", Level::Success, title, text)))
}

fn hosts_of<'a>(rows: impl Iterator<Item = &'a domains::Model>) -> Vec<&'a str> {
    rows.map(|row| &*row.host).collect::<BTreeSet<_>>().into_iter().collect()
}

/// `false` if the service, its environment or its project is in the bin.
async fn is_active(cx: &Cx, service_id: &str) -> Result<bool> {
    match Found::find_active(cx.db.read(), service_id).await {
        Ok(_) => Ok(true),
        Err(Error::NotFound { .. }) => Ok(false),
        Err(error) => Err(error),
    }
}

/// The certificates that people brought and that a domain uses. `at_domain` is about the others.
async fn at_certificates(
    cx: &Cx,
    rows: &[domains::Model],
    known: &[alerts::Model],
    looks: &mut Looks,
) -> Result<()> {
    let mut used: HashMap<&str, Vec<&domains::Model>> = HashMap::new();
    let mut active = HashMap::new();
    for row in rows {
        let Some(id) = &row.certificate_id else { continue };
        if !active.contains_key(&row.service_id) {
            active.insert(&row.service_id, is_active(cx, &row.service_id).await?);
        }
        // Nobody hears anything about what is in the bin, so it must not stand for the others.
        if active[&row.service_id] {
            used.entry(id).or_default().push(row);
        }
    }
    if used.is_empty() {
        return Ok(());
    }
    let found = certificates::Entity::find()
        .filter(certificates::Column::Id.is_in(used.keys().copied()))
        .all(cx.db.read())
        .await?;
    let now = cx.clock.now_ms();
    for certificate in found {
        if certificate.name.starts_with(OF_DATABASES) {
            continue;
        }
        let left = certificate.expires_at - now;
        // One that is made for only some days is always near its end.
        let whole = facts(&certificate.chain)
            .map_or(i64::MAX, |facts| facts.expires_at.saturating_sub(facts.starts_at));
        let soon = left <= (14 * DAY).min(whole / 3);
        let last_days = left <= (3 * DAY).min(whole / 10);
        let [ending, last] = [ENDING, LAST_DAYS].map(|rule| format!("{rule}{}", certificate.id));
        let open = known.iter().filter(|alert| alert.rule == ending || alert.rule == last);

        let domains = &used[&*certificate.id];
        // Those who hear about only one app hear it for the first one, and hear the end too.
        let same = domains.iter().find(|row| {
            open.clone().any(|alert| alert.service_id.as_ref() == Some(&row.service_id))
        });
        let service_id = same.unwrap_or(&domains[0]).service_id.clone();
        let name = &certificate.name;
        let days = match left / DAY {
            0 => "less than a day".to_owned(),
            1 => "1 day".to_owned(),
            days => format!("{days} days"),
        };
        let ends = if left <= 0 { "has ended".to_owned() } else { format!("ends in {days}") };
        // A place that hears only about this app must not see the domains of others.
        let hosts = hosts_of(domains.iter().filter(|row| row.service_id == service_id).copied());
        let others = hosts_of(domains.iter().filter(|row| row.service_id != service_id).copied());
        let others = match others.len() {
            0 => String::new(),
            1 => " and 1 domain of another app".to_owned(),
            count => format!(" and {count} domains of other apps"),
        };
        let wrong = || {
            let title = format!("The certificate {name} {ends}");
            let text = format!(
                "It is used for {}{others}. Replace it to go on with your own. Otherwise Podnest \
                 tries to get one from Let's Encrypt shortly before the end.",
                hosts.join(", ")
            );
            notice(cx, "domain.certificate_ending", Level::Warning, title, text)
        };
        let fine = || {
            let title = format!("The certificate {name} was replaced");
            let text = format!("The new one is good for {days}.");
            notice(cx, "domain.certificate_replaced", Level::Success, title, text)
        };
        // Only one of the two is open at a time.
        for (rule, is_wrong) in [(ending, soon && !last_days), (last, last_days)] {
            let look = Look {
                service_id: service_id.clone(),
                state: if is_wrong { State::Wrong } else { State::Fine },
                wrong: wrong(),
                fine: (!soon).then(fine),
            };
            looks.insert((rule, service_id.clone()), look);
        }
    }
    Ok(())
}

fn notice(cx: &Cx, event: &str, level: Level, title: String, text: String) -> Notice {
    Notice {
        event: event.to_owned(),
        level,
        title,
        text: text.trim_end().to_owned(),
        facts: Vec::new(),
        url: None,
        at_ms: cx.clock.now_ms(),
    }
}
