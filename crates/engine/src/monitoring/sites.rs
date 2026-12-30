//! Sites that do not answer. Each one is asked at the address its visitors use, so a wrong DNS
//! record or a broken certificate is noticed too.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    entities::{domains, environments, projects, servers, services, settings, uptime_checks},
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use podnest_integrations::notifications::Level;
use reqwest::{Client, redirect::Policy};

use super::{
    Watch,
    servers::OFFLINE,
    trouble::{Known, Subject, notice},
};
use crate::routes::Tls;

const TIMEOUT: Duration = Duration::from_secs(10);
const AT_ONCE: usize = 16;
/// Two failed checks in a row are needed. Older ones do not count, because there was a break.
const IN_A_ROW: Duration = Duration::from_secs(5 * 60);
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Each row has 5 values, and SQLite takes at most 32,766 in one statement.
const ROWS_AT_ONCE: usize = 1000;

struct Site {
    service: services::Model,
    team_id: String,
    url: String,
}

struct Answer {
    site: Site,
    duration_ms: i64,
    /// Why it counts as down.
    problem: Option<String>,
}

pub async fn check(watch: &Watch<'_>, servers: &[servers::Model]) -> Result<()> {
    let known = Known::load(watch, "site.down").await?;
    if !is_on(watch).await? {
        return known.forget(watch, |_| true).await;
    }
    let sites = find(watch).await?;
    let watched: HashSet<_> = sites.iter().map(|site| site.service.id.clone()).collect();
    known
        .forget(watch, |alert| alert.service_id.as_ref().is_none_or(|id| !watched.contains(id)))
        .await?;

    // The team hears about the server instead.
    let lost: HashSet<_> =
        servers.iter().filter(|s| s.status == OFFLINE).map(|s| s.id.as_str()).collect();
    let sites = sites.into_iter().filter(|site| !lost.contains(site.service.server_id.as_str()));
    let client = client(&watch.tls)?;
    let answers: Vec<_> = stream::iter(sites)
        .map(|site| ask(&client, site))
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;

    let now = watch.clock.now_ms();
    for answer in &answers {
        let service = &answer.site.service;
        let (name, subject) = (&service.name, Subject::Service(service.id.clone()));
        match &answer.problem {
            None => {
                let title = format!("{name} is back");
                let text = format!("{} answers again.", answer.site.url);
                let notice = notice(watch, "site.back", Level::Success, title, text);
                known.close(watch, &subject, notice).await?;
            }
            Some(problem) if failed_before(watch, &service.id, now).await? => {
                let title = format!("{name} is down");
                let text = format!("{} {problem}.", answer.site.url);
                let notice = notice(watch, "site.down", Level::Error, title, text);
                known.open(watch, &answer.site.team_id, subject, notice).await?;
            }
            Some(_) => {}
        }
    }
    save(watch, &answers, now).await
}

async fn is_on(watch: &Watch<'_>) -> Result<bool> {
    let setting = settings::Entity::find()
        .filter(settings::Column::Key.eq("monitoring"))
        .one(watch.db.read())
        .await?;
    let value = setting.and_then(|setting| setting.value).unwrap_or_default().0;
    Ok(value["enabled"] == true)
}

/// Every service that visitors can reach.
async fn find(watch: &Watch<'_>) -> Result<Vec<Site>> {
    let db = watch.db.read();
    let services = services::Entity::find()
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::LiveDeployId.is_not_null())
        .all(db)
        .await?;
    let mut addresses: HashMap<String, String> = HashMap::new();
    let domains = domains::Entity::find()
        .filter(domains::Column::RedirectTo.is_null())
        .filter(domains::Column::Status.eq("active"))
        .order_by_asc(domains::Column::Id);
    for domain in domains.all(db).await? {
        if !domain.host.starts_with('*') {
            let address = format!("{}{}", domain.host, domain.path);
            addresses.entry(domain.service_id).or_insert(address);
        }
    }
    let environments: HashMap<String, String> = environments::Entity::find()
        .select_only()
        .columns([environments::Column::Id, environments::Column::ProjectId])
        .into_tuple::<(String, String)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let teams: HashMap<String, String> = projects::Entity::find()
        .select_only()
        .columns([projects::Column::Id, projects::Column::TeamId])
        .into_tuple::<(String, String)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let scheme = if matches!(watch.tls, Tls::Off) { "http" } else { "https" };
    let site = |service: services::Model| {
        let team_id =
            environments.get(&service.environment_id).and_then(|project| teams.get(project))?;
        let own = addresses.remove(&service.id);
        let address = own.or_else(|| {
            let domain = watch.apps_domain.as_ref()?;
            (service.kind == ServiceKind::App).then(|| format!("{}.{domain}/", service.slug))
        })?;
        Some(Site { team_id: team_id.clone(), url: format!("{scheme}://{address}"), service })
    };
    Ok(services.into_iter().filter_map(site).collect())
}

/// Made for one round only, so that it takes no memory in between. It also means a new connection
/// each time, as for a new visitor.
fn client(tls: &Tls) -> Result<Client> {
    Client::builder()
        .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION"), " (uptime check)"))
        .timeout(TIMEOUT)
        // The answer counts, wherever it leads.
        .redirect(Policy::none())
        // Caddy's own certificates are trusted by nobody.
        .tls_danger_accept_invalid_certs(matches!(tls, Tls::Internal))
        .build()
        .internal()
}

async fn ask(client: &Client, site: Site) -> Answer {
    let start = Instant::now();
    let result = client.get(&site.url).send().await;
    let duration_ms = start.elapsed().as_millis() as i64;
    let problem = match result {
        Ok(answer) if answer.status().is_server_error() => {
            Some(format!("answers with the error {}", answer.status().as_u16()))
        }
        Ok(_) => None,
        Err(error) if error.is_timeout() => {
            Some(format!("did not answer within {} seconds", TIMEOUT.as_secs()))
        }
        Err(error) => {
            tracing::debug!("uptime check of {}: {error:?}", site.service.id);
            Some("cannot be reached".to_owned())
        }
    };
    Answer { site, duration_ms, problem }
}

/// Whether the check before this one failed too.
async fn failed_before(watch: &Watch<'_>, service_id: &str, now: i64) -> Result<bool> {
    let last = uptime_checks::Entity::find()
        .filter(uptime_checks::Column::ServiceId.eq(service_id))
        .filter(uptime_checks::Column::At.gte(now - IN_A_ROW.as_millis() as i64))
        .order_by_desc(uptime_checks::Column::At)
        .one(watch.db.usage())
        .await?;
    Ok(last.is_some_and(|check| !check.ok))
}

async fn save(watch: &Watch<'_>, answers: &[Answer], now: i64) -> Result<()> {
    for part in answers.chunks(ROWS_AT_ONCE) {
        let rows = part.iter().map(|answer| uptime_checks::ActiveModel {
            id: Set(new_id("upt")),
            service_id: Set(answer.site.service.id.clone()),
            at: Set(now),
            ok: Set(answer.problem.is_none()),
            duration_ms: Set(answer.duration_ms),
        });
        uptime_checks::Entity::insert_many(rows).exec_without_returning(watch.db.usage()).await?;
    }
    uptime_checks::Entity::delete_many()
        .filter(uptime_checks::Column::At.lt(now - KEEP.as_millis() as i64))
        .exec(watch.db.usage())
        .await?;
    Ok(())
}
