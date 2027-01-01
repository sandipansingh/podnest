//! Gets the certificates for `*.shop.com` and others that people brought with a star, through the
//! DNS account that a person chose for it, and renews them.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use podnest_actions::{
    Cx,
    areas::{
        domains::{
            ACTIVE, STATE, StarAccount, Wildcard, forget_star, star_accounts, star_of, star_states,
        },
        site_rules::certificates::facts,
    },
};
use podnest_core::Result;
use podnest_db::{
    entities::{connections, domains, services, settings},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect},
};

use super::{
    records::domains_with_teams,
    wildcard::{Kept, clean_up, load, look_after, pause, save},
};
use crate::{Engine, routes::Certificate, work::Every};

/// The account of a team at Let's Encrypt is a row with this and its ID. Let's Encrypt remembers
/// for some weeks what an account showed, so no two teams may share one.
const ACME: &str = "domain_acme:";
/// A certificate for Caddy that is from here has this and the ID of its domain as its ID.
pub(super) const ID: &str = "star:";
/// Teams that get their certificates side by side. Each mostly waits for others.
const TEAMS_AT_ONCE: usize = 32;
/// Nothing new is started for a team after this. The others are first in the next round, because
/// one that failed has a pause.
const FOR_ONE_TEAM: Duration = Duration::from_secs(20);
/// An old DNS record does no harm, so at some point it may stay.
const MOST_REMOVALS: u32 = 5;

inventory::submit! {
    Every {
        name: "star_certificates",
        seconds: 15,
        run: |engine| Box::pin(async move { look_after_stars(&engine).await }),
    }
}

/// Gets the certificates that people chose, and throws away those that nobody wants any more.
pub async fn look_after_stars(engine: &Arc<Engine>) -> Result<()> {
    let cx = &engine.cx;
    let mut chosen = star_accounts(cx.db.read()).await?;
    let known: Vec<String> = settings::Entity::find()
        .select_only()
        .column(settings::Column::Key)
        .filter(settings::Column::Key.starts_with(STATE))
        .into_tuple()
        .all(cx.db.read())
        .await?;
    if chosen.is_empty() && known.is_empty() {
        return Ok(());
    }
    let domains: HashMap<String, (domains::Model, String)> = domains_with_teams(cx)
        .await?
        .into_iter()
        .map(|(row, team)| (row.id.clone(), (row, team)))
        .collect();
    let gone: Vec<String> = chosen
        .iter()
        .filter(|(id, one)| domains.get(*id).is_none_or(|(_, team)| *team != one.team_id))
        .map(|(id, _)| id.clone())
        .collect();
    for id in gone {
        chosen.remove(&id);
        let tx = cx.db.begin_write().await?;
        forget_star(&tx, &id).await?;
        tx.commit().await?;
    }
    for id in known.iter().filter_map(|key| key.strip_prefix(STATE)) {
        if !chosen.contains_key(id) {
            let server_id = match domains.get(id) {
                Some((row, _)) => server_of(cx, row).await?,
                None => None,
            };
            throw_away(engine, id, server_id.as_deref()).await?;
        }
    }

    let mut by_team: HashMap<String, Vec<(domains::Model, StarAccount)>> = HashMap::new();
    for (id, one) in chosen {
        let Some((row, team)) = domains.get(&id) else { continue };
        // Nothing before the name is known to be the team's, and nothing that nobody would use.
        if row.status == ACTIVE && row.certificate_id.is_none() {
            by_team.entry(team.clone()).or_default().push((row.clone(), one));
        }
    }
    let work = by_team.into_iter().map(async |(team, stars)| {
        let start = Instant::now();
        for (row, one) in stars {
            if start.elapsed() > FOR_ONE_TEAM {
                break;
            }
            if let Err(error) = look_after_one(engine, &team, &row, &one).await {
                tracing::error!("the certificate of {}: {error}", row.host);
            }
        }
    });
    let work: Vec<_> = work.collect();
    stream::iter(work).buffer_unordered(TEAMS_AT_ONCE).collect::<Vec<()>>().await;
    Ok(())
}

async fn look_after_one(
    engine: &Engine,
    team: &str,
    row: &domains::Model,
    chosen: &StarAccount,
) -> Result<()> {
    let cx = &engine.cx;
    let (Some(base), Some(server_id)) = (star_of(&row.host), server_of(cx, row).await?) else {
        return Ok(());
    };
    if engine.config.tls_internal {
        return Ok(());
    }
    let accounts = connections::Entity::find_by_id(&chosen.account.connection_id)
        .filter(connections::Column::TeamId.eq(team))
        .all(cx.db.read())
        .await?;
    let state = star_states(cx.db.read(), [&*row.id]).await?.remove(&row.id).unwrap_or_default();
    let mut kept = load(cx, &format!("{STATE}{}", row.id)).await?;
    let mut shared = load(cx, &format!("{ACME}{team}")).await?;
    kept.account.clone_from(&shared.account);
    kept.directory.clone_from(&shared.directory);
    let done = look_after(engine, base, &accounts, state, kept, Some(&server_id)).await;
    let kept = load(cx, &format!("{STATE}{}", row.id)).await?;
    if kept.account.is_some() && kept.account != shared.account {
        shared.account = kept.account;
        shared.directory = kept.directory;
        save(cx, &Wildcard::default(), &shared).await?;
    }
    done
}

/// Where its app runs, if visitors reach it.
async fn server_of(cx: &Cx, row: &domains::Model) -> Result<Option<String>> {
    let service = services::Entity::find_by_id(&row.service_id)
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::LiveDeployId.is_not_null())
        .one(cx.db.read())
        .await?;
    Ok(service.map(|service| service.server_id))
}

/// Nobody chose it any more. The key goes at once, and DNS records that are left are tried for a
/// while.
async fn throw_away(engine: &Engine, id: &str, server_id: Option<&str>) -> Result<()> {
    let (cx, now) = (&engine.cx, engine.cx.clock.now_ms());
    let mut state = star_states(cx.db.read(), [id]).await?.remove(id).unwrap_or_default();
    let mut kept = load(cx, &format!("{STATE}{id}")).await?;
    if kept.certificate.take().is_some() {
        state = Wildcard::default();
        save(cx, &state, &kept).await?;
        if let Some(server_id) = server_id {
            engine.apply_routes(server_id).await?;
        }
    }
    // Without records that are left, nothing holds up somebody who chooses it again.
    if !kept.challenges.is_empty() && state.next_try_at > now {
        return Ok(());
    }
    let ids = kept.challenges.iter().map(|one| one.connection_id.clone()).collect::<Vec<_>>();
    let accounts = connections::Entity::find().filter(connections::Column::Id.is_in(ids));
    let accounts = accounts.all(cx.db.read()).await?;
    clean_up(cx, &accounts, &state, &mut kept).await?;
    state.failed += 1;
    if !kept.challenges.is_empty() && state.failed < MOST_REMOVALS {
        state.next_try_at = now + pause(state.failed);
        return save(cx, &state, &kept).await;
    }
    let tx = cx.db.begin_write().await?;
    let row =
        settings::Entity::delete_many().filter(settings::Column::Key.eq(format!("{STATE}{id}")));
    row.exec(&*tx).await?;
    tx.commit().await
}

/// Those for these domains that are still good, each with its team.
pub(crate) async fn certificates(
    engine: &Engine,
    rows: &[domains::Model],
) -> Result<Vec<(String, Certificate)>> {
    let (cx, now) = (&engine.cx, engine.cx.clock.now_ms());
    let stars: Vec<_> = rows
        .iter()
        .filter(|row| row.certificate_id.is_none())
        .filter_map(|row| Some((row, star_of(&row.host)?)))
        .collect();
    if stars.is_empty() || engine.config.tls_internal {
        return Ok(Vec::new());
    }
    let chosen = star_accounts(cx.db.read()).await?;
    let mut all = Vec::new();
    for (row, base) in stars {
        let Some(one) = chosen.get(&row.id) else { continue };
        let kept: Kept = load(cx, &format!("{STATE}{}", row.id)).await?;
        let Some(made) = kept.certificate.filter(|made| made.is_good(base, now)) else { continue };
        match facts(&made.chain) {
            Ok(facts) => {
                let id = format!("{ID}{}", row.id);
                let new = Certificate { id, chain: made.chain, key: made.key, facts };
                all.push((one.team_id.clone(), new));
            }
            Err(error) => {
                tracing::error!("the certificate of {} cannot be used: {error}", row.host);
            }
        }
    }
    Ok(all)
}
