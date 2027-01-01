//! Sites that do not answer. Each one is asked at the address its visitors use, so a wrong DNS
//! record or a broken certificate is noticed too.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use podnest_actions::{
    areas::{
        app_sleep::asleep_apps,
        deploys::{is_https, stopped_apps},
        gate,
        services::{Reach as OpenTo, free_domain},
        site_rules,
    },
    instance_team,
};
use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    entities::{
        alerts, deploys, domains, environments, projects, servers, services, uptime_checks,
    },
    kinds::{AlertState, ServiceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        QuerySelect,
    },
    values::Json,
};
use podnest_integrations::{
    network::{Place, Reach, Unreachable},
    notifications::Level,
};
use reqwest::{Client, Response, redirect::Policy};
use tokio::{sync::Semaphore, time::timeout};
use url::Url;

use super::{
    Watch, is_on,
    servers::OFFLINE,
    trouble::{Known, Subject, notice},
};
use crate::{
    deploy::{self, check::ask_beside},
    routes::Tls,
};

const TIMEOUT: Duration = Duration::from_secs(10);
/// Longer than the script, because Docker has to start it.
const INSIDE_TIMEOUT: Duration = Duration::from_secs(30);
/// Each of these is a container of up to 32 MB.
const INSIDE_AT_ONCE: usize = 4;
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
    /// Podnest asks from inside the server, past its firewall. So an address that a person of
    /// another team typed is not asked in a private network.
    first_team: bool,
    /// A login gate, a password or an IP rule answers visitors who may not come in itself, also when
    /// the app behind it is broken. So the app itself is asked too.
    behind_guard: Option<Inside>,
}

/// Where an app answers inside its network.
struct Inside {
    container: String,
    port: u16,
    https: bool,
    path: String,
    grpc: bool,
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
    let clients = [true, false].map(|first_team| client(&watch.tls, Reach::new(first_team)));
    let [ours, others] = clients;
    let (ours, others) = (ours?, others?);
    let inside = Semaphore::new(INSIDE_AT_ONCE);
    let answers: Vec<_> = stream::iter(sites)
        .map(|site| ask(watch, &inside, if site.first_team { &ours } else { &others }, site))
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;

    let crashing = crashing(watch).await?;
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
            // The team knows already, and with the reason.
            Some(_) if crashing.contains(&service.id) => {}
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

/// The apps that `repair` has reported because they crash again and again.
async fn crashing(watch: &Watch<'_>) -> Result<HashSet<String>> {
    let open = alerts::Entity::find()
        .filter(alerts::Column::Rule.eq("app.crashing"))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .all(watch.db.read())
        .await?;
    Ok(open.into_iter().filter_map(|alert| alert.service_id).collect())
}

/// Every service that visitors can reach. One in a project or environment in the bin has no team
/// here, so it is left out, and so is an app that a person stopped, or that no visitor may open. One
/// that sleeps would wake up from the question, and it answers as soon as somebody visits.
async fn find(watch: &Watch<'_>) -> Result<Vec<Site>> {
    let db = watch.db.read();
    let services = services::Entity::find()
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::LiveDeployId.is_not_null())
        .all(db)
        .await?;
    let mut stopped = stopped_apps(db).await?;
    stopped.extend(asleep_apps(db).await?);
    let no_port = without_port(db, &services).await?;
    let services: Vec<_> = services
        .into_iter()
        .filter(|service| !stopped.contains(&service.id))
        .filter(|service| OpenTo::of(service) == OpenTo::Public && !no_port.contains(&service.id))
        .collect();
    let mut addresses: HashMap<String, domains::Model> = HashMap::new();
    let domains = domains::Entity::find()
        .filter(domains::Column::RedirectTo.is_null())
        .filter(domains::Column::Status.eq("active"))
        .filter(domains::Column::IsOff.eq(false))
        .order_by_asc(domains::Column::Id);
    for domain in domains.all(db).await? {
        if !domain.host.starts_with('*') {
            addresses.entry(domain.service_id.clone()).or_insert(domain);
        }
    }
    let environments: HashMap<String, String> = environments::Entity::find()
        .filter(environments::Column::DeletedAt.is_null())
        .select_only()
        .columns([environments::Column::Id, environments::Column::ProjectId])
        .into_tuple::<(String, String)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let teams: HashMap<String, String> = projects::Entity::find()
        .filter(projects::Column::DeletedAt.is_null())
        .select_only()
        .columns([projects::Column::Id, projects::Column::TeamId])
        .into_tuple::<(String, String)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let owner = instance_team(db).await?;
    let mut guarded: HashSet<String> = gate::all_on(db).await?.into_iter().collect();
    let with_password = site_rules::with_password(db).await?;
    let mut open = Vec::new();
    for service in services {
        let rules = site_rules::read(db, &service.id).await?;
        // It answers with an error on purpose.
        if rules.maintenance {
            continue;
        }
        let ips = !rules.allow_ips.is_empty() || !rules.block_ips.is_empty();
        // A closed path may be the one that the check asks for.
        if ips || with_password.contains(&service.id) || !rules.bots.paths.is_empty() {
            guarded.insert(service.id.clone());
        }
        open.push(service);
    }
    let services = open;
    let live = services.iter().filter(|service| guarded.contains(&service.id));
    let live: Vec<_> = live.filter_map(|service| service.live_deploy_id.clone()).collect();
    let deploys = deploys::Entity::find().filter(deploys::Column::Id.is_in(live)).all(db).await?;
    let mut deploys: HashMap<_, _> =
        deploys.into_iter().map(|deploy| (deploy.id.clone(), deploy)).collect();
    let scheme = if matches!(watch.tls, Tls::Off) { "http" } else { "https" };
    let site = |service: services::Model| {
        let team_id =
            environments.get(&service.environment_id).and_then(|project| teams.get(project))?;
        let is_app = service.kind == ServiceKind::App;
        let own = addresses.remove(&service.id);
        // The address below the apps domain was chosen by the install's owner.
        let first_team = own.is_none() || *team_id == owner;
        let (host, path, port) = match own {
            Some(own) => (own.host, own.path, own.port),
            None if is_app => {
                let domain = free_domain(watch.apps_domain.as_deref(), &service.server_id)?;
                (format!("{}.{domain}", service.slug), "/".to_owned(), None)
            }
            None => return None,
        };
        let url = format!("{scheme}://{host}{path}");
        let deploy = service.live_deploy_id.as_ref().and_then(|id| deploys.remove(id));
        let behind_guard = deploy.filter(|_| is_app).map(|deploy| {
            let usual = deploy::port(&deploy);
            let port = port.and_then(|port| port.try_into().ok()).unwrap_or(usual);
            let https = port == usual && is_https(&deploy);
            let grpc = port == usual && deploy.settings.0["grpc"] == true;
            Inside { container: deploy.id, port, https, path, grpc }
        });
        Some(Site { team_id: team_id.clone(), url, first_team, behind_guard, service })
    };
    Ok(services.into_iter().filter_map(site).collect())
}

/// The apps whose live version opens no port. A person may have opened the app since then, but it
/// answers only after its next deploy.
async fn without_port(
    db: &impl ConnectionTrait,
    services: &[services::Model],
) -> Result<HashSet<String>> {
    let apps = services.iter().filter(|service| service.kind == ServiceKind::App);
    let live = apps.filter_map(|service| service.live_deploy_id.as_deref());
    // Not their env vars, which can be large.
    let rows = deploys::Entity::find()
        .filter(deploys::Column::Id.is_in(live))
        .select_only()
        .columns([deploys::Column::ServiceId, deploys::Column::Settings])
        .into_tuple::<(String, Json)>()
        .all(db)
        .await?;
    let shut = rows.into_iter().filter(|(_, settings)| OpenTo::read(&settings.0) == OpenTo::Nobody);
    Ok(shut.map(|(id, _)| id).collect())
}

/// Made for one round only, so that it takes no memory in between. It also means a new connection
/// each time, as for a new visitor.
fn client(tls: &Tls, reach: Reach) -> Result<Client> {
    let client = Client::builder()
        .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION"), " (uptime check)"))
        .timeout(TIMEOUT)
        // The answer counts, wherever it leads.
        .redirect(Policy::none())
        // Caddy's own certificates are trusted by nobody.
        .tls_danger_accept_invalid_certs(matches!(tls, Tls::Internal));
    reach.guard(client).build().internal()
}

async fn ask(watch: &Watch<'_>, inside: &Semaphore, client: &Client, site: Site) -> Answer {
    let start = Instant::now();
    let result = send(client, &site).await;
    let duration_ms = start.elapsed().as_millis() as i64;
    let result = match result {
        Ok(result) => result,
        Err(refused) => {
            let problem = Some(refused.to_owned());
            return Answer { site, duration_ms, problem };
        }
    };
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
    let problem = match (&problem, &site.behind_guard) {
        (None, Some(app)) => {
            let _turn = inside.acquire().await.internal();
            ask_inside(watch, &site.service.server_id, app).await
        }
        _ => problem,
    };
    Answer { site, duration_ms, problem }
}

/// The outer error says why Podnest did not even ask.
async fn send(
    client: &Client,
    site: &Site,
) -> std::result::Result<reqwest::Result<Response>, &'static str> {
    let refused = |error| match error {
        Unreachable::Refused(Place::Private) => Some(
            "leads to a private network. Podnest asks those only for the team that owns this \
             install",
        ),
        Unreachable::Refused(_) => Some("leads to this server itself"),
        Unreachable::Failed => None,
    };
    let url = Url::parse(&site.url).map_err(|_| "is not a valid address")?;
    if let Some(why) = Reach::new(site.first_team).check_url(&url).err().and_then(refused) {
        return Err(why);
    }
    let result = client.get(url).send().await;
    match result.as_ref().err().and_then(|error| Unreachable::within(error)).and_then(refused) {
        Some(why) => Err(why),
        None => Ok(result),
    }
}

/// Prints the status of the first answer. The address is not 127.0.0.1, because visitors do not
/// come from there.
const SCRIPT: &str = r#"
ip=$(ip -4 -o addr show eth0 | awk '{ sub("/.*", "", $4); print $4; exit }')
timeout 10 wget -S -O /dev/null "http://$ip:$1$2" 2>&1 |
  sed -n 's|^ *HTTP/[0-9.]* \([0-9][0-9]*\).*|\1|p' | head -n 1
"#;

/// What is wrong with an app that not everyone may visit. If Docker cannot tell, nothing is: a lost
/// server has an alert of its own.
async fn ask_inside(watch: &Watch<'_>, server_id: &str, app: &Inside) -> Option<String> {
    let error = match timeout(INSIDE_TIMEOUT, answer_inside(watch, server_id, app)).await {
        Ok(Ok(problem)) => return problem,
        Ok(Err(error)) => error.to_string(),
        Err(_) => "it takes too long".to_owned(),
    };
    tracing::warn!(
        "the app {} could not be asked behind its login or IP rules: {error}",
        app.container
    );
    None
}

async fn answer_inside(watch: &Watch<'_>, server_id: &str, app: &Inside) -> Result<Option<String>> {
    let host = watch.hosts.host(server_id).await?;
    if !host.state(&app.container).await?.is_some_and(|state| state.running) {
        return Ok(Some("does not run".to_owned()));
    }
    let port = app.port.to_string();
    if app.grpc {
        let command = ["sh", "-c", deploy::check::GRPC_SCRIPT, "sh", &port, "0"];
        let said = host.run_beside(&app.container, &command.map(str::to_owned)).await?;
        return Ok((!said.out.starts_with(b"status 200"))
            .then(|| "does not speak gRPC behind its login or IP rules".to_owned()));
    }
    let command = ["sh", "-c", SCRIPT, "sh", &port, &app.path].map(str::to_owned);
    let output = ask_beside(&*host, &app.container, app.https, &command).await?;
    Ok(match String::from_utf8_lossy(&output.out).trim().parse::<u16>() {
        Ok(status) if status >= 500 => Some(format!("answers with the error {status}")),
        Ok(_) => None,
        Err(_) => Some("does not answer behind its login or IP rules".to_owned()),
    })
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
