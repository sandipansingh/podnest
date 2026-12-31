//! Makes the DNS records that people chose, at the providers that their teams connected.
//!
//! A record that Podnest did not make is never changed and never removed. So this asks first what
//! is there, and notes a record before the provider is asked to make it.

use std::{collections::HashMap, net::IpAddr, sync::Arc, time::Duration};

use futures_util::{StreamExt, future::join_all, stream};
use podnest_actions::{
    Cx,
    areas::{
        connections::{self, find_in_team},
        domains::{
            ACTIVE, Check, DnsAccount, MadeRecord, Records, all_records, checks, forget_records,
            records, save, save_records,
        },
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{connections as rows, domains, environments, projects, services},
    kinds::ConnectionKind,
    sea_orm::{ColumnTrait, EntityTrait, JoinType, QueryFilter, QueryOrder, QuerySelect},
};
use podnest_integrations::dns::{DnsProvider, Record, RecordKind, Zone};
use tokio::{sync::Mutex, time::timeout};

use super::{AT_ONCE, HOUR, MINUTE, wildcard::fingerprint};
use crate::{Engine, work::Every};

/// For everything that one account is asked at once.
const PATIENCE: Duration = Duration::from_secs(60);
/// The pauses in between get longer, from a minute to about four hours.
const MOST_TRIES: u32 = 9;

inventory::submit! {
    Every {
        name: "dns_records",
        seconds: 15,
        run: |engine| Box::pin(async move { look_after_records(&engine, None).await }),
    }
}

/// The job of a new domain and the regular look would make the same record twice.
static ALONE: Mutex<()> = Mutex::const_new(());

/// Finds out which accounts could make a missing record, and makes or removes what people chose.
/// For all domains, or for those of one service.
pub async fn look_after_records(engine: &Arc<Engine>, service_id: Option<&str>) -> Result<()> {
    let _alone = ALONE.lock().await;
    let (cx, db, now) = (&engine.cx, engine.cx.db.read(), engine.cx.clock.now_ms());
    let accounts = rows::Entity::find()
        .filter(rows::Column::Kind.eq(ConnectionKind::Dns))
        .order_by_asc(rows::Column::Id)
        .all(db)
        .await?;
    let mut known = all_records(db).await?;
    if accounts.is_empty() && known.is_empty() {
        return Ok(());
    }
    let domains = domains_with_teams(cx).await?;
    let mut by_team: HashMap<String, Vec<rows::Model>> = HashMap::new();
    for account in accounts {
        by_team.entry(account.team_id.clone()).or_default().push(account);
    }
    let (here, gone): (Vec<_>, Vec<_>) =
        known.keys().cloned().partition(|id| domains.iter().any(|(row, _)| row.id == *id));
    let ours: Vec<_> = domains
        .iter()
        .filter(|(row, _)| service_id.is_none_or(|id| row.service_id == id))
        .collect();
    find_accounts(cx, &ours, &by_team, &mut known).await?;

    let is_due = |id: &String| known.get(id).is_some_and(|records| records.next_try_at <= now);
    let chosen = here.iter().filter(|id| is_due(id)).filter_map(|id| {
        let (_, team) = ours.iter().find(|(row, _)| row.id == **id)?;
        let records = &known[id];
        (records.remove || !records.wanted.is_empty()).then_some((id, Some(&**team)))
    });
    let left = gone.iter().filter(|id| service_id.is_none() && is_due(id)).map(|id| (id, None));
    let work: Vec<_> = chosen.chain(left).map(|(id, team)| settle(engine, id, team)).collect();
    let done: Vec<_> = stream::iter(work).buffer_unordered(AT_ONCE).collect().await;
    done.into_iter().collect()
}

/// Every domain with the ID of its team. One whose app is in the bin keeps its records.
async fn domains_with_teams(cx: &Cx) -> Result<Vec<(domains::Model, String)>> {
    let service = domains::Entity::belongs_to(services::Entity)
        .from(domains::Column::ServiceId)
        .to(services::Column::Id)
        .into();
    let environment = services::Entity::belongs_to(environments::Entity)
        .from(services::Column::EnvironmentId)
        .to(environments::Column::Id)
        .into();
    let project = environments::Entity::belongs_to(projects::Entity)
        .from(environments::Column::ProjectId)
        .to(projects::Column::Id)
        .into();
    let db = cx.db.read();
    let teams: Vec<(String, String)> = domains::Entity::find()
        .select_only()
        .column(domains::Column::Id)
        .column(projects::Column::TeamId)
        .join(JoinType::InnerJoin, service)
        .join(JoinType::InnerJoin, environment)
        .join(JoinType::InnerJoin, project)
        .into_tuple()
        .all(db)
        .await?;
    let teams: HashMap<_, _> = teams.into_iter().collect();
    let all = domains::Entity::find().order_by_asc(domains::Column::Id).all(db).await?;
    let with_team = |row: domains::Model| teams.get(&row.id).cloned().map(|team| (row, team));
    Ok(all.into_iter().filter_map(with_team).collect())
}

/// Notes for each domain that misses a record which account of its team holds it.
async fn find_accounts(
    cx: &Cx,
    domains: &[&(domains::Model, String)],
    by_team: &HashMap<String, Vec<rows::Model>>,
    known: &mut HashMap<String, Records>,
) -> Result<()> {
    let now = cx.clock.now_ms();
    let checks = checks(cx.db.read(), domains.iter().map(|(row, _)| &*row.id)).await?;
    let mut due = Vec::new();
    for (row, team) in domains {
        let accounts = by_team.get(team).map_or(&[][..], Vec::as_slice);
        let mark = fingerprint(accounts, &row.host);
        let is_due = match known.get(&row.id) {
            None => !accounts.is_empty(),
            Some(known) => known.known != mark || now >= known.look_again_at,
        };
        let leads_here = checks.get(&row.id).is_some_and(|check| check.leads_here);
        if is_due && !(leads_here && row.status == ACTIVE) {
            due.push((row, accounts, mark));
        }
    }
    let asked: HashMap<&str, &rows::Model> =
        due.iter().flat_map(|(_, accounts, _)| *accounts).map(|row| (&*row.id, row)).collect();
    let zones = join_all(asked.into_iter().map(async |(id, row)| {
        let ask = async { open(cx, row).await?.zones().await };
        let zones = match timeout(PATIENCE, ask).await {
            Ok(Ok(zones)) => Some(zones),
            Ok(Err(error)) => {
                tracing::warn!("the DNS account {id} does not say what it holds: {error}");
                None
            }
            Err(_) => None,
        };
        (id, zones)
    }))
    .await;
    let zones: HashMap<_, _> = zones.into_iter().collect();
    for (row, accounts, mark) in due {
        let closest = accounts
            .iter()
            .filter_map(|account| {
                let zone = closest(zones[&*account.id].as_ref()?, &row.host)?;
                Some(DnsAccount {
                    connection_id: account.id.clone(),
                    name: account.name.clone(),
                    zone_id: zone.id.clone(),
                    zone: zone.name.clone(),
                })
            })
            // The first of several that are equally close.
            .reduce(|best, one| if one.zone.len() > best.zone.len() { one } else { best });
        let all_said = accounts.iter().all(|account| zones[&*account.id].is_some());
        let again = now + if all_said { HOUR } else { 5 * MINUTE };
        let new = change(cx, &row.id, |records| {
            // One that is silent for a moment still holds it.
            if closest.is_some() || all_said {
                records.account = closest;
            }
            (records.known, records.look_again_at) = (mark, again);
        });
        known.insert(row.id.clone(), new.await?);
    }
    Ok(())
}

/// The zone that holds the name, and not one above it.
pub(super) fn closest<'a>(zones: &'a [Zone], host: &str) -> Option<&'a Zone> {
    let holds = |zone: &&Zone| {
        host == zone.name || host.strip_suffix(&*zone.name).is_some_and(|rest| rest.ends_with('.'))
    };
    zones.iter().filter(holds).max_by_key(|zone| zone.name.len())
}

/// Does what a person chose for one domain. Without a team, the domain is deleted.
async fn settle(engine: &Engine, id: &str, team: Option<&str>) -> Result<()> {
    let cx = &engine.cx;
    let work = async {
        match team {
            Some(team) if !get(cx, id).await?.remove => make(engine, id, team).await,
            _ => remove(cx, id).await,
        }
    };
    let late = || Err(Error::conflict("The DNS account did not answer in time."));
    let Err(error) = timeout(PATIENCE, work).await.unwrap_or_else(|_| late()) else {
        return match team {
            Some(_) => change(cx, id, |records| {
                (records.problem, records.tries, records.next_try_at) = (None, 0, 0);
            })
            .await
            .map(drop),
            None => forget(cx, id).await,
        };
    };
    if let Error::Internal(cause) = &error {
        tracing::error!("the DNS records of {id}: {cause:#}");
    }
    let now = cx.clock.now_ms();
    let after = change(cx, id, |records| {
        records.tries += 1;
        records.next_try_at = now + (MINUTE << (records.tries - 1).min(8));
        records.problem = Some(error.public_message());
        // Something is in the way, or it goes on for too long. The person can choose it again.
        if matches!(error, Error::Conflict { .. } | Error::Invalid { .. } | Error::NotFound { .. })
            && team.is_some()
            || records.tries >= MOST_TRIES
        {
            (records.wanted, records.remove) = (Vec::new(), false);
        }
    })
    .await?;
    if team.is_none() && after.tries >= MOST_TRIES {
        for made in after.made {
            tracing::warn!("{} stays at {}", made.record, made.account.name);
        }
        forget(cx, id).await?;
    }
    Ok(())
}

async fn make(engine: &Engine, id: &str, team: &str) -> Result<()> {
    let cx = &engine.cx;
    let start = get(cx, id).await?;
    let Some(account) = &start.account else {
        return Err(Error::conflict("No DNS account of this team holds this domain any more."));
    };
    let provider =
        open(cx, &find_in_team(cx.db.read(), team, &account.connection_id).await?).await?;
    let zone = Zone { id: account.zone_id.clone(), name: account.zone.clone() };
    for text in &start.wanted {
        let record = parse(text)?;
        if record.kind == RecordKind::Txt {
            if engine.outside.dns.says(&record.name, &record.value).await {
                done(cx, id, text).await?;
                continue;
            }
        } else {
            // What Podnest made for another server.
            for old in start.made.iter().filter(|old| {
                old.record != *text
                    && parse(&old.record)
                        .is_ok_and(|old| old.kind != RecordKind::Txt && old.name == record.name)
            }) {
                remove_one(cx, id, old).await?;
            }
            let there = provider.found_at(&zone, &record.name).await?;
            let others: Vec<_> = there.iter().filter(|there| !is_same(there, text)).collect();
            if !others.is_empty() {
                let others: Vec<_> = others.into_iter().map(|other| &**other).collect();
                return Err(Error::conflict(format!(
                    "There is already a record at {}: {}. Podnest does not change a record that \
                     it did not make. Replace it there with {text}, or remove it and try again.",
                    account.name,
                    others.join(" and ")
                )));
            }
            if !there.is_empty() {
                done(cx, id, text).await?;
                continue;
            }
        }
        let made = MadeRecord { record: text.clone(), account: account.clone() };
        let noted = change(cx, id, |records| {
            // The person may have changed their mind.
            if records.wanted.contains(text) && !records.made.contains(&made) {
                records.made.push(made.clone());
            }
        });
        if !noted.await?.wanted.contains(text) {
            return Ok(());
        }
        if let Err(error) = provider.put(&zone, &record).await {
            // If it is not there, a later one with the same words belongs to somebody else.
            if record.kind != RecordKind::Txt
                && provider.found_at(&zone, &record.name).await.is_ok_and(|there| there.is_empty())
            {
                change(cx, id, |records| records.made.retain(|one| *one != made)).await?;
            }
            return Err(error);
        }
        done(cx, id, text).await?;
    }
    Ok(())
}

async fn done(cx: &Cx, id: &str, text: &str) -> Result<()> {
    change(cx, id, |records| records.wanted.retain(|one| one != text)).await.map(drop)
}

async fn remove(cx: &Cx, id: &str) -> Result<()> {
    for made in get(cx, id).await?.made {
        remove_one(cx, id, &made).await?;
    }
    change(cx, id, |records| records.remove = false).await?;
    // The next look finds out soon that the name leads nowhere.
    let tx = cx.db.begin_write().await?;
    if let Some(check) = checks(&*tx, [id]).await?.remove(id) {
        save(&tx, id, &Check { leads_here: false, checked_at: 0, ..check }).await?;
    }
    tx.commit().await
}

async fn remove_one(cx: &Cx, id: &str, made: &MadeRecord) -> Result<()> {
    let account = &made.account;
    let row = rows::Entity::find_by_id(&account.connection_id).one(cx.db.read()).await?;
    match row {
        Some(row) => {
            let zone = Zone { id: account.zone_id.clone(), name: account.zone.clone() };
            // It removes nothing with another value.
            open(cx, &row).await?.remove(&zone, &parse(&made.record)?).await?;
        }
        // Nobody can remove it any more but the person.
        None => tracing::warn!("{} stays, because {} is gone", made.record, account.name),
    }
    change(cx, id, |records| records.made.retain(|one| one != made)).await.map(drop)
}

async fn open(cx: &Cx, row: &rows::Model) -> Result<Box<dyn DnsProvider>> {
    connections::open::<dyn DnsProvider>(cx, row).await
}

async fn get(cx: &Cx, id: &str) -> Result<Records> {
    Ok(records(cx.db.read(), [id]).await?.remove(id).unwrap_or_default())
}

/// A person can choose something else at any time, so each change starts from what is saved.
async fn change(cx: &Cx, id: &str, change: impl FnOnce(&mut Records)) -> Result<Records> {
    let tx = cx.db.begin_write().await?;
    let mut now = records(&*tx, [id]).await?.remove(id).unwrap_or_default();
    change(&mut now);
    save_records(&tx, id, &now).await?;
    tx.commit().await?;
    Ok(now)
}

/// Unless somebody brought the domain back.
async fn forget(cx: &Cx, id: &str) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    if domains::Entity::find_by_id(id).one(&*tx).await?.is_none() {
        forget_records(&tx, id).await?;
    }
    tx.commit().await
}

/// The opposite of how a check writes it, such as `A shop.com 203.0.113.7`.
fn parse(text: &str) -> Result<Record> {
    let mut parts = text.splitn(3, ' ');
    let (Some(kind), Some(name), Some(value)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(Error::conflict(format!("{text} is no DNS record.")));
    };
    let kind = match kind {
        "A" => RecordKind::A,
        "AAAA" => RecordKind::Aaaa,
        "TXT" => RecordKind::Txt,
        _ => return Err(Error::conflict(format!("Podnest makes no {kind} records here."))),
    };
    Ok(Record { name: name.to_owned(), kind, value: value.to_owned(), ttl_seconds: None })
}

/// An address can be written in several ways.
fn is_same(one: &str, other: &str) -> bool {
    let read = |text: &str| {
        let (rest, value) = text.rsplit_once(' ').unwrap_or_default();
        let address: Option<IpAddr> = value.parse().ok();
        (rest.to_lowercase(), address.map_or_else(|| value.to_lowercase(), |ip| ip.to_string()))
    };
    read(one) == read(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_closest_zone_holds_a_name() {
        let zones: Vec<_> = ["shop.com", "eu.shop.com", "op.com"]
            .map(|name| Zone { id: name.into(), name: name.into() })
            .into();
        let of = |host| closest(&zones, host).map(|zone| &*zone.name);
        assert_eq!(of("www.shop.com"), Some("shop.com"));
        assert_eq!(of("shop.com"), Some("shop.com"));
        assert_eq!(of("a.eu.shop.com"), Some("eu.shop.com"));
        assert_eq!(of("myshop.com"), None);
        assert_eq!(of("com"), None);
    }

    #[test]
    fn records_are_compared_by_what_they_mean() {
        assert!(is_same("AAAA Shop.com 2001:db8::1", "AAAA shop.com 2001:0db8:0::1"));
        assert!(!is_same("A shop.com 203.0.113.7", "A shop.com 203.0.113.8"));
        assert!(!is_same("A shop.com 203.0.113.7", "CNAME shop.com 203.0.113.7"));
        assert_eq!(
            parse("TXT _podnest.shop.com podnest-team=1f").unwrap().value,
            "podnest-team=1f"
        );
        assert!(parse("CNAME shop.com a.test").is_err());
    }
}
