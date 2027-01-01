//! Scheduled jobs: commands that run at fixed times in a service or on a server itself.
//!
//! An action only saves what should happen. `podnest_engine::crons` finds what is due, and does it.

mod schedule;
#[cfg(test)]
mod tests;

use std::marker::PhantomData;

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{cron_runs, crons, jobs, servers},
    kinds::{CronReason, CronState, JobState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryFilter, QuerySelect, QueryTrait, sea_query::Expr,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo,
    areas::{
        commands::{open_of_team, services_of_team},
        compose,
        server_safety::more_on_own_server,
        services::{Found, check_user},
        teams::limits,
    },
    instance_team, register_action,
};

pub use schedule::Schedule;

/// The handler of the job in `engine`. Its payload holds the `run_id`.
pub const RUN: &str = "crons.run";
/// Changes a job in a service, or runs it.
pub const IN_SERVICE: &str = "services.update";
/// Needed as well when the service is a database.
pub const IN_DATABASE: &str = "databases.update";
/// Whoever has it can do everything on a server. A role gets it from the first team only.
pub const ON_SERVER: &str = "servers.run";
/// The states of a run that has not ended.
pub const OPEN: [CronState; 3] = [CronState::Waiting, CronState::Running, CronState::Stopping];
/// What a run says that somebody stopped.
pub const STOPPED: &str = "It was stopped by a person.";

/// Runs of one job that may go on at once, with `overlap`. A server has room for 20 of all jobs.
const MOST_AT_ONCE: u64 = 4;
/// Jobs and commands of one team that have a container of their own, half of the places of a server.
const MOST_CONTAINERS: u64 = 10;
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
    /// The user inside the container. Empty means that of the container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Starts the command as a program of its own, in a fresh copy of the container, for an image
    /// that has no `/bin/sh`.
    #[serde(default)]
    pub no_shell: bool,
    /// Runs in a fresh copy of the container, so a deploy does not cut it off.
    #[serde(default)]
    pub own_copy: bool,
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
            user: None,
            no_shell: false,
            own_copy: false,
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
            user: row.run_as.clone(),
            no_shell: row.no_shell,
            own_copy: row.own_copy,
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
        let user = self.user.as_deref().map(str::trim).filter(|user| !user.is_empty());
        if let Some(user) = user {
            if matches!(owner, Owner::Server { .. }) {
                return wrong("user", "A command on a server runs as root. Use su or sudo in it.");
            }
            check_user(user)?;
        }
        for (on, field) in [(self.no_shell, "no_shell"), (self.own_copy, "own_copy")] {
            if on && !owner.can_copy() {
                return wrong(field, "Only an app or a Compose project can have such a job.");
            }
        }
        if self.no_shell {
            words(command)?;
        }
        Ok(Self {
            name: clean_name(&self.name)?,
            command: command.to_owned(),
            part: part.map(str::to_owned),
            user: user.map(str::to_owned),
            ..self.clone()
        })
    }

    /// When it is due next, if it is switched on.
    fn next(&self, now_ms: i64) -> Result<Option<i64>> {
        let schedule = Schedule::parse(&self.schedule, &self.time_zone)?;
        Ok(if self.enabled { schedule.after(now_ms) } else { None })
    }
}

/// The program and its arguments in a command that runs without a shell.
pub fn words(command: &str) -> Result<Vec<String>> {
    let words = compose::split_words(command);
    let words = words.ok_or_else(|| Error::invalid("command", "A quote in it stays open."))?;
    match words.first() {
        Some(program) if !program.is_empty() => Ok(words),
        _ => Err(Error::invalid("command", "It does not start with the name of a program.")),
    }
}

/// Makes two actions out of each one below, because a server needs another permission than a service.
/// Each finds only the jobs of its own kind.
pub trait Place: Send + Sync + 'static {
    const PERMISSION: &'static str;
    const CREATE: &'static str;
    const CHANGE: &'static str;
    const DELETE: &'static str;
    const RUN: &'static str;
    const STOP: &'static str;
    /// The service and the server that a new job gets.
    fn ids(id: &str) -> (Option<&str>, Option<&str>);
    fn has(owner: &Owner) -> bool;
}

pub struct InService;
pub struct OnServer;

impl Place for InService {
    const PERMISSION: &'static str = IN_SERVICE;
    const CREATE: &'static str = "crons.create";
    const CHANGE: &'static str = "crons.change";
    const DELETE: &'static str = "crons.delete";
    const RUN: &'static str = "crons.run";
    const STOP: &'static str = "crons.stop";

    fn ids(id: &str) -> (Option<&str>, Option<&str>) {
        (Some(id), None)
    }

    fn has(owner: &Owner) -> bool {
        matches!(owner, Owner::Service(_))
    }
}

impl Place for OnServer {
    const PERMISSION: &'static str = ON_SERVER;
    const CREATE: &'static str = "servers.crons.create";
    const CHANGE: &'static str = "servers.crons.change";
    const DELETE: &'static str = "servers.crons.delete";
    const RUN: &'static str = "servers.crons.run";
    const STOP: &'static str = "servers.crons.stop";

    fn ids(id: &str) -> (Option<&str>, Option<&str>) {
        (None, Some(id))
    }

    fn has(owner: &Owner) -> bool {
        matches!(owner, Owner::Server { .. })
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

    /// A command in a database can do everything to its data, and one in a Compose project sees the
    /// folders of the server that the project has. One on Podnest's own server controls everything.
    async fn needs(&self, tx: &WriteTx, cron_id: &str) -> Result<Vec<(String, Target)>> {
        let found = match self {
            Self::Service(found) => found,
            Self::Server { id, .. } => return Ok(more_on_own_server(id, self.target(cron_id))),
        };
        if found.service.kind == ServiceKind::Database {
            return Ok(self.needs_to_stop(cron_id));
        }
        Ok(compose::needs_inside(&**tx, &found.service).await?.into_iter().collect())
    }

    /// To delete a job, switch it off or stop a run. That gives nobody a folder.
    fn needs_to_stop(&self, cron_id: &str) -> Vec<(String, Target)> {
        let database = matches!(self, Self::Service(found)
            if found.service.kind == ServiceKind::Database);
        database.then(|| (IN_DATABASE.to_owned(), self.target(cron_id))).into_iter().collect()
    }

    /// Whether `engine` can make a container like the one that runs.
    fn can_copy(&self) -> bool {
        matches!(self, Self::Service(found) if found.service.kind != ServiceKind::Database)
    }

    /// Several containers are one service, so somebody has to choose.
    fn has_parts(&self) -> bool {
        matches!(self, Self::Service(found)
            if matches!(found.service.kind, ServiceKind::Compose | ServiceKind::Template))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(bound = "")]
pub struct CreateAt<P> {
    id: String,
    /// The service or the server.
    at: String,
    pub spec: CronSpec,
    #[serde(skip)]
    place: PhantomData<P>,
}

pub type CreateCron = CreateAt<InService>;
/// Its command runs on the server itself, outside of every container.
pub type CreateServerCron = CreateAt<OnServer>;

impl<P: Place> CreateAt<P> {
    pub fn new(at: impl Into<String>, spec: CronSpec) -> Self {
        Self { id: new_id("cron"), at: at.into(), spec, place: PhantomData }
    }

    async fn owner(&self, tx: &WriteTx) -> Result<Owner> {
        let (service_id, server_id) = P::ids(&self.at);
        Owner::find(&**tx, service_id, server_id).await
    }
}

register_action!(CreateCron);
register_action!(CreateServerCron);

#[async_trait]
impl<P: Place> Action for CreateAt<P> {
    const NAME: &'static str = P::CREATE;
    const PERMISSION: &'static str = P::PERMISSION;
    /// It decides what runs beside the secrets of an app.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(self.owner(tx).await?.target(&self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.owner(tx).await?.needs(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let owner = self.owner(tx).await?;
        let spec = self.spec.check(&owner)?;
        let (service_id, server_id) = P::ids(&self.at);
        let after = describe(&spec, service_id, server_id);
        Ok(Change { after, warnings: on_server(&owner), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let spec = self.spec.check(&self.owner(tx).await?)?;
        let next_at = spec.next(cx.clock.now_ms())?;
        let (service_id, server_id) = P::ids(&self.at);
        let row = crons::Model {
            id: self.id.clone(),
            service_id: service_id.map(str::to_owned),
            server_id: server_id.map(str::to_owned),
            name: spec.name,
            schedule: spec.schedule,
            time_zone: spec.time_zone,
            command: spec.command,
            run_if_missed: spec.run_if_missed,
            enabled: spec.enabled,
            part: spec.part,
            run_as: spec.user,
            no_shell: spec.no_shell,
            own_copy: spec.own_copy,
            overlap: spec.overlap,
            limit_minutes: spec.limit_minutes,
            next_at,
        };
        let expects = describe_row(&row);
        crons::Entity::insert(row.into_active_model()).exec_without_returning(&**tx).await?;
        let args = json!({ "id": self.id });
        let undo = Undo::Run { action: P::DELETE, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Changes only the fields that are given.
#[derive(Serialize, Deserialize)]
#[serde(bound = "")]
pub struct ChangeAt<P> {
    id: String,
    pub name: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    pub command: Option<String>,
    pub part: Option<String>,
    /// An empty text goes back to the user of the container.
    pub user: Option<String>,
    pub no_shell: Option<bool>,
    pub own_copy: Option<bool>,
    pub overlap: Option<bool>,
    pub run_if_missed: Option<bool>,
    pub limit_minutes: Option<i64>,
    pub enabled: Option<bool>,
    #[serde(skip)]
    place: PhantomData<P>,
}

pub type ChangeCron = ChangeAt<InService>;
pub type ChangeServerCron = ChangeAt<OnServer>;

impl<P: Place> ChangeAt<P> {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
            schedule: None,
            time_zone: None,
            command: None,
            part: None,
            user: None,
            no_shell: None,
            own_copy: None,
            overlap: None,
            run_if_missed: None,
            limit_minutes: None,
            enabled: None,
            place: PhantomData,
        }
    }

    fn only_stops(&self) -> bool {
        self.enabled == Some(false)
            && self.name.is_none()
            && self.schedule.is_none()
            && self.time_zone.is_none()
            && self.command.is_none()
            && self.part.is_none()
            && self.user.is_none()
            && self.no_shell.is_none()
            && self.own_copy.is_none()
            && self.overlap.is_none()
            && self.run_if_missed.is_none()
            && self.limit_minutes.is_none()
    }

    fn new_spec(&self, old: CronSpec) -> CronSpec {
        CronSpec {
            name: self.name.clone().unwrap_or(old.name),
            schedule: self.schedule.clone().unwrap_or(old.schedule),
            time_zone: self.time_zone.clone().unwrap_or(old.time_zone),
            command: self.command.clone().unwrap_or(old.command),
            part: self.part.clone().or(old.part),
            user: self.user.clone().or(old.user),
            no_shell: self.no_shell.unwrap_or(old.no_shell),
            own_copy: self.own_copy.unwrap_or(old.own_copy),
            overlap: self.overlap.unwrap_or(old.overlap),
            run_if_missed: self.run_if_missed.unwrap_or(old.run_if_missed),
            limit_minutes: self.limit_minutes.unwrap_or(old.limit_minutes),
            enabled: self.enabled.unwrap_or(old.enabled),
        }
    }
}

register_action!(ChangeCron);
register_action!(ChangeServerCron);

#[async_trait]
impl<P: Place> Action for ChangeAt<P> {
    const NAME: &'static str = P::CHANGE;
    const PERMISSION: &'static str = P::PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find::<P>(tx, &self.id).await?.1.target(&self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let owner = find::<P>(tx, &self.id).await?.1;
        if self.only_stops() {
            Ok(owner.needs_to_stop(&self.id))
        } else {
            owner.needs(tx, &self.id).await
        }
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (row, owner) = find::<P>(tx, &self.id).await?;
        let spec = self.new_spec(CronSpec::of(&row)).check(&owner)?;
        refuse_another_user(tx, &row, &spec).await?;
        Ok(Change {
            before: describe_row(&row),
            after: describe(&spec, row.service_id.as_deref(), row.server_id.as_deref()),
            warnings: on_server(&owner),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (old, owner) = find::<P>(tx, &self.id).await?;
        let before = CronSpec::of(&old);
        let spec = self.new_spec(before.clone()).check(&owner)?;
        refuse_another_user(tx, &old, &spec).await?;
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
        row.run_as = Set(spec.user);
        row.no_shell = Set(spec.no_shell);
        row.own_copy = Set(spec.own_copy);
        row.overlap = Set(spec.overlap);
        row.run_if_missed = Set(spec.run_if_missed);
        row.limit_minutes = Set(spec.limit_minutes);
        row.enabled = Set(spec.enabled);
        row.next_at = Set(next_at);
        let expects = describe_row(&row.update(&**tx).await?);
        let mut args = json!(before);
        args["id"] = json!(self.id);
        // Without it, undo would leave the new one.
        args["user"] = json!(before.user.unwrap_or_default());
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(bound = "")]
pub struct DeleteAt<P> {
    id: String,
    #[serde(skip)]
    place: PhantomData<P>,
}

pub type DeleteCron = DeleteAt<InService>;
pub type DeleteServerCron = DeleteAt<OnServer>;

impl<P: Place> DeleteAt<P> {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), place: PhantomData }
    }
}

register_action!(DeleteCron);
register_action!(DeleteServerCron);

#[async_trait]
impl<P: Place> Action for DeleteAt<P> {
    const NAME: &'static str = P::DELETE;
    const PERMISSION: &'static str = P::PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find::<P>(tx, &self.id).await?.1.target(&self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(find::<P>(tx, &self.id).await?.1.needs_to_stop(&self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let mut warnings = vec![
            "What its runs wrote is deleted too, and undo does not bring it \
                                 back."
                .to_owned(),
        ];
        if open_runs(tx, &self.id).await? > 0 {
            warnings.push("It is running now, and is stopped.".to_owned());
        }
        let before = describe_row(&find::<P>(tx, &self.id).await?.0);
        Ok(Change { before, warnings, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (row, _) = find::<P>(tx, &self.id).await?;
        // `engine` stops the command when it sees that its job was canceled.
        let open = cron_runs::Entity::find()
            .filter(cron_runs::Column::CronId.eq(&self.id))
            .filter(cron_runs::Column::State.is_in(OPEN))
            .all(&**tx)
            .await?;
        cancel(tx, open.into_iter().filter_map(|run| run.job_id)).await?;
        crons::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let args = json!({
            "id": row.id,
            "at": row.service_id.as_ref().or(row.server_id.as_ref()),
            "spec": CronSpec::of(&row),
        });
        let undo = Undo::Run { action: P::CREATE, args, expects: Value::Null };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Runs a job now, beside its schedule. Also one that is switched off. Gives back the ID of the run.
#[derive(Serialize, Deserialize)]
#[serde(bound = "")]
pub struct RunAt<P> {
    id: String,
    #[serde(skip)]
    place: PhantomData<P>,
}

pub type RunCron = RunAt<InService>;
pub type RunServerCron = RunAt<OnServer>;

impl<P: Place> RunAt<P> {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), place: PhantomData }
    }
}

register_action!(RunCron);
register_action!(RunServerCron);

#[async_trait]
impl<P: Place> Action for RunAt<P> {
    const NAME: &'static str = P::RUN;
    const PERMISSION: &'static str = P::PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find::<P>(tx, &self.id).await?.1.target(&self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        find::<P>(tx, &self.id).await?.1.needs(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (row, owner) = find::<P>(tx, &self.id).await?;
        if is_full(tx, &row).await? {
            return Err(Error::conflict("It is running already. Wait until it is done."));
        }
        let after = json!({ "name": row.name, "command": row.command, "part": row.part });
        Ok(Change { after, warnings: on_server(&owner), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (row, owner) = find::<P>(tx, &self.id).await?;
        let now = cx.clock.now_ms();
        let id = enqueue(tx, &row, &owner, CronReason::Manual, now, now).await?;
        let reason = "A command that ran cannot be taken back.".to_owned();
        Ok((Ref { id }, Undo::Impossible { reason }))
    }
}

/// Stops one run that waits or goes on. The job stays, and runs again at its next time.
#[derive(Serialize, Deserialize)]
#[serde(bound = "")]
pub struct StopAt<P> {
    /// The run.
    id: String,
    #[serde(skip)]
    place: PhantomData<P>,
}

pub type StopCron = StopAt<InService>;
pub type StopServerCron = StopAt<OnServer>;

impl<P: Place> StopAt<P> {
    pub fn new(run_id: impl Into<String>) -> Self {
        Self { id: run_id.into(), place: PhantomData }
    }

    async fn find(&self, tx: &WriteTx) -> Result<(cron_runs::Model, crons::Model, Owner)> {
        let run = cron_runs::Entity::find_by_id(&self.id).one(&**tx).await?;
        let run = run.ok_or_else(|| Error::not_found("run"))?;
        let (cron, owner) = find::<P>(tx, &run.cron_id).await?;
        Ok((run, cron, owner))
    }
}

register_action!(StopCron);
register_action!(StopServerCron);

#[async_trait]
impl<P: Place> Action for StopAt<P> {
    const NAME: &'static str = P::STOP;
    const PERMISSION: &'static str = P::PERMISSION;
    /// A command that ends halfway can leave half of its work.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let (_, cron, owner) = self.find(tx).await?;
        Ok(owner.target(&cron.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let (_, cron, owner) = self.find(tx).await?;
        Ok(owner.needs_to_stop(&cron.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (run, cron, _) = self.find(tx).await?;
        // Several runs of one job can go on at once.
        let show = |state| json!({ "name": cron.name, "command": cron.command, "run": run.id, "state": state });
        match run.state {
            CronState::Waiting | CronState::Running => Ok(Change {
                before: show(run.state),
                after: show(CronState::Stopped),
                warnings: vec!["What it did until now stays.".to_owned()],
            }),
            CronState::Stopping => Err(Error::conflict("It is being stopped already.")),
            _ => Err(Error::conflict("This run is over already.")),
        }
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (run, _, _) = self.find(tx).await?;
        let waits = run.state == CronState::Waiting;
        let job_id = run.job_id.clone();
        let mut run = run.into_active_model();
        if waits {
            // `engine` starts it only while it still waits, so it never runs now.
            run.state = Set(CronState::Stopped);
            run.finished_at = Set(Some(cx.clock.now_ms()));
            run.message = Set(Some(STOPPED.to_owned()));
            cancel(tx, job_id).await?;
        } else {
            run.state = Set(CronState::Stopping);
        }
        run.update(&**tx).await?;
        let reason = "Run the job again instead.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Cancels the jobs in the queue that belong to runs.
async fn cancel(tx: &WriteTx, job_ids: impl IntoIterator<Item = String>) -> Result<()> {
    jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Canceled))
        .filter(jobs::Column::Id.is_in(job_ids))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .exec(&**tx)
        .await?;
    Ok(())
}

/// Saves a run together with its job, and returns the ID of the run. Only for `RunCron` and for
/// `engine`, which must check [`is_full`] before.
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

/// Whether no other run may start now. One job must not take the places of all others.
pub async fn is_full(tx: &WriteTx, cron: &crons::Model) -> Result<bool> {
    let most = if cron.overlap { MOST_AT_ONCE } else { 1 };
    Ok(open_runs(tx, &cron.id).await? >= most)
}

/// Fails if a run that got a container of its own does not fit beside what runs already. Call it
/// after saving what the container may use, in the same change.
pub async fn hold_own_container(tx: &WriteTx, found: &Found) -> Result<()> {
    let team = &found.place.project.team_id;
    let jobs = crons::Entity::find()
        .select_only()
        .column(crons::Column::Id)
        .filter(crons::Column::ServiceId.in_subquery(services_of_team(team)))
        .into_query();
    let runs = cron_runs::Entity::find()
        .filter(cron_runs::Column::CronId.in_subquery(jobs))
        .filter(cron_runs::Column::State.is_in(OPEN))
        .filter(cron_runs::Column::MemoryMb.is_not_null())
        .count(&**tx)
        .await?;
    if runs + open_of_team(tx, team).await? > MOST_CONTAINERS {
        return Err(Error::conflict(format!(
            "{MOST_CONTAINERS} jobs and commands of this team run in containers of their own already."
        )));
    }
    limits::hold(tx, &found.service.environment_id, None).await
}

/// Only its own user sees the processes of a run, so `engine` could not stop it any more.
async fn refuse_another_user(tx: &WriteTx, old: &crons::Model, new: &CronSpec) -> Result<()> {
    if old.run_as != new.user && open_runs(tx, &old.id).await? > 0 {
        return Err(Error::conflict(
            "It is running now. Wait until it is done, or stop it, before you choose another user.",
        ));
    }
    Ok(())
}

/// How many wait or go on.
async fn open_runs(tx: &WriteTx, cron_id: &str) -> Result<u64> {
    let open = cron_runs::Entity::find()
        .filter(cron_runs::Column::CronId.eq(cron_id))
        .filter(cron_runs::Column::State.is_in(OPEN))
        .count(&**tx)
        .await?;
    Ok(open)
}

/// A job of the other kind is not found, or the weaker permission would do for a server.
async fn find<P: Place>(tx: &WriteTx, id: &str) -> Result<(crons::Model, Owner)> {
    let row = crons::Entity::find_by_id(id).one(&**tx).await?;
    let row = row.ok_or_else(|| Error::not_found(KIND))?;
    let owner = Owner::of(&**tx, &row).await?;
    if P::has(&owner) { Ok((row, owner)) } else { Err(Error::not_found(KIND)) }
}

/// Switches all jobs of a service off, and returns the IDs of those that were on.
pub(super) async fn switch_all_off(tx: &WriteTx, service_id: &str) -> Result<Vec<String>> {
    let on = on(tx, service_id).await?;
    for row in &on {
        let mut row = row.clone().into_active_model();
        row.enabled = Set(false);
        row.next_at = Set(None);
        row.update(&**tx).await?;
    }
    Ok(on.into_iter().map(|row| row.id).collect())
}

/// Takes `switch_all_off` back. A job that was deleted since stays away.
pub(super) async fn switch_on(
    cx: &Cx,
    tx: &WriteTx,
    service_id: &str,
    ids: &[String],
) -> Result<()> {
    let rows = crons::Entity::find()
        .filter(crons::Column::ServiceId.eq(service_id))
        .filter(crons::Column::Enabled.eq(false))
        .filter(crons::Column::Id.is_in(ids))
        .all(&**tx)
        .await?;
    for row in rows {
        let spec = CronSpec { enabled: true, ..CronSpec::of(&row) };
        let mut row = row.into_active_model();
        row.enabled = Set(true);
        row.next_at = Set(spec.next(cx.clock.now_ms())?);
        row.update(&**tx).await?;
    }
    Ok(())
}

/// The jobs of a service that are switched on.
pub(super) async fn on(tx: &WriteTx, service_id: &str) -> Result<Vec<crons::Model>> {
    let on = crons::Entity::find()
        .filter(crons::Column::ServiceId.eq(service_id))
        .filter(crons::Column::Enabled.eq(true));
    Ok(on.all(&**tx).await?)
}

fn on_server(owner: &Owner) -> Vec<String> {
    match owner {
        Owner::Service(_) => Vec::new(),
        Owner::Server { id, .. } => {
            let mut warnings = vec![
                "This command runs on the server itself, as root. It can change or delete \
                 everything there."
                    .to_owned(),
            ];
            if id == LOCAL_SERVER {
                warnings.push(
                    "It is the server Podnest runs on. For each run Podnest starts a small \
                     container with full rights over it, which ends with the command."
                        .to_owned(),
                );
            }
            warnings
        }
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
