//! Versions of apps that hold env vars of the old team.
//!
//! A version keeps the env vars that it was built with. Whoever may use a running one can read them
//! in its terminal, and an earlier one runs again when somebody goes back to it.

use std::{
    collections::{BTreeMap, HashSet},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
};

use podnest_core::{Result, Secret};
use podnest_db::{
    WriteTx,
    entities::{build_logs, deploys, env_vars, environments, services},
    kinds::{DeployState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        QueryOrder, QuerySelect, sea_query::Expr,
    },
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::found::{Found, InUse, only_there, services_of};
use crate::{
    Cx,
    areas::{
        compose::{Project, StackSettings},
        deploys::open_env,
        env_vars::open,
    },
};

/// So many versions are in memory at once. Each can hold a Compose file of some megabytes.
const PAGE: u64 = 10;

/// What the project itself has for one of its services.
struct Own {
    values: HashSet<String>,
    databases: HashSet<String>,
}

impl Own {
    async fn of(
        cx: &Cx,
        db: &impl ConnectionTrait,
        project_id: &str,
        service: &services::Model,
    ) -> Result<Self> {
        let scopes = [project_id, &service.environment_id, &service.id];
        let rows = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeId.is_in(scopes))
            .filter(env_vars::Column::ConnectionId.is_null());
        let mut values = HashSet::from([String::new()]);
        for row in rows.all(db).await? {
            values.extend(open(cx, &row)?.map(|value| value.expose().to_owned()));
        }
        let services = services_of(db, project_id).await?;
        Ok(Self { values, databases: services.into_iter().map(|one| one.id).collect() })
    }

    /// The names of the env vars in a version whose value the project does not have itself. Closed
    /// by default: a value that nobody can place, such as a shared one that was changed since,
    /// counts as one of the old team.
    fn not_in(&self, cx: &Cx, version: &deploys::Model) -> Result<Vec<String>> {
        let outside = open_env(cx, version)?.into_iter().filter(|(_, value)| {
            match &value.database {
                // The address or password of a database that comes along.
                Some(from) => !self.databases.contains(&from.database_id),
                // Each name that one uses stands in the same version, and is looked at by itself.
                None => value.store.is_some() || !self.values.contains(value.typed().expose()),
            }
        });
        Ok(outside.map(|(name, _)| name).collect())
    }
}

/// The versions of a service that somebody can go back to, a few at a time.
async fn pages(
    db: &impl ConnectionTrait,
    service_id: &str,
    after: Option<&deploys::Model>,
) -> Result<Vec<deploys::Model>> {
    let all = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::EnvSealed.is_not_null())
        .filter(deploys::Column::Number.gt(after.map_or(i64::MIN, |one| one.number)));
    Ok(all.order_by_asc(deploys::Column::Number).limit(PAGE).all(db).await?)
}

/// What only the team of the install was allowed, in what runs and in what somebody could go back
/// to.
pub(super) async fn blockers(db: &impl ConnectionTrait, found: &Found) -> Result<Vec<String>> {
    let mut all = Vec::new();
    for service in &found.services {
        let mut last = None;
        loop {
            let page = pages(db, &service.id, last.as_ref()).await?;
            for version in &page {
                all.extend(only_there(&service.name, &version.settings.0));
            }
            all.sort();
            all.dedup();
            last = page.into_iter().last();
            if last.is_none() {
                break;
            }
        }
    }
    Ok(all)
}

/// Versions of one-click services never get the shared env vars of their team.
fn can_hold(service: &services::Model) -> bool {
    service.kind != ServiceKind::Template
}

/// What stops the move and takes a key to see, as sentences. They name env vars and never their
/// values.
pub(super) async fn problems(
    cx: &Cx,
    db: &impl ConnectionTrait,
    found: &Found,
) -> Result<Vec<String>> {
    let mut problems = folders(cx, db, found).await?;
    for InUse { service, environment } in &found.services_in_use() {
        let Some(live) = service.live_deploy_id.as_ref().filter(|_| can_hold(service)) else {
            continue;
        };
        let Some(live) = deploys::Entity::find_by_id(live).one(db).await? else { continue };
        let own = Own::of(cx, db, &environment.project_id, service).await?;
        let names = own.not_in(cx, &live)?;
        if !names.is_empty() {
            problems.push(format!(
                "\"{}\" runs with values that are not the project's own: {}. Give the project its \
                 own values for them, and deploy again.",
                service.name,
                names.join(", "),
            ));
        }
    }
    Ok(problems)
}

/// More than this many hashes, of 32 bytes each, are not kept.
const MOST_KNOWN: usize = 10_000;

/// The hashes of versions whose Compose files were read and use no folder of the server. A large one
/// takes long to read. So a look at the list reads them, and the move, which keeps everybody else
/// from changing anything, does not have to do it again. The files are sealed, so a hash says nothing
/// about them.
fn free_of_folders() -> MutexGuard<'static, HashSet<[u8; 32]>> {
    static KNOWN: LazyLock<Mutex<HashSet<[u8; 32]>>> = LazyLock::new(Mutex::default);
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Folders of the server in the files of Compose projects. The settings only say which ones were
/// allowed, and nobody asks again when an earlier version comes back.
async fn folders(cx: &Cx, db: &impl ConnectionTrait, found: &Found) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    for service in found.services.iter().filter(|one| one.kind == ServiceKind::Compose) {
        problems.extend(folders_in(cx, service, &service.settings.0, BTreeMap::new(), false)?);
        let mut last = None;
        loop {
            let page = pages(db, &service.id, last.as_ref()).await?;
            for version in &page {
                let can_run = version.state == DeployState::Ready;
                // An env var can decide whether something is a folder of the server, and each
                // version has its own.
                let same = Sha256::new_with_prefix(version.settings.0.to_string());
                let same = same.chain_update(&version.id).chain_update([u8::from(can_run)]);
                let same = same.finalize().into();
                if free_of_folders().contains(&same) {
                    continue;
                }
                let env = open_env(cx, version)?.into_iter().map(|(name, one)| (name, one.value));
                match folders_in(cx, service, &version.settings.0, env.collect(), can_run)? {
                    Some(problem) => problems.push(problem),
                    None => {
                        let mut known = free_of_folders();
                        if known.len() >= MOST_KNOWN {
                            known.clear();
                        }
                        known.insert(same);
                    }
                }
            }
            last = page.into_iter().last();
            if last.is_none() {
                break;
            }
        }
    }
    problems.sort();
    problems.dedup();
    Ok(problems)
}

fn folders_in(
    cx: &Cx,
    service: &services::Model,
    settings: &Value,
    own: BTreeMap<String, Secret>,
    can_run: bool,
) -> Result<Option<String>> {
    let settings = StackSettings::read(settings)?;
    let content = settings.open(cx, &service.id)?;
    // It comes from Git, and no deploy has read it yet.
    if content.compose.expose().is_empty() {
        return Ok(None);
    }
    // The same values that `engine` fills in.
    let file = content.files.get(".env");
    let env = file.map(|text| settings.read_env_file(text.expose(), &own)).transpose()?;
    let mut env = env.unwrap_or_default();
    env.extend(own);
    let get = |name: &str| env.get(name).map(|value| value.expose().to_owned());
    let name = &service.name;
    Ok(match Project::read(content.compose.expose(), &get) {
        Ok(project) if project.server_folders().is_empty() => None,
        Ok(_) => Some(format!(
            "The Compose file of \"{name}\" uses a folder of the server, or did in an earlier \
             version. Only the team that runs Podnest may do that."
        )),
        Err(error) if can_run => Some(format!(
            "The Compose file of a version of \"{name}\" cannot be read. {}",
            error.public_message()
        )),
        // It never ran, and the next deploy fails the same way.
        Err(_) => None,
    })
}

/// The IDs of all versions that nobody may go back to after the move, oldest first. Those that run are not
/// among them. For something in the bin its last version is, because it would run after a restore.
///
/// Also for `engine`, which removes them.
pub async fn to_remove(
    cx: &Cx,
    db: &impl ConnectionTrait,
    project_id: &str,
) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for service in services_of(db, project_id).await?.iter().filter(|one| can_hold(one)) {
        let own = Own::of(cx, db, project_id, service).await?;
        let runs = running(db, service).await?;
        let mut last = None;
        loop {
            let page = pages(db, &service.id, last.as_ref()).await?;
            last = page.last().cloned();
            for version in page {
                if runs != Some(&version.id) && !own.not_in(cx, &version)?.is_empty() {
                    found.push(version.id);
                }
            }
            if last.is_none() {
                break;
            }
        }
    }
    Ok(found)
}

/// The version that visitors see now. What is in the bin has none.
async fn running<'a>(
    db: &impl ConnectionTrait,
    service: &'a services::Model,
) -> Result<Option<&'a String>> {
    let environment = environments::Entity::find_by_id(&service.environment_id).one(db).await?;
    let active =
        service.deleted_at.is_none() && environment.is_some_and(|one| one.deleted_at.is_none());
    Ok(service.live_deploy_id.as_ref().filter(|_| active))
}

/// The same for one version, as it is now. `None` if it stays.
pub async fn is_to_remove(
    cx: &Cx,
    db: &impl ConnectionTrait,
    deploy_id: &str,
) -> Result<Option<deploys::Model>> {
    let version = deploys::Entity::find_by_id(deploy_id).one(db).await?;
    let Some(version) = version.filter(|one| one.env_sealed.is_some()) else { return Ok(None) };
    let service = services::Entity::find_by_id(&version.service_id).one(db).await?;
    let Some(service) = service.filter(can_hold) else { return Ok(None) };
    let environment = environments::Entity::find_by_id(&service.environment_id).one(db).await?;
    let Some(environment) = environment else { return Ok(None) };
    if running(db, &service).await? == Some(&version.id) {
        return Ok(None);
    }
    let own = Own::of(cx, db, &environment.project_id, &service).await?;
    Ok((!own.not_in(cx, &version)?.is_empty()).then_some(version))
}

/// Only for `engine`, after the container and the image are gone. Nobody can go back to it then, and
/// its env vars are deleted.
pub async fn forget(tx: &WriteTx, deploy_id: &str) -> Result<()> {
    deploys::ActiveModel {
        id: Set(deploy_id.to_owned()),
        state: Set(DeployState::Canceled),
        reason: Set(Some(
            "It was removed before the project moved to another team, because it held env vars of \
             the old team."
                .to_owned(),
        )),
        image: Set(None),
        env_sealed: Set(None),
        ..Default::default()
    }
    .update(&**tx)
    .await?;
    // Only what is marked as secret was hidden in it.
    build_logs::Entity::delete_many()
        .filter(build_logs::Column::DeployId.eq(deploy_id))
        .exec(&**tx)
        .await?;
    // Only something in the bin can still name it.
    services::Entity::update_many()
        .col_expr(services::Column::LiveDeployId, Expr::value(None::<String>))
        .filter(services::Column::LiveDeployId.eq(deploy_id))
        .exec(&**tx)
        .await?;
    Ok(())
}
