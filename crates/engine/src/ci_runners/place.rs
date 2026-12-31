//! What a job's container needs on its server: a network and GitHub's program.

use podnest_actions::areas::ci_runners::{self, State};
use podnest_core::{Error, Result};
use podnest_db::{entities::environments, sea_orm::EntityTrait};

use super::{RUNNER, save};
use crate::{
    Engine,
    host::Host,
    network::{Reach, next_subnet},
};

/// What Podnest calls its copy, so that no app can take its place.
pub const IMAGE_NAME: &str = "podnest-ci-runner:latest";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// More ranges than this are never in use by others.
const MOST_TRIES: usize = 256;

pub async fn prepare(
    engine: &Engine,
    host: &dyn Host,
    id: &str,
    image: &str,
    state: &mut State,
) -> Result<()> {
    network(engine, host, id, state).await?;
    program(engine, host, image, state).await
}

/// Each setup has a network of its own, which reaches the internet and nothing private.
async fn network(engine: &Engine, host: &dyn Host, id: &str, state: &mut State) -> Result<()> {
    if let Some(subnet) = &state.subnet {
        return host.ensure_network(id, subnet).await;
    }
    let db = engine.cx.db.read();
    let environments = environments::Entity::find().all(db).await?;
    let mut taken: Vec<String> =
        environments.into_iter().filter_map(|environment| environment.network_subnet).collect();
    let others = ci_runners::states(db).await?;
    taken.extend(others.into_iter().filter_map(|(_, other)| other.subnet));
    for _ in 0..MOST_TRIES {
        let subnet = next_subnet(&taken, Reach::Internet)?;
        match host.ensure_network(id, &subnet).await {
            Err(Error::Conflict { .. }) => taken.push(subnet),
            Err(error) => return Err(error),
            Ok(()) => {
                state.subnet = Some(subnet);
                return save(engine, id, Some(state)).await;
            }
        }
    }
    Err(Error::conflict("This server has no free address range for the jobs' network."))
}

/// GitHub gives no jobs to a program that is more than 30 days behind, so the newest is fetched
/// once a day.
async fn program(engine: &Engine, host: &dyn Host, image: &str, state: &mut State) -> Result<()> {
    let old = host.image_id(IMAGE_NAME).await?;
    let now = engine.cx.clock.now_ms();
    let is_new = state.image_at.is_some_and(|at| now - at < DAY_MS);
    if old.is_some() {
        // Docker keeps the old one while a job uses it, and nobody would remove it later.
        let in_use = host.list().await?.iter().any(|one| one.labels.contains_key(RUNNER));
        if is_new || in_use {
            return Ok(());
        }
    }
    match host.take_image(image, None, IMAGE_NAME).await {
        Ok(_) => {}
        Err(error) if old.is_some() => {
            tracing::warn!("no newer program for GitHub's jobs: {error}");
            return Ok(());
        }
        Err(error) => return Err(error),
    }
    state.image_at = Some(now);
    if let Some(old) = old
        && host.image_id(IMAGE_NAME).await?.as_ref() != Some(&old)
    {
        host.remove_image(&old).await?;
    }
    Ok(())
}
