//! Tells the first team when the certificates of the install itself are not renewed: the one of the
//! dashboard, the one for all names below the apps domain, and the single ones of apps there.
//!
//! What is wrong is saved with the time since when, because Caddy gets most certificates within a
//! minute, and only those that stay away are trouble.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use podnest_actions::{LOCAL_SERVER, areas::fronts, instance_team};
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    entities::{alerts, servers, settings},
    kinds::AlertState,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::OnConflict},
    values::Json,
};
use podnest_integrations::notifications::{Level, Notice};
use serde_json::json;
use tokio::time::timeout;

use super::{DAY, HOUR, notice};
use crate::{
    Engine,
    domains::{self, above, is_late},
    monitoring::trouble::{Subject, close, open},
    routes::Tls,
    site_rules::certificates,
    sites,
    work::Every,
};

const DASHBOARD: &str = "server.dashboard_certificate";
const STAR: &str = "server.star_certificate";
const APPS: &str = "server.apps_certificate";
/// The row in `settings` with what is wrong.
const KEY: &str = "domains.certificates_missing";
const ANSWER: Duration = Duration::from_secs(30);
const INTERNAL: &str = "Podnest's web server makes them itself here. Its log says what is wrong.";
const PORTS: &str = "Let's Encrypt must reach this server from the internet on the ports 80 and \
                     443. Podnest keeps trying.";

inventory::submit! {
    Every {
        name: "own certificates",
        seconds: 30 * 60,
        run: |engine| Box::pin(async move { check(&engine).await }),
    }
}

/// Since when each name of a server has no good certificate. By the rule and the name.
type Wrong = BTreeMap<String, BTreeMap<String, i64>>;
/// By server.
type Saved = BTreeMap<String, Wrong>;

/// Looks at everything once.
pub async fn check(engine: &Engine) -> Result<()> {
    let (cx, db) = (&engine.cx, engine.cx.db.read());
    let team = match instance_team(db).await {
        Ok(team) => team,
        // Podnest is not set up yet.
        Err(Error::Conflict { .. }) => return Ok(()),
        Err(error) => return Err(error),
    };
    let now = cx.clock.now_ms();
    let dashboard = engine.config.dashboard_domain.as_deref();
    let before = load(engine).await?;
    let star = domains::not_renewed(engine).await?;
    let known = alerts::Entity::find()
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::Rule.is_in([DASHBOARD, STAR, APPS]))
        .all(db)
        .await?;

    let mut saved = Saved::new();
    let mut needs_star = false;
    let servers = servers::Entity::find().all(db).await?;
    for server in &servers {
        let old = before.get(&server.id);
        let looked = timeout(ANSWER, look(engine, &server.id)).await;
        let Ok(Ok(found)) = looked else {
            // It is away, which has a message of its own. Nobody knows more than before.
            tracing::debug!("the certificates on {} are not known", server.name);
            needs_star = true;
            saved.extend(old.map(|old| (server.id.clone(), old.clone())));
            continue;
        };
        needs_star |= found.is_some();
        let wrong = saved.entry(server.id.clone()).or_default();
        for (rule, name) in found.into_iter().flatten() {
            let since = old.and_then(|old| old.get(rule)?.get(&name)).copied().unwrap_or(now);
            wrong.entry(rule.to_owned()).or_default().insert(name, since);
        }
    }
    // It is one for the whole install, and each server with it has the same.
    if let Some(star) = star.as_ref().filter(|_| needs_star) {
        let old = before.get(LOCAL_SERVER).and_then(|old| old.get(STAR)?.get(&star.host));
        let since = BTreeMap::from([(star.host.clone(), old.copied().unwrap_or(now))]);
        saved.entry(LOCAL_SERVER.to_owned()).or_default().insert(STAR.to_owned(), since);
    } else if let Some(wrong) = saved.get_mut(LOCAL_SERVER) {
        wrong.remove(STAR);
    }
    saved.retain(|_, wrong| !wrong.is_empty());
    if saved != before {
        save(engine, &saved).await?;
    }

    for server in &servers {
        for rule in [DASHBOARD, STAR, APPS] {
            let names = saved.get(&server.id).and_then(|wrong| wrong.get(rule));
            let subject = Subject::Server(server.id.clone());
            let alert = known.iter().find(|alert| alert.rule == rule && subject.is(alert));
            match (names, alert) {
                (None, Some(alert)) => {
                    close(&cx.db, &*cx.clock, dashboard, alert, Some(&fine(engine, rule, server)))
                        .await?;
                }
                (Some(names), alert) => {
                    let ready = names.values().map(|since| since + HOUR).filter(|at| *at <= now);
                    let count = ready.clone().count();
                    // More may have joined since the team was told.
                    let is_new = alert.is_none_or(|alert| {
                        let told_at = alert.opened_at;
                        now - told_at >= DAY && ready.clone().any(|at| at > told_at)
                    });
                    if count == 0 || !is_new {
                        continue;
                    }
                    let why = if engine.config.tls_internal { INTERNAL } else { PORTS };
                    let (title, text) = match (rule, &star) {
                        (STAR, Some(star)) => of_star(star, now),
                        (DASHBOARD, _) => of_dashboard(names, why),
                        _ => of_apps(count, &server.name, why),
                    };
                    let wrong = notice(cx, rule, Level::Error, title, text);
                    if let Some(alert) = alert {
                        close(&cx.db, &*cx.clock, dashboard, alert, None).await?;
                    }
                    open(&cx.db, &*cx.clock, dashboard, &team, rule, subject, &wrong).await?;
                }
                (None, None) => {}
            }
        }
    }
    Ok(())
}

/// The names on this server without a good certificate, each with its rule. `None` if the server
/// needs no certificates.
async fn look(engine: &Engine, server_id: &str) -> Result<Option<Vec<(&'static str, String)>>> {
    if !matches!(engine.tls(server_id).await?, Tls::Public { .. } | Tls::Internal) {
        return Ok(None);
    }
    // Its front has them.
    if fronts::all(engine.cx.db.read()).await?.contains_key(server_id) {
        return Ok(None);
    }
    let sites = sites::of(engine, server_id).await?;
    let brought = certificates::of(engine, &sites).await?;
    let config = &engine.config;
    let below = config.apps_domain.as_ref().map(|domain| format!(".{domain}"));
    let star = match &config.apps_domain {
        Some(domain) if !config.tls_internal && engine.has_wildcard(server_id).await? => {
            Some(format!("*.{domain}"))
        }
        _ => None,
    };
    let rule = |host: &str| {
        if server_id == LOCAL_SERVER && config.dashboard_domain.as_deref() == Some(host) {
            return Some(DASHBOARD);
        }
        below.as_ref().filter(|below| host.ends_with(*below)).map(|_| APPS)
    };
    let names: Vec<_> = sites
        .iter()
        .filter_map(|site| Some((rule(&site.host)?, &site.host)))
        // The other certificates have messages of their own.
        .filter(|(_, host)| star.is_none() || star != above(host))
        // This one is for the addresses of single deploys. It has no certificate without the star.
        .filter(|(_, host)| !below.as_ref().is_some_and(|below| **host == format!("*{below}")))
        .filter(|(_, host)| !brought.iter().any(|one| one.facts.covers(host)))
        .collect();
    if names.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let both = |host: &String| [Some(host.clone()), above(host)].into_iter().flatten();
    let wanted: BTreeSet<_> = names.iter().flat_map(|(_, host)| both(host)).collect();
    let there = engine.caddy(server_id).await?.certificates(wanted).await?;
    let now = engine.cx.clock.now_ms();
    // Caddy keeps old files, so one good certificate is enough.
    let is_fine = |host: &String| {
        both(host)
            .filter_map(|name| there.get(&name))
            .any(|life| life.is_none_or(|life| !is_late(life, now)))
    };
    let wrong = names.into_iter().filter(|(_, host)| !is_fine(host));
    Ok(Some(wrong.map(|(rule, host)| (rule, host.clone())).collect()))
}

fn of_dashboard(names: &BTreeMap<String, i64>, why: &str) -> (String, String) {
    let host = names.keys().next().map_or("The dashboard", String::as_str);
    (
        format!("The dashboard at {host} gets no new certificate"),
        format!("Without one, browsers do not open it. {why}"),
    )
}

fn of_star(star: &domains::NotRenewed, now: i64) -> (String, String) {
    let ends = match (star.ends_at - now) / DAY {
        _ if star.ends_at <= now => "has ended".to_owned(),
        0 => "ends in less than a day".to_owned(),
        1 => "ends in 1 day".to_owned(),
        days => format!("ends in {days} days"),
    };
    let why = star.problem.as_deref().unwrap_or("Check the DNS account under Connections.");
    (
        format!("The certificate for {} is not renewed", star.host),
        format!("It {ends}. All addresses below it use it. {why}"),
    )
}

fn of_apps(count: usize, server: &str, why: &str) -> (String, String) {
    let apps = if count == 1 { "1 address".to_owned() } else { format!("{count} addresses") };
    (
        format!("Apps on {server} get no new certificate"),
        format!(
            "It is about {apps} below the apps domain. Without one, browsers do not open them. {why}"
        ),
    )
}

fn fine(engine: &Engine, rule: &str, server: &servers::Model) -> Notice {
    let title = match rule {
        DASHBOARD => "The certificate of the dashboard is fine again".to_owned(),
        STAR => "The certificate for the apps domain is no longer a problem".to_owned(),
        _ => format!("The certificates of the apps on {} are fine again", server.name),
    };
    notice(&engine.cx, "server.certificate_ok", Level::Success, title, String::new())
}

async fn load(engine: &Engine) -> Result<Saved> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(KEY));
    let value = row.one(engine.cx.db.read()).await?.and_then(|row| row.value);
    Ok(value.and_then(|value| serde_json::from_value(value.0).ok()).unwrap_or_default())
}

async fn save(engine: &Engine, saved: &Saved) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(KEY.to_owned()),
        value: Set(Some(Json(json!(saved)))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&*tx)
    .await
    .internal()?;
    tx.commit().await
}
