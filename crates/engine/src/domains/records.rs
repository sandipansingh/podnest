//! Makes the DNS records that people chose, at the providers that their teams connected.
//!
//! A record that Podnest did not make is never changed and never removed. So this asks first what
//! is there, and only adds. A record is noted before the provider is asked to make it, and it counts
//! as Podnest's once the provider said yes.

use std::{collections::HashMap, net::IpAddr, sync::Arc};

use futures_util::{StreamExt, future::join_all, stream};
use podnest_actions::{
    Actor, Cx,
    areas::{
        connections::{self, find_in_team},
        domains::{
            ACTIVE, Check, DnsAccount, MadeRecord, Records, RecordsLeft, all_records, checks,
            forget_records, records, save, save_records, star_of,
        },
    },
    run,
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
    find_accounts(engine, &ours, &by_team, &mut known).await?;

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
pub(super) async fn domains_with_teams(cx: &Cx) -> Result<Vec<(domains::Model, String)>> {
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
    engine: &Engine,
    domains: &[&(domains::Model, String)],
    by_team: &HashMap<String, Vec<rows::Model>>,
    known: &mut HashMap<String, Records>,
) -> Result<()> {
    let (cx, patience) = (&engine.cx, engine.outside.patience);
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
        // One without a certificate can get it through the account, and one with a star only so.
        let is_done = checks.get(&row.id).is_some_and(|check| check.leads_here && check.ready);
        let needs_none = is_done && row.status == ACTIVE && star_of(&row.host).is_none();
        if is_due && !needs_none {
            due.push((row, team, accounts, mark));
        }
    }
    let asked: HashMap<&str, &rows::Model> =
        due.iter().flat_map(|(_, _, accounts, _)| *accounts).map(|row| (&*row.id, row)).collect();
    let zones = join_all(asked.into_iter().map(async |(id, row)| {
        let ask = async { open(cx, row).await?.zones().await };
        let zones = match timeout(patience, ask).await {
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
    for (row, team, accounts, mark) in due {
        let closest = accounts
            .iter()
            .filter_map(|account| {
                let host = star_of(&row.host).unwrap_or(&row.host);
                let zone = closest(zones[&*account.id].as_ref()?, host)?;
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
            records.team_id = team.clone();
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
            Some(team) if !get(cx, id).await?.remove => {
                make(cx, id, team).await.map(|()| Vec::new())
            }
            _ => remove(cx, id).await,
        }
    };
    let done = timeout(engine.outside.patience, work).await;
    let is_late = done.is_err();
    let late = || Err(Error::conflict("The DNS account did not answer in time."));
    let error = match done.unwrap_or_else(|_| late()) {
        Ok(left) if team.is_none() => return forget(cx, id, left).await,
        Ok(left) => {
            let problem = (!left.is_empty()).then(|| {
                format!("Podnest could not remove {}. Look there yourself.", left.join(" and "))
            });
            let settled = change(cx, id, |records| {
                (records.problem, records.tries, records.next_try_at) = (problem, 0, 0);
                records.made.retain(|made| !left.contains(&place(made)));
            });
            return settled.await.map(drop);
        }
        Err(error) => error,
    };
    if let Error::Internal(cause) = &error {
        tracing::error!("the DNS records of {id}: {cause:#}");
    }
    let now = cx.clock.now_ms();
    let after = change(cx, id, |records| {
        records.tries += 1;
        records.next_try_at = now + (MINUTE << (records.tries - 1).min(8));
        records.problem = Some(error.public_message());
        // Made, but the old one is still there.
        let is_half = records.sure().any(|made| records.wanted.contains(&made.record));
        let is_unclear = is_late || is_half || records.made.iter().any(|made| !made.sure);
        let is_no = matches!(
            error,
            Error::Conflict { .. } | Error::Invalid { .. } | Error::NotFound { .. }
        );
        // Something is in the way, or it goes on for too long. The person can choose it again.
        if is_no && !is_unclear && team.is_some() || records.tries >= MOST_TRIES {
            (records.wanted, records.remove) = (Vec::new(), false);
        }
    })
    .await?;
    if team.is_none() && after.tries >= MOST_TRIES {
        forget(cx, id, after.made.iter().map(place).collect()).await?;
    }
    Ok(())
}

async fn make(cx: &Cx, id: &str, team: &str) -> Result<()> {
    let start = get(cx, id).await?;
    let Some(account) = &start.account else {
        return Err(Error::conflict("No DNS account of this team holds this domain any more."));
    };
    let provider =
        open(cx, &find_in_team(cx.db.read(), team, &account.connection_id).await?).await?;
    let zone = Zone { id: account.zone_id.clone(), name: account.zone.clone() };
    for text in &start.wanted {
        let record = parse(text)?;
        let noted = |one: &MadeRecord| one.record == *text && one.account == *account;
        if provider.has(&zone, &record).await? {
            // From a try whose end nobody saw. Without one, it is not Podnest's.
            confirm(cx, id, account, text).await?;
        } else {
            change(cx, id, |records| records.made.retain(|one| !noted(one))).await?;
            if record.kind != RecordKind::Txt {
                let there = provider.found_at(&zone, &record.name).await?;
                let is_own = |there: &str| start.sure().any(|own| is_same(&own.record, there));
                let others: Vec<_> =
                    there.iter().filter(|there| !is_own(there)).map(|there| &**there).collect();
                if !others.is_empty() {
                    return Err(Error::conflict(format!(
                        "There is already a record at {}: {}. Podnest does not change a record \
                         that it did not make. Replace it there with {text}, or remove it and try \
                         again.",
                        account.name,
                        others.join(" and ")
                    )));
                }
            }
            let new = MadeRecord { record: text.clone(), account: account.clone(), sure: false };
            let now = change(cx, id, |records| {
                // The person may have changed their mind.
                if records.wanted.contains(text) {
                    records.made.push(new);
                }
            });
            if !now.await?.wanted.contains(text) {
                return Ok(());
            }
            if let Err(error) = provider.add(&zone, &record).await {
                // A later one with the same words would belong to somebody else.
                if provider.has(&zone, &record).await.is_ok_and(|is_there| !is_there) {
                    change(cx, id, |records| records.made.retain(|one| !noted(one))).await?;
                }
                return Err(error);
            }
            confirm(cx, id, account, text).await?;
        }
        // What Podnest made for another server. It goes last, so the name always leads somewhere.
        let is_old = |old: &&MadeRecord| {
            old.record != *text
                && record.kind != RecordKind::Txt
                && parse(&old.record)
                    .is_ok_and(|old| old.kind != RecordKind::Txt && old.name == record.name)
        };
        for old in start.made.iter().filter(is_old) {
            if let Some(left) = remove_one(cx, id, old).await? {
                tracing::warn!("{left} stays");
                change(cx, id, |records| records.made.retain(|one| one != old)).await?;
            }
        }
        change(cx, id, |records| records.wanted.retain(|one| one != text)).await?;
    }
    Ok(())
}

/// The record is there. If Podnest noted it, then Podnest made it.
async fn confirm(cx: &Cx, id: &str, account: &DnsAccount, text: &str) -> Result<()> {
    change(cx, id, |records| {
        for made in &mut records.made {
            made.sure |= made.record == text && made.account == *account;
        }
    })
    .await
    .map(drop)
}

/// Removes what Podnest made, and says what has to stay.
async fn remove(cx: &Cx, id: &str) -> Result<Vec<String>> {
    let mut left = Vec::new();
    for made in get(cx, id).await?.made {
        left.extend(remove_one(cx, id, &made).await?);
    }
    change(cx, id, |records| records.remove = false).await?;
    // The next look finds out soon that the name leads nowhere.
    let tx = cx.db.begin_write().await?;
    if let Some(check) = checks(&*tx, [id]).await?.remove(id) {
        save(&tx, id, &Check { leads_here: false, checked_at: 0, ..check }).await?;
    }
    tx.commit().await?;
    Ok(left)
}

/// Says which record stays, because only the person can remove it. That one is still noted.
async fn remove_one(cx: &Cx, id: &str, made: &MadeRecord) -> Result<Option<String>> {
    let account = &made.account;
    let row = rows::Entity::find_by_id(&account.connection_id).one(cx.db.read()).await?;
    let stays = match row {
        Some(row) => {
            let zone = Zone { id: account.zone_id.clone(), name: account.zone.clone() };
            let (provider, record) = (open(cx, &row).await?, parse(&made.record)?);
            if made.sure {
                // It removes nothing with another value.
                provider.remove(&zone, &record).await?;
                false
            } else {
                // It may be the person's.
                provider.has(&zone, &record).await?
            }
        }
        // Nobody can ask there any more.
        None => true,
    };
    if stays {
        return Ok(Some(place(made)));
    }
    change(cx, id, |records| records.made.retain(|one| one != made)).await?;
    Ok(None)
}

/// Such as `A shop.com 203.0.113.7 at Our DNS`.
fn place(made: &MadeRecord) -> String {
    format!("{} at {}", made.record, made.account.name)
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

/// Unless somebody brought the domain back. People find in the list of events what stays.
async fn forget(cx: &Cx, id: &str, left: Vec<String>) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    if domains::Entity::find_by_id(id).one(&*tx).await?.is_some() {
        return Ok(());
    }
    if left.is_empty() {
        forget_records(&tx, id).await?;
        return tx.commit().await;
    }
    drop(tx);
    let team_id = get(cx, id).await?.team_id;
    let action = RecordsLeft { team_id, id: id.to_owned(), records: left };
    run(cx, &Actor::system("domains"), action).await.map(drop)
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
