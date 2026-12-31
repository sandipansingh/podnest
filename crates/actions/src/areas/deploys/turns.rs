//! Whose turn it is on a server. A server builds only so many apps at once. A deploy that only waits
//! for its app to answer gives its place to the next one, but one team can have only a few of those.

use std::collections::{HashMap, HashSet};

use podnest_core::Result;
use podnest_db::{
    entities::{deploys, environments, jobs, projects, servers, services},
    kinds::{DeployState, JobState},
    queue::{Beside, JobKind},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};

use super::deploy_group;

/// How many deploys of one team may wait for their apps on one server before its next ones wait too.
pub const CHECKS_OF_TEAM: usize = 3;
/// How many deploys that wait for their apps give their places away on one server.
const CHECKS_OF_SERVER: usize = 10;
/// A deploy gets its turn within seconds. One that waits longer waits for something.
const SOON_MS: i64 = 10_000;

/// What a deploy waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitsFor {
    /// An earlier deploy of the same app, by its number.
    Earlier(i64),
    /// One of these deploys has to make room. They can belong to other teams, so check who asks.
    Room(Vec<deploys::Model>),
    /// Nothing else runs there, so the server or Podnest itself is not ready.
    Server,
}

/// The open jobs of deploys, those that come first at the start.
async fn open(db: &impl ConnectionTrait, server_id: Option<&str>) -> Result<Vec<jobs::Model>> {
    let mut open = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Deploy))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    if let Some(id) = server_id {
        open = open.filter(jobs::Column::ServerId.eq(id));
    }
    let open = open.order_by_asc(jobs::Column::RunAt).order_by_asc(jobs::Column::Id);
    Ok(open.all(db).await?)
}

fn deploy_of(job: &jobs::Model) -> Option<&str> {
    job.payload.0["deploy_id"].as_str()
}

/// The team of each service.
async fn teams<'a>(
    db: &impl ConnectionTrait,
    services: impl Iterator<Item = &'a str>,
) -> Result<HashMap<String, String>> {
    let ids: HashSet<&str> = services.collect();
    let services = services::Entity::find().filter(services::Column::Id.is_in(ids)).all(db).await?;
    let ids: HashSet<&str> = services.iter().map(|row| &*row.environment_id).collect();
    let rows = environments::Entity::find().filter(environments::Column::Id.is_in(ids));
    let environments = rows.all(db).await?;
    let ids: HashSet<&str> = environments.iter().map(|row| &*row.project_id).collect();
    let rows = projects::Entity::find().filter(projects::Column::Id.is_in(ids)).all(db).await?;
    let projects: HashMap<String, String> =
        rows.into_iter().map(|row| (row.id, row.team_id)).collect();
    let teams: HashMap<String, String> = environments
        .into_iter()
        .filter_map(|row| Some((row.id, projects.get(&row.project_id)?.clone())))
        .collect();
    let team = |row: services::Model| Some((row.id, teams.get(&row.environment_id)?.clone()));
    Ok(services.into_iter().filter_map(team).collect())
}

/// The service in the name of a group.
fn service_of(job: &jobs::Model) -> Option<&str> {
    job.group_key.as_deref()?.strip_prefix("deploy:")
}

/// The teams that have as many deploys in `checking` as they may.
fn full<'a>(
    teams: &'a HashMap<String, String>,
    checking: impl Iterator<Item = &'a jobs::Model>,
) -> HashSet<&'a String> {
    let mut counts: HashMap<&String, usize> = HashMap::new();
    for team in checking.filter_map(|job| teams.get(service_of(job)?)) {
        *counts.entry(team).or_default() += 1;
    }
    counts.into_iter().filter(|(_, count)| *count >= CHECKS_OF_TEAM).map(|(team, _)| team).collect()
}

/// What the queue of a server looks past. `checking` are the deploys that only wait for their apps.
pub async fn beside(
    db: &impl ConnectionTrait,
    server_id: &str,
    checking: &HashSet<String>,
) -> Result<Beside> {
    if checking.is_empty() {
        return Ok(Beside::default());
    }
    let open = open(db, Some(server_id)).await?;
    let is_checking = |job: &&jobs::Model| {
        job.state == JobState::Running && deploy_of(job).is_some_and(|id| checking.contains(id))
    };
    let not_counted = open.iter().filter(is_checking).map(|job| job.id.clone());
    let not_counted = not_counted.take(CHECKS_OF_SERVER).collect();
    let mut held_groups = vec![];
    if open.iter().filter(is_checking).count() >= CHECKS_OF_TEAM {
        let teams = teams(db, open.iter().filter_map(service_of)).await?;
        let full = full(&teams, open.iter().filter(is_checking));
        let held = |job: &&jobs::Model| {
            let team = service_of(job).and_then(|id| teams.get(id));
            job.state == JobState::Waiting && team.is_some_and(|team| full.contains(team))
        };
        held_groups = open.iter().filter(held).filter_map(|job| job.group_key.clone()).collect();
        held_groups.dedup();
    }
    Ok(Beside { not_counted, held_groups })
}

/// What these deploys wait for. One that waits for nothing, or for a time, is not in it.
pub async fn waits(
    db: &impl ConnectionTrait,
    now_ms: i64,
    rows: &[deploys::Model],
) -> Result<HashMap<String, WaitsFor>> {
    let mut waits = HashMap::new();
    let queued: Vec<_> = rows.iter().filter(|row| row.state == DeployState::Queued).collect();
    if queued.is_empty() {
        return Ok(waits);
    }
    // One that is not due yet holds up nobody.
    let mut open = open(db, None).await?;
    open.retain(|job| job.state == JobState::Running || job.run_at <= now_ms);
    let ids: Vec<&str> = open.iter().filter_map(deploy_of).collect();
    let deploys = deploys::Entity::find().filter(deploys::Column::Id.is_in(ids)).all(db).await?;
    let deploys: HashMap<&str, _> = deploys.iter().map(|row| (&*row.id, row)).collect();
    let deploy = |job: &jobs::Model| deploys.get(deploy_of(job)?).copied();
    let is_checking = |job: &&jobs::Model| {
        job.state == JobState::Running
            && deploy(job).is_some_and(|row| row.state == DeployState::Checking)
    };
    let teams = teams(db, open.iter().filter_map(service_of)).await?;
    let servers = servers::Entity::find().all(db).await?;
    for row in queued {
        let mine =
            |job: &&jobs::Model| job.state == JobState::Waiting && deploy_of(job) == Some(&*row.id);
        let Some(at) = open.iter().position(|job| mine(&job)) else { continue };
        let job = &open[at];
        let group = deploy_group(&row.service_id);
        let first = |(place, other): &(usize, &jobs::Model)| {
            other.group_key.as_ref() == Some(&group)
                && (other.state == JobState::Running || *place < at)
        };
        // The running one first: it is the next that ends.
        let earlier = open.iter().enumerate().filter(first);
        let earlier = earlier.min_by_key(|(place, job)| (job.state != JobState::Running, *place));
        if let Some(number) = earlier.and_then(|(_, job)| Some(deploy(job)?.number)) {
            waits.insert(row.id.clone(), WaitsFor::Earlier(number));
            continue;
        }

        let here = |other: &&jobs::Model| {
            other.state == JobState::Running && other.server_id == job.server_id
        };
        let running = || open.iter().filter(here);
        let checking = || running().filter(is_checking);
        let building = running().filter(|job| !is_checking(job));
        let team = teams.get(&row.service_id);
        let full = team.is_some_and(|team| full(&teams, checking()).contains(team));
        let places = servers.iter().find(|server| server.id == job.server_id);
        let places = places.map_or(1, |server| server.builds_at_once.max(1) as usize);
        let of_team = |job: &&jobs::Model| service_of(job).is_some_and(|id| teams.get(id) == team);
        let blocks: Vec<_> = if full {
            checking().filter(of_team).collect()
        } else {
            let extra = checking().skip(CHECKS_OF_SERVER);
            let blocks: Vec<_> = building.chain(extra).collect();
            if blocks.len() < places && now_ms - job.run_at < SOON_MS {
                continue;
            }
            // Between two steps, one that checks can need its place back for a while.
            if blocks.is_empty() { running().collect() } else { blocks }
        };
        let blocks: Vec<_> = blocks.into_iter().filter_map(deploy).cloned().collect();
        let what = if blocks.is_empty() { WaitsFor::Server } else { WaitsFor::Room(blocks) };
        waits.insert(row.id.clone(), what);
    }
    Ok(waits)
}
