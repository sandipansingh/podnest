//! Looks whether the domains of apps lead to their server, and lets the ones in that do.
//!
//! A domain that led here once stays, whatever its DNS says later: a DNS server that is down for a
//! minute must not take a site offline. The person only sees what is wrong.

mod dns;
mod place;
mod wildcard;

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use futures_util::{StreamExt, stream};
use podnest_actions::{
    LOCAL_SERVER,
    areas::domains::{ACTIVE, Check, LOOK, WAITING, checks, save},
};
use podnest_core::{Result, created_at_ms};
use podnest_db::{
    entities::{domains, servers, services},
    queue::JobKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

pub use dns::{Dns, Silent};
pub(crate) use wildcard::certificate;
pub use wildcard::{Acme, look_after_wildcard};

use crate::{
    Engine,
    routes::{HERE, Tls},
    work::{Every, Handler},
};

const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;
const AT_ONCE: usize = 8;
const ASK_TIMEOUT: Duration = Duration::from_secs(5);

inventory::submit! {
    Every { name: "domains", seconds: 15, run: |engine| Box::pin(async move { look(&engine, None).await }) }
}

inventory::submit! {
    // Right after somebody added one.
    Handler {
        kind: JobKind::Check,
        name: LOOK,
        run: |engine, job, _| Box::pin(async move {
            look(&engine, job.payload["service_id"].as_str()).await
        }),
    }
}

/// How this server sees the internet.
#[derive(Clone, Debug)]
pub struct Outside {
    pub dns: Dns,
    /// Where visitors come in without HTTPS.
    pub port: u16,
    /// Also asks addresses that are not on the internet. For tests.
    pub anywhere: bool,
    pub acme: Acme,
}

impl Default for Outside {
    fn default() -> Self {
        Self { dns: Dns::default(), port: 80, anywhere: false, acme: Acme::default() }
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
    let mut by_server: HashMap<String, Vec<(domains::Model, bool)>> = HashMap::new();
    for row in rows {
        let Some(app) = apps.iter().find(|app| app.id == row.service_id) else { continue };
        let shown = app.live_deploy_id.is_some();
        by_server.entry(app.server_id.clone()).or_default().push((row, shown));
    }
    for (server_id, rows) in by_server {
        // Not every server can do this yet.
        let Ok(server) = Server::find(engine, &server_id).await else { continue };
        let work: Vec<_> = rows
            .into_iter()
            .map(|(row, shown)| {
                let before = known.remove(&row.id).unwrap_or_default();
                server.check(row, shown, before)
            })
            .collect();
        let changed: Vec<Result<bool>> =
            stream::iter(work).buffer_unordered(AT_ONCE).collect().await;
        if changed.into_iter().collect::<Result<Vec<_>>>()?.contains(&true) {
            engine.apply_routes(&server_id).await?;
        }
    }
    Ok(())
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

/// A server and what is needed to tell whether a name leads to it.
struct Server<'a> {
    engine: &'a Engine,
    here: String,
    /// Its public addresses, as far as they are known.
    addresses: Vec<IpAddr>,
    /// Empty if no certificates are needed.
    certificates: Option<HashSet<String>>,
}

impl<'a> Server<'a> {
    async fn find(engine: &'a Engine, id: &str) -> Result<Self> {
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
        let certificates = match engine.tls() {
            Tls::Public { .. } | Tls::Internal => Some(caddy.certificates().await?),
            Tls::Tunnel { .. } | Tls::Off => None,
        };
        Ok(Self {
            engine,
            here: caddy.here().to_owned(),
            // Behind Cloudflare's proxy, the DNS does not say where the server is.
            addresses: addresses.into_iter().filter(|ip| !place::is_cloudflare(*ip)).collect(),
            certificates,
        })
    }

    /// Looks at one domain and saves what it finds. Returns whether visitors may come in now.
    async fn check(&self, row: domains::Model, shown: bool, before: Check) -> Result<bool> {
        let (host, now) = (&*row.host, self.engine.cx.clock.now_ms());
        let found = self.engine.outside.dns.addresses(host).await;
        let mut leads = Vec::new();
        for ip in found.as_deref().unwrap_or_default() {
            leads.push((*ip, self.leads_here(host, *ip).await));
        }
        let (right, mut problem) = judge(host, found.is_err(), &leads, &self.addresses);
        let active = right || row.status == ACTIVE;
        let ready = active && self.certificates.as_ref().is_none_or(|names| covers(names, host));
        // Caddy only asks for certificates of names that lead somewhere.
        let since = if shown { before.active_since.unwrap_or(now) } else { now };
        if active && !ready && problem.is_none() {
            problem = if !shown {
                Some(format!(
                    "This app has no live deploy yet. {host} works as soon as there is one."
                ))
            } else if now - since >= MINUTE
                && !self.engine.outside.dns.allows_lets_encrypt(host).await
            {
                Some(format!(
                    "{host} has a CAA record that does not allow Let's Encrypt, so there is no \
                     certificate. Add a CAA record with the value 0 issue \"letsencrypt.org\"."
                ))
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
        let check = Check {
            record: self.record(host),
            problem,
            ready: ready && shown,
            active_since: active.then_some(since),
            checked_at: now,
        };
        self.save(&row, active, &check).await
    }

    async fn save(&self, row: &domains::Model, active: bool, check: &Check) -> Result<bool> {
        let tx = self.engine.cx.db.begin_write().await?;
        // It may be gone by now.
        let Some(row) = domains::Entity::find_by_id(&row.id).one(&*tx).await? else {
            return Ok(false);
        };
        let new = active && row.status == WAITING;
        if new {
            let mut row = row.clone().into_active_model();
            row.status = Set(ACTIVE.to_owned());
            row.update(&*tx).await?;
        }
        save(&tx, &row.id, check).await?;
        tx.commit().await?;
        Ok(new)
    }

    fn record(&self, host: &str) -> Option<String> {
        let ip = self.addresses.iter().find(|ip| ip.is_ipv4()).or(self.addresses.first())?;
        Some(format!("{} {host} {ip}", kind(*ip)))
    }

    /// Asks whoever answers at this address for the word that only this install knows. This also
    /// finds servers behind a proxy, whose own address is in no DNS.
    async fn leads_here(&self, host: &str, ip: IpAddr) -> Leads {
        if self.addresses.contains(&ip) {
            return Leads::Here;
        }
        let outside = &self.engine.outside;
        // Nobody may use this to look around in the server's own network.
        if self.here.is_empty() || !(outside.anywhere || place::is_public(ip)) {
            return Leads::Elsewhere;
        }
        let address = SocketAddr::new(ip, outside.port);
        match timeout(ASK_TIMEOUT, ask(address, host, &self.here)).await {
            Ok(Ok(true)) => Leads::Here,
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::NetworkUnreachable => {
                Leads::Unknown
            }
            _ => Leads::Elsewhere,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leads {
    Here,
    Elsewhere,
    /// This server cannot ask, for example because it has no IPv6.
    Unknown,
}

async fn ask(address: SocketAddr, host: &str, here: &str) -> std::io::Result<bool> {
    let mut stream = TcpStream::connect(address).await?;
    let question = format!("GET {HERE} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(question.as_bytes()).await?;
    let mut answer = Vec::new();
    stream.take(16 * 1024).read_to_end(&mut answer).await?;
    let answer = String::from_utf8_lossy(&answer);
    let good = answer.split_whitespace().nth(1) == Some("200");
    Ok(good && answer.split_once("\r\n\r\n").is_some_and(|(_, body)| body.contains(here)))
}

/// Whether a certificate for these names is good for the host.
pub(crate) fn covers(names: &HashSet<String>, host: &str) -> bool {
    let wildcard = host.split_once('.').map(|(_, above)| format!("*.{above}"));
    names.contains(host) || wildcard.is_some_and(|name| names.contains(&name))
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
    let wrong: Vec<IpAddr> =
        leads.iter().filter(|(_, to)| *to == Leads::Elsewhere).map(|(ip, _)| *ip).collect();
    let here = leads.iter().any(|(_, to)| *to == Leads::Here);
    let Some(first) = wrong.first() else {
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
    let text = if place::is_cloudflare(*first) {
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

/// The word that tells this install from others. It stays the same, because Caddy's config holds it.
pub(crate) fn word(config: &podnest_core::Config) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update("podnest leads here");
    hash.update(config.dashboard_domain.as_deref().unwrap_or_default());
    hash.update([0]);
    hash.update(config.apps_domain.as_deref().unwrap_or_default());
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_wrong_record_is_explained_with_what_to_change() {
        use Leads::{Elsewhere, Here, Unknown};
        let server = [ip("203.0.113.7")];
        let say = |leads: &[(&str, Leads)]| {
            let leads: Vec<_> = leads.iter().map(|(text, to)| (ip(text), *to)).collect();
            judge("shop.com", false, &leads, &server)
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
        assert!(judge("shop.com", true, &[], &server).1.unwrap().contains("do not answer"));
    }

    #[test]
    fn a_wildcard_is_good_for_one_level() {
        let names = HashSet::from(["*.shop.com".to_owned(), "blog.com".to_owned()]);
        assert!(covers(&names, "a.shop.com") && covers(&names, "blog.com"));
        assert!(!covers(&names, "shop.com") && !covers(&names, "a.b.shop.com"));
    }
}
