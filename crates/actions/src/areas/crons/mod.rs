//! Scheduled jobs: commands that run at fixed times in a service or on a server itself.
//!
//! An action only saves what should happen. `podnest_engine::crons` finds what is due, and does it.

mod schedule;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{cron_runs, crons, jobs, servers},
    kinds::{CronReason, CronState, JobState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryFilter, sea_query::Expr,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo, areas::services::Found, instance_team,
    register_action,
};

pub use schedule::Schedule;

/// The handler of the job in `engine`. Its payload holds the `run_id`.
pub const RUN: &str = "crons.run";
/// Whoever has it can do everything on a server. A role gets it from the first team only.
pub const ON_SERVER: &str = "servers.run";
/// The states of a run that has not ended.
pub const OPEN: [CronState; 2] = [CronState::Waiting, CronState::Running];

const KIND: &str = "scheduled job";
const LONGEST_COMMAND: usize = 10_000;
const DAY_MINUTES: i64 = 24 * 60;

/// What a person chooses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CronSpec {
    pub name: String,
    /// Five cron fields, read in `time_zone`.
    pub schedule: String,
    pub time_zone: String,
    /// Runs in `/bin/sh`.
    pub command: String,
    /// The service inside a Compose project. Others have none.
    pub part: Option<String>,
    /// Whether it may start while the last run still goes on.
    pub overlap: bool,
    /// Whether to run once, late, when its time passed while the server was off.
    pub run_if_missed: bool,
    pub limit_minutes: i64,
    pub enabled: bool,
}

impl CronSpec {
    pub fn new(
        name: impl Into<String>,
        schedule: impl Into<String>,
        command: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            schedule: schedule.into(),
            time_zone: "UTC".to_owned(),
            command: command.into(),
            part: None,
            overlap: false,
            run_if_missed: false,
            limit_minutes: 60,
            enabled: true,
        }
    }

    fn of(row: &crons::Model) -> Self {
        Self {
            name: row.name.clone(),
            schedule: row.schedule.clone(),
            time_zone: row.time_zone.clone(),
            command: row.command.clone(),
            part: row.part.clone(),
            overlap: row.overlap,
            run_if_missed: row.run_if_missed,
            limit_minutes: row.limit_minutes,
            enabled: row.enabled,
        }
    }

    /// The same without needless spaces, if everything is allowed.
    fn check(&self, owner: &Owner) -> Result<Self> {
        Schedule::parse(&self.schedule, &self.time_zone)?;
        let wrong = |field, message: &str| Err(Error::invalid(field, message));
        let command = self.command.trim();
        if command.is_empty() {
            return wrong("command", "The command is empty.");
        }
        if command.len() > LONGEST_COMMAND {
            return wrong("command", "The command is too long. Put it into a script and run that.");
        }
        if command.contains('\0') {
            return wrong("command", "The command has a zero byte, which Linux refuses.");
        }
        if !(1..=DAY_MINUTES).contains(&self.limit_minutes) {
            return wrong("limit_minutes", "Choose between 1 minute and 1440, which is a day.");
        }
        let part = self.part.as_deref().map(str::trim).filter(|part| !part.is_empty());
        match (owner.has_parts(), part) {
            (true, None) => {
                return wrong("part", "Choose the service of the project that runs the command.");
            }
            (false, Some(_)) => {
                return wrong("part", "Only Compose projects have several services.");
            }
            _ => {}
        }
        Ok(Self {
            name: clean_name(&self.name)?,
            command: command.to_owned(),
            part: part.map(str::to_owned),
            ..self.clone()
        })
    }

    /// When it is due next, if it is switched on.
    fn next(&self, now_ms: i64) -> Result<Option<i64>> {
        let schedule = Schedule::parse(&self.schedule, &self.time_zone)?;
        Ok(if self.enabled { schedule.after(now_ms) } else { None })
    }
}

/// Where a command runs.
pub enum Owner {
    Service(Box<Found>),
    Server { id: String, instance_team: String },
}

impl Owner {
    /// Refuses a service that is in the bin.
    pub async fn of(db: &impl ConnectionTrait, row: &crons::Model) -> Result<Self> {
        Self::find(db, row.service_id.as_deref(), row.server_id.as_deref()).await
    }

    pub async fn find(
        db: &impl ConnectionTrait,
        service_id: Option<&str>,
        server_id: Option<&str>,
    ) -> Result<Self> {
        match (service_id, server_id) {
            (Some(id), None) => Ok(Self::Service(Box::new(Found::find_active(db, id).await?))),
            (None, Some(id)) => {
                let server = servers::Entity::find_by_id(id).one(db).await?;
                let id = server.ok_or_else(|| Error::not_found("server"))?.id;
                Ok(Self::Server { id, instance_team: instance_team(db).await? })
            }
            _ => Err(Error::not_found(KIND)),
        }
    }

    pub fn server_id(&self) -> &str {
        match self {
            Self::Service(found) => &found.service.server_id,
            Self::Server { id, .. } => id,
        }
    }

    pub fn target(&self, cron_id: &str) -> Target {
        match self {
            Self::Service(found) => found.place.target(KIND, cron_id),
            Self::Server { instance_team, .. } => Target {
                team_id: instance_team.clone(),
                project_id: None,
                environment_id: None,
                kind: KIND,
                id: Some(cron_id.to_owned()),
            },
        }
    }

    /// Several containers are one service, so somebody has to choose.
    fn has_parts(&self) -> bool {
        matches!(self, Self::Service(found)
            if matches!(found.service.kind, ServiceKind::Compose | ServiceKind::Template))
    }

    fn needs(&self, cron_id: &str) -> Vec<(String, Target)> {
        match self {
            Self::Service(_) => Vec::new(),
            Self::Server { .. } => vec![(ON_SERVER.to_owned(), self.target(cron_id))],
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct CreateCron {
    id: String,
    service_id: Option<String>,
    server_id: Option<String>,
    pub spec: CronSpec,
}

impl CreateCron {
    pub fn in_service(service_id: impl Into<String>, spec: CronSpec) -> Self {
        Self { id: new_id("cron"), service_id: Some(service_id.into()), server_id: None, spec }
    }

    /// Runs on the server itself, outside of every container.
    pub fn on_server(server_id: impl Into<String>, spec: CronSpec) -> Self {
        Self { id: new_id("cron"), service_id: None, server_id: Some(server_id.into()), spec }
    }

    async fn owner(&self, tx: &WriteTx) -> Result<Owner> {
        Owner::find(&**tx, self.service_id.as_deref(), self.server_id.as_deref()).await
    }
}

register_action!(CreateCron);

#[async_trait]
impl Action for CreateCron {
    const NAME: &'static str = "crons.create";
    const PERMISSION: &'static str = "services.update";
    /// It decides what runs beside the secrets of an app.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(self.owner(tx).await?.target(&self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(self.owner(tx).await?.needs(&self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let owner = self.owner(tx).await?;
        let spec = self.spec.check(&owner)?;
        let after = describe(&spec, self.service_id.as_deref(), self.server_id.as_deref());
        Ok(Change { after, warnings: on_server(&owner), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let spec = self.spec.check(&self.owner(tx).await?)?;
        let next_at = spec.next(cx.clock.now_ms())?;
        let row = crons::Model {
            id: self.id.clone(),
            service_id: self.service_id.clone(),
            server_id: self.server_id.clone(),
            name: spec.name,
            schedule: spec.schedule,
            time_zone: spec.time_zone,
            command: spec.command,
            run_if_missed: spec.run_if_missed,
            enabled: spec.enabled,
            part: spec.part,
            overlap: spec.overlap,
            limit_minutes: spec.limit_minutes,
            next_at,
        };
        let expects = describe_row(&row);
        crons::Entity::insert(row.into_active_model()).exec_without_returning(&**tx).await?;
        let args = json!({ "id": self.id });
        let undo = Undo::Run { action: DeleteCron::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Changes only the fields that are given.
#[derive(Default, Serialize, Deserialize)]
pub struct ChangeCron {
    id: String,
    pub name: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    pub command: Option<String>,
    pub part: Option<String>,
    pub overlap: Option<bool>,
    pub run_if_missed: Option<bool>,
    pub limit_minutes: Option<i64>,
    pub enabled: Option<bool>,
}

impl ChangeCron {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), ..Default::default() }
    }

    fn new_spec(&self, old: CronSpec) -> CronSpec {
        CronSpec {
            name: self.name.clone().unwrap_or(old.name),
            schedule: self.schedule.clone().unwrap_or(old.schedule),
            time_zone: self.time_zone.clone().unwrap_or(old.time_zone),
            command: self.command.clone().unwrap_or(old.command),
            part: self.part.clone().or(old.part),
            overlap: self.overlap.unwrap_or(old.overlap),
            run_if_missed: self.run_if_missed.unwrap_or(old.run_if_missed),
            limit_minutes: self.limit_minutes.unwrap_or(old.limit_minutes),
            enabled: self.enabled.unwrap_or(old.enabled),
        }
    }
}

register_action!(ChangeCron);

#[async_trait]
impl Action for ChangeCron {
    const NAME: &'static str = "crons.change";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let owner = Owner::of(&**tx, &row).await?;
        let spec = self.new_spec(CronSpec::of(&row)).check(&owner)?;
        Ok(Change {
            before: describe_row(&row),
            after: describe(&spec, row.service_id.as_deref(), row.server_id.as_deref()),
            warnings: on_server(&owner),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = find(tx, &self.id).await?;
        let before = CronSpec::of(&old);
        let spec = self.new_spec(before.clone()).check(&Owner::of(&**tx, &old).await?)?;
        // Another name must not make a run disappear that is due right now.
        let same_times = spec.enabled == before.enabled
            && spec.schedule == before.schedule
            && spec.time_zone == before.time_zone;
        let next_at = if same_times { old.next_at } else { spec.next(cx.clock.now_ms())? };
        let mut row = old.into_active_model();
        row.name = Set(spec.name);
        row.schedule = Set(spec.schedule);
        row.time_zone = Set(spec.time_zone);
        row.command = Set(spec.command);
        row.part = Set(spec.part);
        row.overlap = Set(spec.overlap);
        row.run_if_missed = Set(spec.run_if_missed);
        row.limit_minutes = Set(spec.limit_minutes);
        row.enabled = Set(spec.enabled);
        row.next_at = Set(next_at);
        let expects = describe_row(&row.update(&**tx).await?);
        let mut args = json!(before);
        args["id"] = json!(self.id);
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

#[derive(Serialize, Deserialize)]
pub struct DeleteCron {
    pub id: String,
}

register_action!(DeleteCron);

#[async_trait]
impl Action for DeleteCron {
    const NAME: &'static str = "crons.delete";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let mut warnings = vec![
            "What its runs wrote is deleted too, and undo does not bring it \
                                 back."
                .to_owned(),
        ];
        if is_busy(tx, &self.id).await? {
            warnings.push("It is running now, and is stopped.".to_owned());
        }
        let before = describe_row(&find(tx, &self.id).await?);
        Ok(Change { before, warnings, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        // `engine` stops the command when it sees that its job was canceled.
        let open = cron_runs::Entity::find()
            .filter(cron_runs::Column::CronId.eq(&self.id))
            .filter(cron_runs::Column::State.is_in(OPEN))
            .all(&**tx)
            .await?;
        jobs::Entity::update_many()
            .col_expr(jobs::Column::State, Expr::value(JobState::Canceled))
            .filter(jobs::Column::Id.is_in(open.into_iter().filter_map(|run| run.job_id)))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .exec(&**tx)
            .await?;
        crons::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let args = json!({
            "id": row.id,
            "service_id": row.service_id,
            "server_id": row.server_id,
            "spec": CronSpec::of(&row),
        });
        let undo = Undo::Run { action: CreateCron::NAME, args, expects: Value::Null };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Runs a job now, beside its schedule. Also one that is switched off. Gives back the ID of the run.
#[derive(Serialize, Deserialize)]
pub struct RunCron {
    pub id: String,
}

impl RunCron {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }
}

register_action!(RunCron);

#[async_trait]
impl Action for RunCron {
    const NAME: &'static str = "crons.run";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        if !row.overlap && is_busy(tx, &row.id).await? {
            return Err(Error::conflict("It is running already. Wait until it is done."));
        }
        let after = json!({ "name": row.name, "command": row.command, "part": row.part });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let owner = Owner::of(&**tx, &row).await?;
        let now = cx.clock.now_ms();
        let id = enqueue(tx, &row, &owner, CronReason::Manual, now, now).await?;
        let reason = "A command that ran cannot be taken back.".to_owned();
        Ok((Ref { id }, Undo::Impossible { reason }))
    }
}

/// Saves a run together with its job, and returns the ID of the run. Only for `RunCron` and for
/// `engine`, which must check [`is_busy`] before.
pub async fn enqueue(
    tx: &WriteTx,
    cron: &crons::Model,
    owner: &Owner,
    reason: CronReason,
    due_at: i64,
    now_ms: i64,
) -> Result<String> {
    let id = new_id("run");
    let job = NewJob {
        kind: JobKind::Cron,
        payload: json!({ "handler": RUN, "run_id": id }),
        server_id: owner.server_id().to_owned(),
        group_key: (!cron.overlap).then(|| format!("cron:{}", cron.id)),
        run_at_ms: now_ms,
    };
    let job_id = queue::enqueue(tx, job).await?;
    cron_runs::Entity::insert(cron_runs::ActiveModel {
        id: Set(id.clone()),
        cron_id: Set(cron.id.clone()),
        job_id: Set(Some(job_id)),
        reason: Set(reason),
        state: Set(CronState::Waiting),
        due_at: Set(due_at),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(id)
}

/// Whether a run waits or goes on.
pub async fn is_busy(tx: &WriteTx, cron_id: &str) -> Result<bool> {
    let open = cron_runs::Entity::find()
        .filter(cron_runs::Column::CronId.eq(cron_id))
        .filter(cron_runs::Column::State.is_in(OPEN))
        .count(&**tx)
        .await?;
    Ok(open > 0)
}

async fn find(tx: &WriteTx, id: &str) -> Result<crons::Model> {
    let row = crons::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found(KIND))
}

async fn target(tx: &WriteTx, id: &str) -> Result<Target> {
    Ok(Owner::of(&**tx, &find(tx, id).await?).await?.target(id))
}

async fn needs(tx: &WriteTx, id: &str) -> Result<Vec<(String, Target)>> {
    Ok(Owner::of(&**tx, &find(tx, id).await?).await?.needs(id))
}

fn on_server(owner: &Owner) -> Vec<String> {
    match owner {
        Owner::Service(_) => Vec::new(),
        Owner::Server { .. } => vec![
            "This command runs on the server itself, as root. It can change or delete everything \
             there."
                .to_owned(),
        ],
    }
}

fn describe(spec: &CronSpec, service_id: Option<&str>, server_id: Option<&str>) -> Value {
    let mut all = json!(spec);
    all["service_id"] = json!(service_id);
    all["server_id"] = json!(server_id);
    all
}

fn describe_row(row: &crons::Model) -> Value {
    describe(&CronSpec::of(row), row.service_id.as_deref(), row.server_id.as_deref())
}
