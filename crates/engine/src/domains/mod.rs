//! Looks whether the domains of apps lead to their server, and lets the ones in that do.
//!
//! A domain that led here once stays, whatever its DNS says later: a DNS server that is down for a
//! minute must not take a site offline. The person only sees what is wrong.

mod dns;
pub mod own;
mod place;
mod records;
mod star;
mod wildcard;

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use futures_util::{StreamExt, future::join_all, stream};
use podnest_actions::{
    Actor, LOCAL_SERVER,
    areas::{
        domains::{
            ACTIVE, Check, DeleteDomain, LOOK, PROOF_DAYS, WAITING, below_of_others, checks,
            needs_proof, plain_http, proof_name, proof_value, save, star_accounts, star_of,
            star_states, used_anyway,
        },
        fronts, outside_sites,
        services::Found,
    },
    run,
};
use podnest_core::{Result, created_at_ms};
use podnest_db::{
    WriteTx,
    entities::{deploys, domains, servers, services},
    kinds::ServiceKind,
    queue::JobKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection,
        EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

pub use dns::{Dns, Silent};
pub(crate) use own::check_name;
pub(crate) use place::cloudflare;
pub use records::look_after_records;
pub(crate) use star::certificates as star_certificates;
pub use star::look_after_stars;
pub use wildcard::{Acme, look_after_wildcard};
pub(crate) use wildcard::{NotRenewed, certificate, not_renewed};

use crate::{
    Engine, compose,
    routes::{Certificate, HERE, Life, PLAIN, Site, Tls},
    site_rules::certificates,
    sites,
    work::{Every, Handler},
};

const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const AT_ONCE: usize = 32;
const ASK_TIMEOUT: Duration = Duration::from_secs(5);
/// For everything that one domain needs. A name that answers slowly must not hold up the others.
const LOOK_TIMEOUT: Duration = Duration::from_secs(20);
/// Of an answer. The word is much shorter.
const MOST_BYTES: u64 = 16 * 1024;
/// More addresses than any usual site has. Large networks in front of a site give it up to 12.
const MOST_ADDRESSES: usize = 16;
/// Of the names above a domain, those next to it and next to the ending. A name can have over 100.
const MOST_ABOVE: usize = 4;

inventory::submit! {
    Every { name: "domains", seconds: 15, run: |engine| Box::pin(async move { look(&engine, None).await }) }
}

inventory::submit! {
    // Right after somebody added one.
    Handler {
        kind: JobKind::Check,
        name: LOOK,
        run: |engine, job, _| Box::pin(async move {
            let service_id = job.payload["service_id"].as_str();
            look(&engine, service_id).await?;
            look_after_records(&engine, service_id).await
        }),
    }
}

/// How this server sees the internet.
#[derive(Clone, Debug)]
pub struct Outside {
    pub dns: Dns,
    /// Where visitors come in without HTTPS.
    pub port: u16,
    /// Where they come in with HTTPS.
    pub secure_port: u16,
    /// Also asks addresses that are not on the internet. For tests.
    pub anywhere: bool,
    pub acme: Acme,
    /// How long one DNS account may take for everything it is asked at once.
    pub patience: Duration,
}

impl Default for Outside {
    fn default() -> Self {
        Self {
            dns: Dns::default(),
            port: 80,
            secure_port: 443,
            anywhere: false,
            acme: Acme::default(),
            patience: Duration::from_secs(60),
        }
    }
}

/// Looks at the domains that are due, or at all of one service.
pub async fn look(engine: &Arc<Engine>, service_id: Option<&str>) -> Result<()> {
    let db = engine.cx.db.read();
    let now = engine.cx.clock.now_ms();
    let mut rows = domains::Entity::find();
    if let Some(id) = service_id {
        rows = rows.filter(domains::Column::ServiceId.eq(id));
    }
    let rows = rows.all(db).await?;
    if rows.is_empty() {
        return Ok(());
    }
    if service_id.is_none() {
        // The next look works with what is left.
        remove_unproven(engine, &rows).await?;
    }
    let mut known = checks(db, rows.iter().map(|row| &*row.id)).await?;
    let due = |row: &domains::Model| {
        let check = known.get(&row.id);
        service_id.is_some()
            || check.is_none_or(|check| now - check.checked_at >= pause(row, check, now))
    };
    let rows: Vec<_> = rows.into_iter().filter(due).collect();
    if rows.is_empty() {
        return Ok(());
    }

    let ids: HashSet<&str> = rows.iter().map(|row| &*row.service_id).collect();
    let apps = services::Entity::find()
        .filter(services::Column::Id.is_in(ids))
        .filter(services::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    let projects = apps
        .iter()
        .filter(|app| matches!(app.kind, ServiceKind::Compose | ServiceKind::Template))
        .filter_map(|app| app.live_deploy_id.as_deref());
    let versions =
        deploys::Entity::find().filter(deploys::Column::Id.is_in(projects)).all(db).await?;
    let mut by_server: HashMap<String, Vec<(domains::Model, Shown)>> = HashMap::new();
    for row in rows {
        let Some(app) = apps.iter().find(|app| app.id == row.service_id) else { continue };
        let version = versions.iter().find(|version| version.service_id == app.id);
        let shown = match version.and_then(|version| compose::wrong_page(version, &row)) {
            _ if app.live_deploy_id.is_none() => Shown::NotYet,
            None => Shown::Yes,
            Some((true, why)) => Shown::Nothing(why),
            Some((false, why)) => Shown::Another(why),
        };
        by_server.entry(app.server_id.clone()).or_default().push((row, shown));
    }
    let several_teams = needs_proof(db).await?;
    let mut failed = None;
    let fronts = fronts::all(db).await?;
    for (server_id, rows) in by_server {
        // Not every server can do this yet.
        let hosts = rows.iter().map(|(row, _)| &*row.host);
        // The names have to lead to where the visitors come in.
        let door = fronts.get(&server_id).unwrap_or(&server_id);
        let Ok(server) = Server::find(engine, door, hosts, several_teams).await else {
            continue;
        };
        let work: Vec<_> = rows
            .into_iter()
            .map(|(row, shown)| {
                let before = known.remove(&row.id).unwrap_or_default();
                server.check(row, shown, before)
            })
            .collect();
        // What is done goes live now, without waiting for the slow ones.
        let mut done = stream::iter(work).buffer_unordered(AT_ONCE).ready_chunks(AT_ONCE);
        while let Some(some) = done.next().await {
            let mut new = false;
            for result in some {
                match result {
                    Ok(active) => new |= active,
                    Err(error) => failed = Some(error),
                }
            }
            if new {
                engine.apply_routes(&server_id).await?;
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

/// Domains whose team did not show in time that the name is its own.
async fn remove_unproven(engine: &Engine, rows: &[domains::Model]) -> Result<()> {
    let db = engine.cx.db.read();
    let waiting = rows.iter().filter(|row| row.status == WAITING).map(|row| &*row.id);
    let now = engine.cx.clock.now_ms();
    for (id, check) in checks(db, waiting).await? {
        if check.unproven_since.is_some_and(|since| now - since > PROOF_DAYS * DAY) {
            // One whose app is in the bin cannot be removed, and is in nobody's way there.
            if let Err(error) =
                run(&engine.cx, &Actor::system("domains"), DeleteDomain { id }).await
            {
                tracing::debug!("a domain without proof stays: {error:?}");
            }
        }
    }
    Ok(())
}

/// Of the sites with a domain of their own, those whose DNS leads to Cloudflare and nowhere else.
pub(crate) async fn behind_cloudflare(
    db: &DatabaseConnection,
    sites: &[Site],
) -> Result<Vec<String>> {
    let hosts = sites.iter().map(|site| &*site.host);
    let rows = domains::Entity::find()
        .filter(domains::Column::Host.is_in(hosts))
        .filter(domains::Column::Status.eq(ACTIVE))
        .all(db)
        .await?;
    let checks = checks(db, rows.iter().map(|row| &*row.id)).await?;
    let is_behind = |id: &str| checks.get(id).is_some_and(|check| check.cloudflare);
    Ok(rows.into_iter().filter(|row| is_behind(&row.id)).map(|row| row.host).collect())
}

/// How long to wait before the next look. Somebody waits in the first minutes.
fn pause(row: &domains::Model, check: &Check, now: i64) -> i64 {
    let since = if row.status == ACTIVE { check.active_since } else { created_at_ms(&row.id) };
    let waited = now - since.unwrap_or(now);
    match (row.status == ACTIVE, check.ready) {
        (true, true) => HOUR,
        _ if waited < 15 * MINUTE => 10 * 1000,
        _ if waited < 24 * HOUR => 2 * MINUTE,
        _ => 15 * MINUTE,
    }
}

/// A DNS server that does not answer changes nothing.
fn away_since(silent: bool, away: bool, before: Option<i64>, now: i64) -> Option<i64> {
    if silent { before } else { away.then(|| before.unwrap_or(now)) }
}

/// What visitors of a domain find behind it.
enum Shown {
    Yes,
    /// The app has no live deploy.
    NotYet,
    /// The project has no page. Says so.
    Nothing(String),
    /// Another page than the person asked for. Says so.
    Another(String),
}

/// A server and what is needed to tell whether a name leads to it.
struct Server<'a> {
    engine: &'a Engine,
    here: String,
    /// Its addresses, as far as they are known. Use `addresses_for`.
    addresses: Vec<IpAddr>,
    /// Visitors may be in the server's own network, because it needs no certificate from outside.
    inside: bool,
    /// Those that Caddy got, by their names. Empty if none are needed.
    certificates: Option<HashMap<String, Option<Life>>>,
    /// The ones that people brought and that Caddy gets.
    own: Vec<Certificate>,
    /// The domains whose certificate comes through a DNS account, by ID.
    through_dns: HashSet<String>,
    /// The domains that an Owner uses although their DNS does not lead here, by ID.
    anyway: HashSet<String>,
    /// Visitors come through Cloudflare's tunnel.
    tunnel: bool,
    /// Then a team has to show that a name is its own.
    several_teams: bool,
}

/// What the internet says about a name.
struct Seen {
    /// The DNS did not answer.
    silent: bool,
    leads: Vec<(IpAddr, Leads)>,
}

impl<'a> Server<'a> {
    async fn find(
        engine: &'a Engine,
        id: &str,
        hosts: impl Iterator<Item = &str>,
        several_teams: bool,
    ) -> Result<Self> {
        let caddy = engine.caddy(id).await?;
        let host = if id == LOCAL_SERVER {
            // Its record was checked when Podnest was installed.
            engine.config.dashboard_domain.clone()
        } else {
            let row = servers::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
            row.and_then(|row| row.host)
        };
        let addresses = match host {
            None => Vec::new(),
            Some(host) => match host.parse() {
                Ok(address) => vec![address],
                Err(_) => engine.outside.dns.addresses(&host).await.unwrap_or_default(),
            },
        };
        let tls = engine.tls(id).await?;
        let (certificates, own) = match tls {
            Tls::Public { .. } | Tls::Internal => {
                let mut own = certificates::of(engine, &sites::of(engine, id).await?).await?;
                if let Some(refused) = engine.refused.lock().await.get(id) {
                    own.retain(|own| !refused.iter().any(|(id, _)| *id == own.id));
                }
                let wanted: HashSet<_> =
                    hosts.flat_map(|host| [Some(host.to_owned()), above(host)]).flatten().collect();
                let mut all = caddy.certificates(wanted).await?;
                // Caddy keeps the files of those that ended.
                let now = engine.cx.clock.now_ms();
                all.retain(|_, life| life.is_none_or(|life| life.ends_at > now));
                (Some(all), own)
            }
            Tls::Tunnel { .. } | Tls::Off => (None, Vec::new()),
        };
        let through_dns = match tls {
            Tls::Public { .. } => star_accounts(engine.cx.db.read()).await?.into_keys().collect(),
            _ => HashSet::new(),
        };
        Ok(Self {
            engine,
            through_dns,
            anyway: used_anyway(engine.cx.db.read()).await?,
            here: caddy.here().to_owned(),
            // Behind Cloudflare's proxy, the DNS does not say where the server is.
            addresses: addresses.into_iter().filter(|ip| !place::is_cloudflare(*ip)).collect(),
            inside: matches!(tls, Tls::Internal | Tls::Off),
            certificates,
            own,
            tunnel: matches!(tls, Tls::Tunnel { .. }),
            several_teams,
        })
    }

    /// Looks at one domain and saves what it finds. Returns whether Caddy has to know.
    async fn check(&self, row: domains::Model, shown: Shown, before: Check) -> Result<bool> {
        let (host, now) = (&*row.host, self.engine.cx.clock.now_ms());
        let team = if self.several_teams && row.status == WAITING {
            let found = Found::find(self.engine.cx.db.read(), &row.service_id).await?;
            Some(found.place.project.team_id)
        } else {
            None
        };
        let brought = self.own.iter().any(|own| own.facts.covers(host));
        let through_dns = row.certificate_id.is_none() && self.through_dns.contains(&row.id);
        let needs_nobody =
            brought || through_dns || certificates::is_brought(self.engine, &row).await?;
        let addresses = self.addresses_for(host, needs_nobody);
        let late = Seen { silent: true, leads: Vec::new() };
        let (seen, proven) = tokio::join!(
            async { timeout(LOOK_TIMEOUT, self.see(host, &addresses)).await.unwrap_or(late) },
            async {
                match &team {
                    Some(team) => timeout(LOOK_TIMEOUT, self.proves(host, team)).await == Ok(true),
                    None => true,
                }
            },
        );
        let (right, mut problem) = judge(host, seen.silent, &seen.leads, &addresses, self.tunnel);
        // The person knows that the DNS of everybody does not lead here.
        let anyway = !right && self.anyway.contains(&row.id);
        if anyway {
            problem = None;
        }
        let proof = team.filter(|_| !proven).map(|team| (proof_name(host), proof_value(&team)));
        // Until then, it does not matter how visitors get here.
        if let (true, Some((name, value))) = (right || anyway, &proof) {
            let start = if right { format!("{host} leads here. ") } else { String::new() };
            problem = Some(format!(
                "{start}Other teams use this Podnest too, so show that the name is yours: add a TXT \
                 record with the name {name} and the value {value}. Podnest removes the domain \
                 after {PROOF_DAYS} days without it."
            ));
        }
        let active = ((right || anyway) && proven) || row.status == ACTIVE;
        let ready = active && (brought || self.certificates.is_none() || self.got(host).is_some());
        // Caddy only asks for certificates of names that lead somewhere.
        let live = !matches!(shown, Shown::NotYet | Shown::Nothing(_));
        let since = if live { before.active_since.unwrap_or(now) } else { now };
        let needs_dns = through_dns || star_of(host).is_some();
        if active && !ready && problem.is_none() {
            let zerossl_too = self.engine.config.certificate_email.is_some();
            problem = if needs_dns && live {
                Some(self.why_no_certificate(&row).await?)
            } else if let Shown::Nothing(why) = &shown {
                Some(why.clone())
            } else if !live {
                Some(format!(
                    "This app has no live deploy yet. {host} works as soon as there is one."
                ))
            } else if anyway && now - since >= MINUTE {
                Some(format!(
                    "There is no certificate for {host}, because its public DNS does not lead \
                     here. Get one through a DNS account, or choose a certificate of your own."
                ))
            } else if now - since >= MINUTE
                && !self.engine.outside.dns.allows_certificate(host, zerossl_too).await
            {
                Some(format!(
                    "{host} has a CAA record that does not allow Let's Encrypt, so there is no \
                     certificate. Add a CAA record with the value 0 issue \"letsencrypt.org\"."
                ))
            } else if let Some(text) =
                unknown_ipv6(host, &seen.leads).filter(|_| now - since >= MINUTE)
            {
                Some(format!("There is no certificate for {host} yet. {text}"))
            } else if now - since >= 10 * MINUTE {
                Some(format!(
                    "The DNS of {host} is right, but Let's Encrypt gave no certificate. It must \
                     reach this server from the internet on the ports 80 and 443. Podnest keeps \
                     trying."
                ))
            } else {
                None
            };
        }
        let ends_at = if ready && live { self.not_renewed(host, now) } else { None };
        if let (None, Some(ends_at)) = (&problem, ends_at) {
            problem = Some(self.why_not_renewed(&row, ends_at, &seen.leads).await?);
        }
        if let (true, None, Shown::Another(why)) = (active, &problem, shown) {
            problem = Some(why);
        }
        let chosen = row.certificate_id.as_ref().filter(|_| self.certificates.is_some());
        // Before it is active, Caddy gets no certificate for it.
        let unused = row.status == ACTIVE
            && chosen.is_some_and(|id| self.own.iter().all(|own| own.id != *id));
        if problem.is_none() && live && unused {
            problem = Some(format!(
                "Podnest does not use the certificate that you chose for {host}. It ended or \
                 ends in a few hours, it is also for an address that belongs to another team here, \
                 or it cannot be read. Podnest gets one by itself instead. Choose another \
                 certificate, or replace this one."
            ));
        }
        let cloudflare = if seen.silent {
            before.cloudflare
        } else {
            !seen.leads.is_empty() && seen.leads.iter().all(|(ip, _)| place::is_cloudflare(*ip))
        };
        let changed = row.status == ACTIVE && cloudflare != before.cloudflare;
        let check = Check {
            cloudflare,
            leads_here: right,
            record: self.record(host),
            unproven_since: proof.as_ref().map(|_| before.unproven_since.unwrap_or(now)),
            proof: proof.map(|(name, value)| format!("TXT {name} {value}")),
            problem,
            ready: ready && live,
            active_since: active.then_some(since),
            checked_at: now,
            away_since: away_since(
                seen.silent,
                active && !right && !anyway,
                before.away_since,
                now,
            ),
            no_certificate_since: (active && live && !ready)
                .then(|| before.no_certificate_since.unwrap_or(now)),
            not_renewed_since: ends_at.map(|_| before.not_renewed_since.unwrap_or(now)),
        };
        let new = self.save(&row, active, check).await?;
        // Caddy may still have the one that ends. It ignores a config that changes nothing.
        Ok(new || changed || unused)
    }

    /// The certificate that Caddy got for this host. It may not know how long it is good.
    fn got(&self, host: &str) -> Option<Option<Life>> {
        let all = self.certificates.as_ref()?;
        let names = [Some(host.to_owned()), above(host)];
        names.into_iter().flatten().filter_map(|name| all.get(&name).copied()).max()
    }

    /// When the certificate that Podnest got ends, if there should be a new one for long.
    fn not_renewed(&self, host: &str, now: i64) -> Option<i64> {
        let mut own = self.own.iter().filter(|own| own.facts.covers(host)).peekable();
        let life = if own.peek().is_none() {
            self.got(host)??
        } else {
            let (facts, id) =
                own.map(|own| (&own.facts, &own.id)).max_by_key(|(facts, _)| facts.expires_at)?;
            // Its team hears about one that it brought itself.
            if !id.starts_with(star::ID) {
                return None;
            }
            Life { ends_at: facts.expires_at, starts_at: facts.starts_at }
        };
        is_late(life, now).then_some(life.ends_at)
    }

    async fn why_not_renewed(
        &self,
        row: &domains::Model,
        ends_at: i64,
        leads: &[(IpAddr, Leads)],
    ) -> Result<String> {
        let (host, now) = (&row.host, self.engine.cx.clock.now_ms());
        let ends = match (ends_at - now) / DAY {
            0 => "in less than a day".to_owned(),
            1 => "in 1 day".to_owned(),
            days => format!("in {days} days"),
        };
        let why = if star_of(host).is_some() || self.through_dns.contains(&row.id) {
            let states = star_states(self.engine.cx.db.read(), [&*row.id]).await?;
            let problem = states.into_values().next().and_then(|state| state.problem);
            problem.unwrap_or_else(|| "Check the DNS account that it uses.".to_owned())
        } else if let Some(text) = unknown_ipv6(host, leads) {
            text
        } else {
            "Let's Encrypt must reach this server from the internet on the ports 80 and 443. \
             Podnest keeps trying."
                .to_owned()
        };
        Ok(format!("The certificate of {host} ends {ends}, and there is no new one yet. {why}"))
    }

    /// For one that comes through a DNS account. Podnest gets none for a star by itself, so it says
    /// what the person can do.
    async fn why_no_certificate(&self, row: &domains::Model) -> Result<String> {
        let (host, db) = (&row.host, self.engine.cx.db.read());
        let base = star_of(host).unwrap_or(host);
        if row.certificate_id.is_some() {
            return Ok(format!(
                "Podnest cannot use the certificate that you chose for {host}. It ended or ends in \
                 a few hours, it is also for an address that belongs to another team here, or it \
                 cannot be read. Choose another one, or replace it."
            ));
        }
        if !star_accounts(db).await?.contains_key(&row.id) {
            return Ok(format!(
                "{host} leads here, but has no certificate. One for all names needs the DNS \
                 account that holds {base}: connect it, and let Podnest get the certificate \
                 through it. Or add a certificate of your own."
            ));
        }
        let state = star_states(db, [&*row.id]).await?.remove(&row.id).unwrap_or_default();
        Ok(match (state.problem, state.expires_at) {
            (Some(problem), _) => problem,
            (None, None) => {
                format!("Podnest gets the certificate for {host}. It takes some minutes.")
            }
            (None, Some(_)) => format!(
                "Podnest has a certificate for {host}, but does not use it, because another team \
                 here has one of these names. Add the names that you need one by one."
            ),
        })
    }

    async fn see(&self, host: &str, addresses: &[IpAddr]) -> Seen {
        // Any name that nobody has a record for.
        let below = star_of(host).map(|base| format!("podnest-looks-here.{base}"));
        let host = below.as_deref().unwrap_or(host);
        let Ok(found) = self.engine.outside.dns.addresses(host).await else {
            return Seen { silent: true, leads: Vec::new() };
        };
        let ask = async |(place, ip): (usize, IpAddr)| {
            let leads = if place < MOST_ADDRESSES {
                self.leads_here(host, ip, addresses).await
            } else {
                Leads::Elsewhere
            };
            (ip, leads)
        };
        let leads = join_all(found.into_iter().enumerate().map(ask)).await;
        Seen { silent: false, leads }
    }

    /// Whether the team has its record at the name or at one above it.
    async fn proves(&self, host: &str, team_id: &str) -> bool {
        let (dns, value) = (&self.engine.outside.dns, proof_value(team_id));
        let host = star_of(host).unwrap_or(host);
        let all: Vec<&str> = dns::above(host).collect();
        let last = all.len().saturating_sub(MOST_ABOVE).max(1);
        let near = all.iter().take(1).chain(all.iter().skip(last));
        let names = near.map(|name| proof_name(name));
        let says = names.map(async |name| dns.says(&name, &value).await);
        join_all(says).await.contains(&true)
    }

    async fn save(&self, seen: &domains::Model, active: bool, mut check: Check) -> Result<bool> {
        let tx = self.engine.cx.db.begin_write().await?;
        // It may be gone by now.
        let Some(row) = domains::Entity::find_by_id(&seen.id).one(&*tx).await? else {
            return Ok(false);
        };
        // A look can take a while. If a person went back to the check or away from it meanwhile,
        // its answer is for something else, and the change brings a look of its own.
        let anyway = used_anyway(&*tx).await?.contains(&row.id);
        if row.status != seen.status || anyway != self.anyway.contains(&row.id) {
            return Ok(false);
        }
        let mut new = active && row.status == WAITING;
        if new && in_use(&tx, &row.host).await? {
            new = false;
            check = Check {
                problem: Some(format!("Another team on this Podnest already uses {}.", row.host)),
                ready: false,
                active_since: None,
                ..check
            };
        }
        if new && star_of(&row.host).is_some() {
            let team = Found::find(&*tx, &row.service_id).await?.place.project.team_id;
            if below_of_others(&*tx, &row.host, &team).await? {
                new = false;
                let problem = format!(
                    "Another team on this Podnest uses a name that {} would cover. Add the names \
                     that you need one by one.",
                    row.host
                );
                let (problem, ready, active_since) = (Some(problem), false, None);
                check = Check { problem, ready, active_since, ..check };
            }
        }
        if new {
            let mut row = row.clone().into_active_model();
            row.status = Set(ACTIVE.to_owned());
            row.update(&*tx).await?;
        }
        save(&tx, &row.id, &check).await?;
        tx.commit().await?;
        Ok(new)
    }

    /// The record that visitors need. Without a public address, Podnest cannot know it.
    fn record(&self, host: &str) -> Option<String> {
        let mut all = self.addresses.clone();
        all.retain(|ip| self.inside || place::is_public(*ip));
        let ip = all.iter().find(|ip| ip.is_ipv4()).or(all.first())?;
        Some(format!("{} {host} {ip}", kind(*ip)))
    }

    /// The addresses of the server that are right for this name. Let's Encrypt cannot reach a
    /// private one, so it is only right where the certificate comes another way.
    fn addresses_for(&self, host: &str, brought: bool) -> Vec<IpAddr> {
        let inside = self.inside || brought || star_of(host).is_some();
        self.addresses.iter().copied().filter(|ip| inside || place::is_public(*ip)).collect()
    }

    /// Asks whoever answers at this address for the word of this server. This also
    /// finds servers behind a proxy, whose own address is in no DNS. `addresses` are
    /// those of the server that are right for the name.
    async fn leads_here(&self, host: &str, ip: IpAddr, addresses: &[IpAddr]) -> Leads {
        if addresses.contains(&ip) {
            return Leads::Here;
        }
        let outside = &self.engine.outside;
        // Nobody may use this to look around in the server's own network.
        if self.here.is_empty() || !(outside.anywhere || place::is_public(ip)) {
            return Leads::Elsewhere;
        }
        let with_https = async || {
            let address = SocketAddr::new(ip, outside.secure_port);
            match ask_with_https(address, host).await {
                Ok(word) if !word.contains(&self.here) => Leads::Elsewhere,
                // It came in with HTTPS, and a proxy went on to this server without.
                Ok(word) if word.contains(PLAIN) => Leads::InCircles,
                Ok(_) => Leads::Here,
                Err(_) => Leads::Elsewhere,
            }
        };
        let address = SocketAddr::new(ip, outside.port);
        match timeout(ASK_TIMEOUT, ask(address, host)).await {
            // Before there is a certificate, HTTPS may not answer at all.
            Ok(Ok(Said::Word(word))) if word.contains(&self.here) => match with_https().await {
                Leads::InCircles => Leads::InCircles,
                _ => Leads::Here,
            },
            // Cloudflare does this with "Always Use HTTPS".
            Ok(Ok(Said::UseHttps)) => with_https().await,
            Ok(Err(error)) if is_no_way(&error) => Leads::Unknown,
            _ => Leads::Elsewhere,
        }
    }
}

/// This server has no address of the kind that it would need to ask, mostly because it has no IPv6.
fn is_no_way(error: &std::io::Error) -> bool {
    use rustix::io::Errno;
    let code = Errno::from_io_error(error);
    // The last one is what a server says whose IPv6 is switched off as a whole.
    let all = [Errno::NETUNREACH, Errno::ADDRNOTAVAIL, Errno::AFNOSUPPORT];
    code.is_some_and(|code| all.contains(&code))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leads {
    Here,
    /// Here, but a proxy before this server drops HTTPS. Podnest leads each visitor back to HTTPS.
    InCircles,
    Elsewhere,
    /// This server cannot ask, for example because it has no IPv6.
    Unknown,
}

/// Whether somebody already has this name. The database allows a domain only once too.
async fn in_use(tx: &WriteTx, host: &str) -> Result<bool> {
    let there = domains::Entity::find()
        .filter(domains::Column::Host.eq(host))
        .filter(domains::Column::Status.eq(ACTIVE));
    Ok(there.one(&**tx).await?.is_some() || outside_sites::has(&**tx, host).await?)
}

enum Said {
    Word(String),
    /// The same address, but with HTTPS.
    UseHttps,
    Other,
}

async fn ask(address: SocketAddr, host: &str) -> std::io::Result<Said> {
    let mut stream = TcpStream::connect(address).await?;
    let question = format!("GET {HERE} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(question.as_bytes()).await?;
    let mut answer = Vec::new();
    stream.take(MOST_BYTES).read_to_end(&mut answer).await?;
    let answer = String::from_utf8_lossy(&answer);
    let Some((head, body)) = answer.split_once("\r\n\r\n") else { return Ok(Said::Other) };
    let secure = format!("https://{host}{HERE}");
    let to = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(name, value)| name.eq_ignore_ascii_case("location").then(|| value.trim()));
    Ok(match head.split_whitespace().nth(1) {
        Some("200") => Said::Word(body.to_owned()),
        Some("301" | "302" | "307" | "308")
            if to.is_some_and(|to| to.eq_ignore_ascii_case(&secure)) =>
        {
            Said::UseHttps
        }
        _ => Said::Other,
    })
}

async fn ask_with_https(address: SocketAddr, host: &str) -> reqwest::Result<String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .resolve(host, address)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(ASK_TIMEOUT)
        // This only asks where the name leads, and sends nothing that others may not see.
        .danger_accept_invalid_certs(true)
        .build()?;
    let url = format!("https://{host}:{}{HERE}", address.port());
    let mut answer = client.get(url).send().await?.error_for_status()?;
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await? {
        body.extend_from_slice(&part);
        if body.len() as u64 > MOST_BYTES {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// The names that a person also opened without HTTPS.
pub(crate) async fn plain(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let active = domains::Entity::find().filter(domains::Column::Status.eq(ACTIVE));
    let active = active.all(db).await?;
    Ok(active.into_iter().filter(plain_http).map(|row| row.host).collect())
}

/// Whether a certificate for these names is good for the host.
pub(crate) fn covers(names: &HashSet<String>, host: &str) -> bool {
    names.contains(host) || above(host).is_some_and(|name| names.contains(&name))
}

/// The star that covers the host, such as `*.shop.com`.
pub(crate) fn above(host: &str) -> Option<String> {
    host.split_once('.').map(|(_, above)| format!("*.{above}"))
}

/// Podnest and Caddy renew when a third of the time is left. Now they have tried for long.
pub(crate) fn is_late(life: Life, now: i64) -> bool {
    life.ends_at - now <= (14 * DAY).min((life.ends_at - life.starts_at) / 5)
}

fn kind(ip: IpAddr) -> &'static str {
    if ip.is_ipv4() { "A" } else { "AAAA" }
}

/// Whether the name leads to this server and nowhere else, and what to tell the person if not.
fn judge(
    host: &str,
    silent: bool,
    leads: &[(IpAddr, Leads)],
    server: &[IpAddr],
    tunnel: bool,
) -> (bool, Option<String>) {
    if silent {
        let text = format!(
            "The DNS servers of {host} do not answer. Check where you manage the domain that it is \
             active and uses the right name servers."
        );
        return (false, Some(text));
    }
    if leads.is_empty() {
        return (false, Some(format!("{host} has no DNS record yet.")));
    }
    if leads.len() > MOST_ADDRESSES {
        let text = format!(
            "{host} leads to {} addresses. Podnest checks at most {MOST_ADDRESSES}. Delete the \
             records that do not lead to this server.",
            leads.len()
        );
        return (false, Some(text));
    }
    let wrong: Vec<IpAddr> =
        leads.iter().filter(|(_, to)| *to == Leads::Elsewhere).map(|(ip, _)| *ip).collect();
    let circle = leads.iter().find(|(_, to)| *to == Leads::InCircles);
    let here = circle.is_some() || leads.iter().any(|(_, to)| *to == Leads::Here);
    let Some(first) = wrong.first() else {
        if let Some((ip, _)) = circle {
            let (who, what) = if place::is_cloudflare(*ip) {
                ("Cloudflare", "Set SSL/TLS to \"Full (strict)\" there.")
            } else {
                ("The proxy before this server", "Let it use HTTPS and port 443 there.")
            };
            return (
                true,
                Some(format!(
                    "{who} passes visitors of {host} on without HTTPS, so their browsers are led \
                     in a circle and show an error. {what}"
                )),
            );
        }
        if here {
            return (true, None);
        }
        let ip = leads[0].0;
        return (
            false,
            Some(format!(
                "{host} only leads to {ip}, and this server cannot check IPv6 addresses. Add an A \
             record too."
            )),
        );
    };
    let right = server.iter().find(|ip| ip.is_ipv4() == first.is_ipv4());
    let text = if tunnel {
        format!(
            "{host} does not lead to the tunnel of this server yet. At Cloudflare, its record must \
             be a CNAME to the tunnel, with the proxy on."
        )
    } else if wrong.iter().any(|ip| !place::is_public(*ip) && !server.contains(ip)) {
        format!("{host} leads to a private address, which visitors from the internet cannot reach.")
    } else if place::is_cloudflare(*first) {
        let last = match server.iter().find(|ip| ip.is_ipv4()) {
            Some(ip) => format!(" Check that the record there has the value {ip}."),
            None => String::new(),
        };
        format!(
            "{host} leads to Cloudflare, but Cloudflare does not lead to this server. Set the \
             record to \"DNS only\" there.{last}"
        )
    } else if here {
        let all: Vec<String> = wrong.iter().map(ToString::to_string).collect();
        format!(
            "{host} leads here, but also to {}. Delete the {} record with that value, or some \
             visitors end up there.",
            all.join(" and "),
            kind(*first)
        )
    } else if let Some(right) = right {
        format!(
            "{host} leads to {first}, which is not this server. Change the {} record to {right}.",
            kind(*first)
        )
    } else {
        format!("{host} leads to {first}, which is not this server.")
    };
    (false, Some(text))
}

/// Names the IPv6 addresses that this server could not ask. Let's Encrypt and many visitors try
/// those first, and an old one often stays when somebody changes the A record.
fn unknown_ipv6(host: &str, leads: &[(IpAddr, Leads)]) -> Option<String> {
    let all: Vec<String> = leads
        .iter()
        .filter(|(ip, to)| ip.is_ipv6() && *to == Leads::Unknown && !place::is_cloudflare(*ip))
        .map(|(ip, _)| ip.to_string())
        .collect();
    (!all.is_empty()).then(|| {
        format!(
            "{host} also has an AAAA record to {}, which Podnest cannot check. Let's Encrypt asks \
             there first. If that is not this server, delete the record.",
            all.join(" and ")
        )
    })
}

/// The word that tells this server from others. It stays the same, because Caddy's config holds it.
/// Everybody can ask for it, so it only shows where a name leads, never whose it is.
pub(crate) fn word(config: &podnest_core::Config, server_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update("podnest leads here");
    hash.update(config.dashboard_domain.as_deref().unwrap_or_default());
    hash.update([0]);
    hash.update(config.apps_domain.as_deref().unwrap_or_default());
    hash.update([0]);
    hash.update(server_id);
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_silent_dns_server_does_not_change_since_when_a_domain_is_away() {
        assert_eq!(away_since(false, true, None, 5), Some(5));
        assert_eq!(away_since(false, true, Some(3), 5), Some(3));
        assert_eq!(away_since(false, false, Some(3), 5), None);
        assert_eq!(away_since(true, true, None, 5), None);
        assert_eq!(away_since(true, true, Some(3), 5), Some(3));
    }

    #[test]
    fn a_certificate_is_late_long_after_it_should_have_been_renewed() {
        let life = |days| Life { starts_at: 0, ends_at: days * DAY };
        assert!(!is_late(life(90), 75 * DAY));
        assert!(is_late(life(90), 76 * DAY));
        // One for a week is renewed two days before.
        assert!(!is_late(life(7), 5 * DAY));
        assert!(is_late(life(7), 6 * DAY));
    }

    #[test]
    fn a_wrong_record_is_explained_with_what_to_change() {
        use Leads::{Elsewhere, Here, Unknown};
        let server = [ip("203.0.113.7")];
        let say = |leads: &[(&str, Leads)]| {
            let leads: Vec<_> = leads.iter().map(|(text, to)| (ip(text), *to)).collect();
            judge("shop.com", false, &leads, &server, false)
        };
        assert_eq!(say(&[("203.0.113.7", Here)]), (true, None));
        assert_eq!(say(&[("203.0.113.7", Here), ("2001:db8::1", Unknown)]), (true, None));
        for (leads, words) in [
            (&[][..], vec!["no DNS record yet"]),
            (&[("198.51.100.1", Elsewhere)], vec!["198.51.100.1", "A record to 203.0.113.7"]),
            (
                &[("203.0.113.7", Here), ("2a00::1", Elsewhere)],
                vec!["also to 2a00::1", "Delete the AAAA record"],
            ),
            (&[("104.16.0.1", Elsewhere)], vec!["Cloudflare", "DNS only", "203.0.113.7"]),
            (&[("2a00::1", Unknown)], vec!["Add an A record"]),
        ] {
            let (right, said) = say(leads);
            let said = said.unwrap();
            assert!(!right);
            assert!(words.iter().all(|word| said.contains(word)), "{said}");
        }
        assert!(judge("shop.com", true, &[], &server, false).1.unwrap().contains("do not answer"));
    }

    #[test]
    fn an_ipv6_address_that_nobody_could_ask_is_named() {
        use Leads::{Elsewhere, Here, Unknown};
        let say =
            |ip_6: &str, to| unknown_ipv6("shop.com", &[(ip("203.0.113.7"), Here), (ip(ip_6), to)]);
        let said = say("2a00::1", Unknown).unwrap();
        assert!(said.contains("AAAA record to 2a00::1") && said.contains("delete"), "{said}");
        assert_eq!(say("2606:4700::1", Unknown), None, "Cloudflare's leads on to the A record");
        assert_eq!(say("2a00::1", Here), None);
        assert_eq!(say("2a00::1", Elsewhere), None, "judge names it");
        use rustix::io::Errno;
        for code in [Errno::NETUNREACH, Errno::ADDRNOTAVAIL, Errno::AFNOSUPPORT] {
            assert!(is_no_way(&code.into()), "{code}");
        }
        assert!(!is_no_way(&Errno::CONNREFUSED.into()));
    }

    #[test]
    fn a_proxy_that_leads_in_circles_is_named_but_the_name_is_right() {
        let say = |text| judge("shop.com", false, &[(ip(text), Leads::InCircles)], &[], false);
        let (right, said) = say("104.16.0.1");
        let said = said.unwrap();
        assert!(
            right && said.starts_with("Cloudflare") && said.contains("Full (strict)"),
            "{said}"
        );
        let (right, said) = say("198.51.100.1");
        assert!(right && !said.unwrap().contains("Cloudflare"));
    }

    #[test]
    fn behind_a_tunnel_nobody_is_told_to_go_around_cloudflare() {
        let leads = [(ip("104.16.0.1"), Leads::Elsewhere)];
        let said = judge("shop.com", false, &leads, &[], true).1.unwrap();
        assert!(said.contains("CNAME") && !said.contains("DNS only"), "{said}");
    }

    #[test]
    fn a_private_address_is_not_named() {
        let leads = [(ip("10.1.2.3"), Leads::Elsewhere)];
        let said = judge("shop.com", false, &leads, &[], false).1.unwrap();
        assert!(said.contains("private address") && !said.contains("10.1.2.3"), "{said}");
    }

    #[test]
    fn a_wildcard_is_good_for_one_level() {
        let names = HashSet::from(["*.shop.com".to_owned(), "blog.com".to_owned()]);
        assert!(covers(&names, "a.shop.com") && covers(&names, "blog.com"));
        assert!(!covers(&names, "shop.com") && !covers(&names, "a.b.shop.com"));
    }
}
