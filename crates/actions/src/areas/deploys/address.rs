//! The own address of each deploy, `<app>-<url_id>.<apps domain>`.
//!
//! Versions that are not live sleep. Whoever opens the address of one wakes it up.

use std::collections::{HashMap, HashSet};

use podnest_core::{Config, Error, Result};
use podnest_db::{
    Db,
    entities::{deploys, environments, jobs, projects, services},
    kinds::{DeployState, JobState, ServiceKind},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde_json::json;

use super::switch_group;
use crate::{
    Cx, LOCAL_SERVER,
    areas::{
        backups::{is_going_back, is_held_back},
        domains::wildcard,
        services::{Found, Reach},
        site_rules,
    },
};

/// The name of the job's handler in `engine`.
pub const WAKE: &str = "wake";
/// A version that did not start is not tried again before this, however many people ask.
const TRY_AGAIN_MS: i64 = 60_000;
/// Jobs that visitors caused and that are due on one server, for all teams together.
const MOST_WAKES: usize = 20;
/// The same for one team. Fewer than run at once, so that apps of one team that hang never keep those
/// of others asleep.
const MOST_WAKES_OF_A_TEAM: usize = 3;

/// Says which deploys have an address now.
pub struct Addresses {
    domain: Option<String>,
    /// The services whose rules keep visitors out.
    closed: HashSet<String>,
}

impl Addresses {
    /// `services` are the IDs of those that `of` is asked about.
    pub async fn load(
        db: &impl ConnectionTrait,
        config: &Config,
        now_ms: i64,
        services: impl IntoIterator<Item = &str>,
    ) -> Result<Self> {
        let mut closed = HashSet::new();
        if !has_wildcard(db, config, now_ms).await? {
            return Ok(Self { domain: None, closed });
        }
        for id in services.into_iter().collect::<HashSet<_>>() {
            if keeps_out(db, id).await? {
                closed.insert(id.to_owned());
            }
        }
        // The host of a request is in lower case.
        Ok(Self { domain: config.apps_domain.as_ref().map(|name| name.to_lowercase()), closed })
    }

    /// The domain below which the deploys on this server have their addresses.
    pub fn domain(&self, server_id: &str) -> Option<&str> {
        // Another server's Caddy cannot ask `web` about them yet.
        self.domain.as_deref().filter(|_| server_id == LOCAL_SERVER)
    }

    /// The address, while the deploy can be opened there.
    pub fn of(&self, service: &services::Model, deploy: &deploys::Model) -> Option<String> {
        let open = service.kind == ServiceKind::App
            && can_open(deploy)
            && Reach::lets_visitors_in(service, deploy)
            && !self.closed.contains(&service.id);
        let domain = self.domain(&service.server_id).filter(|_| open)?;
        Some(format!("{}-{}.{domain}", service.slug, deploy.url_id))
    }

    /// The deploy at an address, whatever its state. `None` if there is none, or it is in the bin.
    pub async fn find(
        &self,
        db: &impl ConnectionTrait,
        host: &str,
    ) -> Result<Option<(Found, deploys::Model)>> {
        let Some(domain) = &self.domain else { return Ok(None) };
        let name = host.strip_suffix(domain.as_str()).and_then(|name| name.strip_suffix('.'));
        let Some((slug, url_id)) = name.and_then(|name| name.rsplit_once('-')) else {
            return Ok(None);
        };
        let row = deploys::Entity::find().filter(deploys::Column::UrlId.eq(url_id)).one(db).await?;
        let Some(row) = row else { return Ok(None) };
        let found = match Found::find_active(db, &row.service_id).await {
            Ok(found) => found,
            Err(Error::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(error),
        };
        // The others are made of several containers, and have no version that could run beside.
        let here = found.service.slug == slug
            && found.service.kind == ServiceKind::App
            && Reach::lets_visitors_in(&found.service, &row)
            && self.domain(&found.service.server_id).is_some()
            && !keeps_out(db, &found.service.id).await?;
        Ok(here.then_some((found, row)))
    }
}

/// Whether the app has rules that keep visitors out. Caddy follows them at the app's own addresses,
/// but not here, where it does not know the app. So its deploys have no address meanwhile.
async fn keeps_out(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    if must_sleep(db, service_id).await? {
        return Ok(true);
    }
    let rules = site_rules::read(db, service_id).await?;
    Ok(rules.maintenance
        || site_rules::login_of(db, service_id).await?.is_some()
        || !rules.allow_ips.is_empty()
        || !rules.block_ips.is_empty())
}

/// Whether the old versions of an app may not start for visitors, because it goes back together with
/// its database, or did and nobody resumed deploys yet. Another version would write to the database,
/// and could change its structure again.
pub async fn must_sleep(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    if is_going_back(db, service_id).await? {
        return Ok(true);
    }
    match services::Entity::find_by_id(service_id).one(db).await? {
        Some(service) => is_held_back(db, &service).await,
        None => Ok(false),
    }
}

/// Whether one certificate covers all addresses below the apps domain. Without it, single deploys
/// have no address: each would need a certificate of its own, which are few and public.
/// `engine` notes when it is gone, but it may be off, so the time counts too.
async fn has_wildcard(db: &impl ConnectionTrait, config: &Config, now_ms: i64) -> Result<bool> {
    if config.tls_internal {
        return Ok(true);
    }
    let found = wildcard(db).await?;
    Ok(found.and_then(|found| found.expires_at).is_some_and(|end| end > now_ms))
}

/// Whether it can run again.
pub fn can_open(deploy: &deploys::Model) -> bool {
    deploy.state == DeployState::Ready && deploy.image.is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waking {
    /// It will answer soon.
    Soon,
    /// It could not start a moment ago.
    Failed,
}

/// Asks `engine` to start a version for a while. Wake `engine` afterwards. It changes nothing that a
/// person set up, and any visitor may cause it, so it is no action.
pub async fn wake(cx: &Cx, service: &services::Model, deploy_id: &str) -> Result<Waking> {
    // Everyone who waits asks again and again, so the first look takes no lock.
    if let Some(known) = known(cx, cx.db.read(), service, deploy_id).await? {
        return Ok(known);
    }
    // Whoever waits asks again in a moment.
    if !may_wake(cx, cx.db.read(), service).await? {
        return Ok(Waking::Soon);
    }
    let tx = Db::begin_write(&cx.db).await?;
    if let Some(known) = known(cx, &*tx, service, deploy_id).await? {
        return Ok(known);
    }
    if !may_wake(cx, &*tx, service).await? {
        return Ok(Waking::Soon);
    }
    let job = NewJob {
        kind: JobKind::Wake,
        payload: json!({ "handler": WAKE, "deploy_id": deploy_id }),
        server_id: service.server_id.clone(),
        // In line with the switches, so that it is not stopped while it starts.
        group_key: Some(switch_group(&service.id)),
        run_at_ms: cx.clock.now_ms(),
    };
    enqueue(&tx, job).await?;
    tx.commit().await?;
    Ok(Waking::Soon)
}

/// Whether there is room for one more job that a visitor causes. Ask it before the lock too, because
/// everyone who waits asks again and again.
pub async fn may_wake(
    cx: &Cx,
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<bool> {
    let due = jobs::Entity::find()
        .filter(jobs::Column::Kind.eq(JobKind::Wake))
        .filter(jobs::Column::ServerId.eq(&service.server_id))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        // One for later waits for a backup, for example, and takes nobody's place.
        .filter(jobs::Column::RunAt.lte(cx.clock.now_ms()))
        .all(db)
        .await?;
    if due.len() >= MOST_WAKES {
        return Ok(false);
    }
    let group = switch_group("");
    let ids: Vec<&str> =
        due.iter().filter_map(|job| job.group_key.as_deref()?.strip_prefix(&*group)).collect();
    if ids.is_empty() {
        return Ok(true);
    }
    let of_these =
        services::Entity::find().filter(services::Column::Id.is_in(ids.clone())).all(db).await?;
    let mut places: Vec<&str> = of_these.iter().map(|one| &*one.environment_id).collect();
    places.push(&service.environment_id);
    let environments =
        environments::Entity::find().filter(environments::Column::Id.is_in(places)).all(db).await?;
    let project_of: HashMap<&str, &str> =
        environments.iter().map(|one| (&*one.id, &*one.project_id)).collect();
    let projects = projects::Entity::find()
        .filter(projects::Column::Id.is_in(project_of.values().copied()))
        .all(db)
        .await?;
    let team_of = |one: &services::Model| {
        let project = project_of.get(&*one.environment_id)?;
        projects.iter().find(|row| row.id == *project).map(|row| &*row.team_id)
    };
    let Some(team) = team_of(service) else { return Ok(false) };
    // Every job counts, also several old versions of one app.
    let is_theirs =
        |id: &&&str| of_these.iter().any(|one| one.id == **id && team_of(one) == Some(team));
    let theirs = ids.iter().filter(is_theirs).count();
    Ok(theirs < MOST_WAKES_OF_A_TEAM)
}

/// What the last try says, if it says something.
async fn known(
    cx: &Cx,
    db: &impl ConnectionTrait,
    service: &services::Model,
    deploy_id: &str,
) -> Result<Option<Waking>> {
    let since = cx.clock.now_ms() - TRY_AGAIN_MS;
    let last = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(&service.id)))
        .filter(
            Condition::any()
                .add(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
                .add(jobs::Column::FinishedAt.gt(since)),
        )
        .order_by_desc(jobs::Column::Id)
        .all(db)
        .await?
        .into_iter()
        .find(|job| job.payload.0["handler"] == WAKE && job.payload.0["deploy_id"] == deploy_id);
    Ok(last.and_then(|job| match job.state {
        JobState::Waiting | JobState::Running => Some(Waking::Soon),
        JobState::Failed => Some(Waking::Failed),
        _ => None,
    }))
}
