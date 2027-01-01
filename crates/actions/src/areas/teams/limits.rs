//! The most that a team, project, environment or service may use.
//!
//! The limit of a whole team is set by the owner of the install, so a team cannot raise its own.
//! The limits inside a team are set by that team's Owner.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{
        command_runs, cron_runs, crons, deploys, environments, jobs, limits, projects,
        service_servers, services, teams,
    },
    kinds::{JobState, ScopeType},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, IntoActiveModel,
        QueryFilter, QuerySelect, QueryTrait,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        backups::ways_back,
        commands, crons as scheduled,
        deploys::{ENDING, RUNNING, switch_group},
        env_vars::scope_target,
        environments::Place,
        services::{self as area, AppSettings},
    },
    instance_team, register_action,
};

use super::{given, team_target, undo_with};

/// Empty means no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amounts {
    /// 1000 is one processor core.
    pub cpu_milli: Option<i64>,
    pub memory_mb: Option<i64>,
    pub disk_mb: Option<i64>,
    pub services_max: Option<i64>,
}

impl Amounts {
    pub fn memory(memory_mb: i64) -> Self {
        Self { memory_mb: Some(memory_mb), ..Self::default() }
    }

    fn check(&self) -> Result<()> {
        if self.disk_mb.is_some() {
            // Saving it would look as if it worked.
            let message = "Limits for disk space are planned, but not built yet.";
            return Err(Error::invalid("disk_mb", message));
        }
        for (name, value, least) in [
            ("cpu_milli", self.cpu_milli, 1),
            ("memory_mb", self.memory_mb, 1),
            ("services_max", self.services_max, 0),
        ] {
            if value.is_some_and(|value| value < least) {
                return Err(Error::invalid(name, format!("It must be at least {least}.")));
            }
        }
        if *self == Self::default() {
            return Err(Error::invalid("", "Give at least one limit."));
        }
        Ok(())
    }
}

impl From<&limits::Model> for Amounts {
    fn from(row: &limits::Model) -> Self {
        Self {
            cpu_milli: row.cpu_milli,
            memory_mb: row.memory_mb,
            disk_mb: row.disk_mb,
            services_max: row.services_max,
        }
    }
}

/// Who decides about a limit. It is named after what it limits, so that a refusal says the same
/// whether or not that exists.
async fn target(tx: &WriteTx, scope_type: ScopeType, scope_id: &str) -> Result<Target> {
    let kind = match scope_type {
        ScopeType::Team => return Ok(team_target(instance_team(&**tx).await?, "team", scope_id)),
        ScopeType::Project => "project",
        ScopeType::Environment => "environment",
        ScopeType::Service => "service",
    };
    let target = scope_target(&**tx, scope_type, scope_id).await?;
    Ok(Target { kind, id: Some(scope_id.to_owned()), ..target })
}

async fn find(tx: &WriteTx, id: &str) -> Result<limits::Model> {
    let limit = limits::Entity::find_by_id(id).one(&**tx).await?;
    limit.ok_or_else(|| Error::not_found("limit"))
}

/// Like `target`, for a limit that exists. To someone from another team, it does not.
async fn target_of(tx: &WriteTx, id: &str) -> Result<Target> {
    let limit = find(tx, id).await?;
    let target = target(tx, limit.scope_type, &limit.scope_id).await?;
    Ok(Target { kind: "limit", id: Some(limit.id), ..target })
}

#[derive(Serialize, Deserialize)]
pub struct CreateLimit {
    id: String,
    pub scope_type: ScopeType,
    pub scope_id: String,
    pub amounts: Amounts,
}

impl CreateLimit {
    pub fn new(scope_type: ScopeType, scope_id: impl Into<String>, amounts: Amounts) -> Self {
        Self { id: new_id("lim"), scope_type, scope_id: scope_id.into(), amounts }
    }
}

register_action!(CreateLimit);

#[async_trait]
impl Action for CreateLimit {
    const NAME: &'static str = "limits.create";
    const PERMISSION: &'static str = "limits.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, self.scope_type, &self.scope_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.amounts.check()?;
        if self.scope_type == ScopeType::Team
            && teams::Entity::find_by_id(&self.scope_id).one(&**tx).await?.is_none()
        {
            return Err(Error::not_found("team"));
        }
        if of_scope(tx, self.scope_type, &self.scope_id).await?.is_some() {
            return Err(Error::conflict("There is already a limit here. Change that one instead."));
        }
        Ok(Change { after: json!(self.amounts), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        limits::Entity::insert(limits::ActiveModel {
            id: Set(self.id.clone()),
            scope_type: Set(self.scope_type),
            scope_id: Set(self.scope_id.clone()),
            cpu_milli: Set(self.amounts.cpu_milli),
            memory_mb: Set(self.amounts.memory_mb),
            disk_mb: Set(self.amounts.disk_mb),
            services_max: Set(self.amounts.services_max),
        })
        .exec_without_returning(&**tx)
        .await?;
        let args = json!({ "id": self.id });
        let expects = json!(self.amounts);
        let undo = Undo::Run { action: DeleteLimit::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Which amounts to change. `Some(None)` takes one away, and `None` leaves it.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewAmounts {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub cpu_milli: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub memory_mb: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub disk_mb: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub services_max: Option<Option<i64>>,
}

/// Changes some amounts. What runs already goes on; a lower limit counts for the next change.
#[derive(Serialize, Deserialize)]
pub struct ChangeLimit {
    pub id: String,
    pub amounts: NewAmounts,
}

impl ChangeLimit {
    fn changed(&self, old: Amounts) -> Amounts {
        let new = self.amounts;
        Amounts {
            cpu_milli: new.cpu_milli.unwrap_or(old.cpu_milli),
            memory_mb: new.memory_mb.unwrap_or(old.memory_mb),
            disk_mb: new.disk_mb.unwrap_or(old.disk_mb),
            services_max: new.services_max.unwrap_or(old.services_max),
        }
    }
}

register_action!(ChangeLimit);

#[async_trait]
impl Action for ChangeLimit {
    const NAME: &'static str = "limits.change";
    const PERMISSION: &'static str = "limits.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let old = Amounts::from(&find(tx, &self.id).await?);
        let new = self.changed(old);
        new.check()?;
        Ok(Change { before: json!(old), after: json!(new), warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let old = Amounts::from(&row);
        let new = self.changed(old);
        let mut row = row.into_active_model();
        row.cpu_milli = Set(new.cpu_milli);
        row.memory_mb = Set(new.memory_mb);
        row.disk_mb = Set(new.disk_mb);
        row.services_max = Set(new.services_max);
        row.update(&**tx).await?;
        let amounts = NewAmounts {
            cpu_milli: Some(old.cpu_milli),
            memory_mb: Some(old.memory_mb),
            disk_mb: Some(old.disk_mb),
            services_max: Some(old.services_max),
        };
        let undo = undo_with(Self::NAME, &Self { id: self.id.clone(), amounts }, json!(new))?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

#[derive(Serialize, Deserialize)]
pub struct DeleteLimit {
    pub id: String,
}

register_action!(DeleteLimit);

#[async_trait]
impl Action for DeleteLimit {
    const NAME: &'static str = "limits.delete";
    const PERMISSION: &'static str = "limits.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = json!(Amounts::from(&find(tx, &self.id).await?));
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = find(tx, &self.id).await?;
        limits::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let back = CreateLimit {
            id: old.id.clone(),
            scope_type: old.scope_type,
            scope_id: old.scope_id.clone(),
            amounts: Amounts::from(&old),
        };
        Ok((Ref { id: old.id }, undo_with(CreateLimit::NAME, &back, Value::Null)?))
    }
}

async fn of_scope(
    tx: &WriteTx,
    scope_type: ScopeType,
    scope_id: &str,
) -> Result<Option<limits::Model>> {
    let limit = limits::Entity::find()
        .filter(limits::Column::ScopeType.eq(scope_type))
        .filter(limits::Column::ScopeId.eq(scope_id));
    Ok(limit.one(&**tx).await?)
}

/// The memory in MB that a service may use, from its settings, and its processor limit if it has
/// one. All copies that a server can have together count. A Compose project saves the sum of its whole
/// file as `total_memory_mb` and `total_cpu_milli`, because its `memory_mb` is what each of its
/// services gets.
fn amounts(settings: &Value) -> (i64, Option<i64>) {
    if let Some(total) = settings["total_memory_mb"].as_i64() {
        return (total, settings["total_cpu_milli"].as_i64());
    }
    // Nothing of it runs in between, and each run of a job counts by itself.
    if area::only_jobs(settings) {
        return (0, Some(0));
    }
    times(amounts_of_one(settings), i64::from(area::most_copies(settings)))
}

/// Of one container of an app.
fn amounts_of_one(settings: &Value) -> (i64, Option<i64>) {
    let default = AppSettings::default().memory_mb as i64;
    (settings["memory_mb"].as_i64().unwrap_or(default), settings["cpu_milli"].as_i64())
}

fn times((memory, cpu): (i64, Option<i64>), times: i64) -> (i64, Option<i64>) {
    (memory.saturating_mul(times), cpu.map(|cpu| cpu.saturating_mul(times)))
}

/// Whether new settings let a service use more. Without its own processor limit it may take
/// everything.
pub fn grows(old: &Value, new: &Value) -> bool {
    let ((old_memory, old_cpu), (memory, cpu)) = (amounts(old), amounts(new));
    memory > old_memory || cpu.unwrap_or(i64::MAX) > old_cpu.unwrap_or(i64::MAX)
}

/// Fails if the services in this environment, its project or its team use more than they may.
///
/// Call it in `apply`, after saving a service that is new, came back from the bin, or got more
/// memory or processor. When it fails, the whole change is taken back. Do not call it when a
/// service gets smaller, so that people can always go below a limit that was lowered.
pub async fn hold(tx: &WriteTx, environment_id: &str, service_id: Option<&str>) -> Result<()> {
    hold_all(tx, environment_id, service_id, None, None).await
}

/// The same before an earlier version of a service runs again, which may be larger than the one
/// that runs now.
pub async fn hold_version(
    tx: &WriteTx,
    service: &services::Model,
    version: &deploys::Model,
) -> Result<()> {
    let live = match &service.live_deploy_id {
        Some(id) => deploys::Entity::find_by_id(id).one(&**tx).await?,
        None => None,
    };
    let now = live.map_or_else(|| service.settings.0.clone(), |live| live.settings.0);
    if !grows(&now, &version.settings.0) {
        return Ok(());
    }
    hold_all(tx, &service.environment_id, Some(&service.id), Some(version), None).await
}

/// Whether an old version of a service still fits in the limits while it finishes its work beside
/// the new one. All others that finish theirs now count too. The limit of one service is for the
/// app, so it does not.
pub async fn fits_beside(
    tx: &WriteTx,
    service: &services::Model,
    old: &deploys::Model,
) -> Result<bool> {
    match hold_all(tx, &service.environment_id, None, None, Some(old)).await {
        Ok(()) => Ok(true),
        Err(Error::Conflict { .. }) => Ok(false),
        Err(error) => Err(error),
    }
}

/// What each service was deployed with, for every version that runs or is about to: the live one,
/// those that are still built, and one that `engine` was asked to go to. By the ID of the service.
async fn versions(
    tx: &WriteTx,
    services: &[services::Model],
) -> Result<HashMap<String, Vec<Value>>> {
    let mut found: HashMap<String, Vec<Value>> = HashMap::new();
    // These jobs are in the group of the database.
    let ways_back = ways_back(&**tx).await?;
    // A database takes only so many values in one question.
    for some in services.chunks(500) {
        let open = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.is_in(some.iter().map(|one| switch_group(&one.id))))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
        let chosen: Vec<String> = open
            .all(&**tx)
            .await?
            .iter()
            .chain(&ways_back)
            .filter_map(|job| job.payload.0["deploy_id"].as_str().map(str::to_owned))
            .collect();
        let live = some.iter().filter_map(|one| one.live_deploy_id.clone());
        let ids: Vec<String> = live.chain(chosen).collect();
        let building = Condition::all()
            .add(deploys::Column::ServiceId.is_in(some.iter().map(|one| &one.id)))
            .add(deploys::Column::State.is_in(RUNNING));
        let rows = deploys::Entity::find()
            .filter(Condition::any().add(deploys::Column::Id.is_in(ids)).add(building));
        for row in rows.all(&**tx).await? {
            found.entry(row.service_id).or_default().push(row.settings.0);
        }
    }
    Ok(found)
}

/// How many copies of each service run on other servers, besides the one on its own.
async fn copies(tx: &WriteTx, services: &[services::Model]) -> Result<HashMap<String, i64>> {
    let mut found = HashMap::new();
    for some in services.chunks(500) {
        let rows = service_servers::Entity::find()
            .filter(service_servers::Column::ServiceId.is_in(some.iter().map(|one| &one.id)));
        for row in rows.all(&**tx).await? {
            *found.entry(row.service_id).or_default() += row.replicas;
        }
    }
    Ok(found)
}

/// How many commands of each service run in a copy of their own, or are about to.
async fn open_commands(tx: &WriteTx, services: &[services::Model]) -> Result<HashMap<String, i64>> {
    let mut found = HashMap::new();
    for some in services.chunks(500) {
        let rows = command_runs::Entity::find()
            .select_only()
            .column(command_runs::Column::ServiceId)
            .filter(command_runs::Column::ServiceId.is_in(some.iter().map(|one| &one.id)))
            .filter(command_runs::Column::State.is_in(commands::OPEN));
        for id in rows.into_tuple::<String>().all(&**tx).await? {
            *found.entry(id).or_default() += 1;
        }
    }
    Ok(found)
}

/// What the runs of scheduled jobs that have a container of their own may use, by the ID of the
/// service.
async fn open_jobs(
    tx: &WriteTx,
    services: &[services::Model],
) -> Result<HashMap<String, (i64, Option<i64>)>> {
    let runs = cron_runs::Entity::find()
        .select_only()
        .columns([
            cron_runs::Column::CronId,
            cron_runs::Column::MemoryMb,
            cron_runs::Column::CpuMilli,
        ])
        .filter(cron_runs::Column::State.is_in(scheduled::OPEN))
        .filter(cron_runs::Column::MemoryMb.is_not_null());
    let runs: Vec<(String, i64, Option<i64>)> = runs.into_tuple().all(&**tx).await?;
    let mut found = HashMap::new();
    if runs.is_empty() {
        return Ok(found);
    }
    let jobs = crons::Entity::find()
        .filter(crons::Column::Id.is_in(runs.iter().map(|(job, ..)| job)))
        .all(&**tx)
        .await?;
    let services: HashSet<&str> = services.iter().map(|one| &*one.id).collect();
    let jobs: HashMap<String, String> = jobs
        .into_iter()
        .filter_map(|job| Some((job.id, job.service_id?)))
        .filter(|(_, service)| services.contains(&**service))
        .collect();
    for (job, memory, cpu) in runs {
        let Some(service) = jobs.get(&job) else { continue };
        let sum = found.entry(service.clone()).or_insert((0, Some(0)));
        *sum = plus(*sum, (memory, cpu));
    }
    Ok(found)
}

fn plus(one: (i64, Option<i64>), other: (i64, Option<i64>)) -> (i64, Option<i64>) {
    let cpu = one.1.zip(other.1).map(|(one, other)| one.saturating_add(other));
    (one.0.saturating_add(other.0), cpu)
}

/// What the old versions were deployed with that finish their work now, and `old`. By the ID of the
/// service.
async fn ending(
    tx: &WriteTx,
    services: &[services::Model],
    old: &deploys::Model,
) -> Result<HashMap<String, Vec<Value>>> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.starts_with(ENDING))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    let mut ids: HashSet<String> = HashSet::from([old.id.clone()]);
    for job in open.all(&**tx).await? {
        ids.extend(job.payload.0["deploy_id"].as_str().map(str::to_owned));
    }
    let here: HashSet<&str> = services.iter().map(|service| &*service.id).collect();
    let mut found: HashMap<String, Vec<Value>> = HashMap::new();
    for some in ids.into_iter().collect::<Vec<_>>().chunks(500) {
        let rows = deploys::Entity::find().filter(deploys::Column::Id.is_in(some));
        for row in rows.all(&**tx).await? {
            if here.contains(&*row.service_id) {
                found.entry(row.service_id).or_default().push(row.settings.0);
            }
        }
    }
    Ok(found)
}

/// Without a processor limit, there is nothing larger.
fn larger(one: (i64, Option<i64>), other: (i64, Option<i64>)) -> (i64, Option<i64>) {
    (one.0.max(other.0), one.1.zip(other.1).map(|(one, other)| one.max(other)))
}

async fn hold_all(
    tx: &WriteTx,
    environment_id: &str,
    service_id: Option<&str>,
    version: Option<&deploys::Model>,
    old: Option<&deploys::Model>,
) -> Result<()> {
    let place = Place::find(&**tx, environment_id).await?;
    let mut scopes = vec![
        (ScopeType::Team, "team", place.project.team_id.as_str()),
        (ScopeType::Project, "project", &place.project.id),
        (ScopeType::Environment, "environment", environment_id),
    ];
    scopes.extend(service_id.map(|id| (ScopeType::Service, "service", id)));
    for (scope_type, word, scope_id) in scopes {
        let Some(limit) = of_scope(tx, scope_type, scope_id).await? else { continue };
        let services = services_of(tx, scope_type, scope_id).await?;
        let over = |most: String| {
            Err(Error::conflict(format!("The limit of this {word} is {most}. This needs more.")))
        };
        if let Some(most) = limit.services_max
            && services.len() as i64 > most
        {
            return over(format!("{most} services"));
        }
        // New settings only count from the next deploy on. A version keeps those it was started with,
        // also when they are changed while it is still built.
        let versions = versions(tx, &services).await?;
        let copies = copies(tx, &services).await?;
        // The limit of one service is for the app, and a command runs only for a while beside it.
        let (commands, jobs) = match scope_type {
            ScopeType::Service => Default::default(),
            _ => (open_commands(tx, &services).await?, open_jobs(tx, &services).await?),
        };
        let ending = match old {
            Some(old) => ending(tx, &services, old).await?,
            None => HashMap::new(),
        };
        let amounts = services.iter().map(|service| {
            let version = version.filter(|version| version.service_id == service.id);
            let runs = versions.get(&service.id).into_iter().flatten();
            let runs = runs.chain(version.map(|version| &version.settings.0));
            let runs = runs.chain([&service.settings.0]);
            let most =
                |of: fn(&Value) -> _| runs.clone().map(of).reduce(larger).unwrap_or_default();
            // Each server may use as much as the first one.
            let servers = copies.get(&service.id).map_or(1, |copies| copies.saturating_add(1));
            let old = ending.get(&service.id).into_iter().flatten();
            let mut sum = old.fold(times(most(amounts), servers), |sum, old| {
                plus(sum, times(amounts(old), servers))
            });
            if let Some(jobs) = jobs.get(&service.id) {
                sum = plus(sum, *jobs);
            }
            // A command gets as much as one container of the app.
            match commands.get(&service.id) {
                Some(commands) => plus(sum, times(most(amounts_of_one), *commands)),
                None => sum,
            }
        });
        if let Some(most) = limit.memory_mb {
            let used = amounts.clone().map(|(memory, _)| memory).fold(0, i64::saturating_add);
            if used > most {
                return over(format!("{most} MB of memory"));
            }
        }
        if let Some(most) = limit.cpu_milli {
            let used: Option<Vec<i64>> = amounts.map(|(_, cpu)| cpu).collect();
            let Some(used) = used else {
                return Err(Error::conflict(format!(
                    "This {word} has a processor limit, so each service in it needs its own \
                     cpu_milli, also the version of it that runs now."
                )));
            };
            if used.into_iter().fold(0, i64::saturating_add) > most {
                return over(format!("{most} thousandths of a processor core"));
            }
        }
    }
    Ok(())
}

/// Everything in the scope that is not in the bin.
async fn services_of(
    tx: &WriteTx,
    scope_type: ScopeType,
    scope_id: &str,
) -> Result<Vec<services::Model>> {
    let rows = services::Entity::find().filter(services::Column::DeletedAt.is_null());
    let environments = environments::Entity::find().select_only().column(environments::Column::Id);
    let rows = match scope_type {
        ScopeType::Service => rows.filter(services::Column::Id.eq(scope_id)),
        ScopeType::Environment => rows.filter(services::Column::EnvironmentId.eq(scope_id)),
        ScopeType::Project => {
            let inside = environments.filter(environments::Column::ProjectId.eq(scope_id));
            rows.filter(services::Column::EnvironmentId.in_subquery(inside.into_query()))
        }
        ScopeType::Team => {
            let projects = projects::Entity::find()
                .select_only()
                .column(projects::Column::Id)
                .filter(projects::Column::TeamId.eq(scope_id))
                .into_query();
            let inside = environments.filter(environments::Column::ProjectId.in_subquery(projects));
            rows.filter(services::Column::EnvironmentId.in_subquery(inside.into_query()))
        }
    };
    Ok(rows.all(&**tx).await?)
}
