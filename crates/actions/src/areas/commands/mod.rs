//! One command in a fresh copy of an app, such as a database migration.
//!
//! An action only saves what should happen. `podnest_engine::commands` starts the copy from the
//! version that is live, and removes it afterwards. The app itself goes on untouched.
//!
//! Whoever may run a command in an app sees its secrets, as in its terminal. So everything here needs
//! what [`OpenTerminal`] needs, also reading what a command wrote.

#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{command_runs, environments, jobs, projects, services},
    kinds::{CommandState, JobState, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait,
        ActiveValue::Set,
        ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter, QuerySelect,
        QueryTrait,
        sea_query::{Expr, SelectStatement, SimpleExpr},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        backups::refuse_while_going_back, inspect::OpenTerminal, services::Found, teams::limits,
    },
    register_action,
};

/// The handler of the job in `engine`. Its payload holds the `run_id`.
pub const RUN: &str = "commands.run";
/// Not over yet. Until then its container may be there.
pub const OPEN: [CommandState; 3] =
    [CommandState::Waiting, CommandState::Running, CommandState::Stopping];

/// Each one uses as much memory as the app, and one server has few places for all teams.
const MOST_PER_APP: u64 = 3;
const MOST_PER_TEAM: u64 = 5;
const LONGEST_COMMAND: usize = 10_000;
const DAY_MINUTES: i64 = 24 * 60;
const KIND: &str = "command";

/// Starts a new container from the live version, runs the command in it and removes it. Gives back
/// the ID of the run.
#[derive(Serialize, Deserialize)]
pub struct RunCommand {
    id: String,
    pub service_id: String,
    /// Runs in `/bin/sh`.
    pub command: String,
    pub limit_minutes: i64,
}

register_action!(RunCommand);

impl RunCommand {
    pub fn new(
        service_id: impl Into<String>,
        command: impl Into<String>,
        limit_minutes: i64,
    ) -> Self {
        Self {
            id: new_id("cmd"),
            service_id: service_id.into(),
            command: command.into(),
            limit_minutes,
        }
    }

    /// The command without needless spaces.
    fn check(&self) -> Result<&str> {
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
        Ok(command)
    }
}

#[async_trait]
impl Action for RunCommand {
    const NAME: &'static str = RUN;
    const PERMISSION: &'static str = OpenTerminal::PERMISSION;
    /// It can do everything that the app can do, also to its database.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        OpenTerminal::all_needs(&**tx, &found).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let command = self.check()?;
        let found = Found::find_active(&**tx, &self.service_id).await?;
        if found.service.kind != ServiceKind::App {
            return Err(Error::conflict("Only an app can run a command in a fresh copy."));
        }
        if found.service.live_deploy_id.is_none() {
            return Err(Error::conflict("No version of this app is live yet. Deploy it first."));
        }
        refuse_while_going_back(&**tx, &self.service_id).await?;
        if open_runs(tx, command_runs::Column::ServiceId.eq(&self.service_id)).await?
            >= MOST_PER_APP
        {
            return Err(Error::conflict(format!(
                "{MOST_PER_APP} commands of this app are not done yet. Wait for one, or stop it."
            )));
        }
        if open_of_team(tx, &found.place.project.team_id).await? >= MOST_PER_TEAM {
            return Err(Error::conflict(format!(
                "{MOST_PER_TEAM} commands of this team are not done yet. Wait for one, or stop it."
            )));
        }
        Ok(Change {
            after: json!({ "command": command, "limit_minutes": self.limit_minutes }),
            warnings: vec![
                "It runs beside the app, with its env vars and its volumes. What it changes, such \
                 as in a database, cannot be undone."
                    .to_owned(),
            ],
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let now = cx.clock.now_ms();
        let job = NewJob {
            kind: JobKind::Command,
            payload: json!({ "handler": RUN, "run_id": self.id }),
            server_id: found.service.server_id.clone(),
            group_key: None,
            run_at_ms: now,
        };
        let job_id = queue::enqueue(tx, job).await?;
        command_runs::Entity::insert(command_runs::ActiveModel {
            id: Set(self.id.clone()),
            service_id: Set(self.service_id.clone()),
            job_id: Set(Some(job_id)),
            command: Set(self.check()?.to_owned()),
            limit_minutes: Set(self.limit_minutes),
            state: Set(CommandState::Waiting),
            created_at: Set(now),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        // The copy needs room beside the app. The limit of the app itself is for one of them.
        limits::hold(tx, &found.service.environment_id, None).await?;
        let reason = "A command that ran cannot be taken back.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Stops a command that waits or runs. Its container goes away, and its history stays.
#[derive(Serialize, Deserialize)]
pub struct StopCommand {
    pub id: String,
}

register_action!(StopCommand);

impl StopCommand {
    async fn find(&self, tx: &WriteTx) -> Result<(command_runs::Model, Found)> {
        let row = command_runs::Entity::find_by_id(&self.id).one(&**tx).await?;
        let row = row.ok_or_else(|| Error::not_found(KIND))?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        Ok((row, found))
    }
}

#[async_trait]
impl Action for StopCommand {
    const NAME: &'static str = "commands.stop";
    const PERMISSION: &'static str = OpenTerminal::PERMISSION;
    /// A migration that ends halfway can break a database.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(self.find(tx).await?.1.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (row, _) = self.find(tx).await?;
        match row.state {
            CommandState::Waiting | CommandState::Running => Ok(Change {
                before: json!({ "command": row.command, "state": row.state }),
                after: json!({ "command": row.command, "state": CommandState::Stopped }),
                warnings: vec!["What it did until now stays.".to_owned()],
            }),
            CommandState::Stopping => Err(Error::conflict("It is being stopped already.")),
            _ => Err(Error::conflict("This command is over already.")),
        }
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (row, _) = self.find(tx).await?;
        let waits = row.state == CommandState::Waiting;
        let job_id = row.job_id.clone();
        let mut row = row.into_active_model();
        if waits {
            // `engine` starts it only while it still waits, so it never runs now.
            row.state = Set(CommandState::Stopped);
            row.finished_at = Set(Some(cx.clock.now_ms()));
            jobs::Entity::update_many()
                .col_expr(jobs::Column::State, Expr::value(JobState::Canceled))
                .filter(jobs::Column::Id.eq(job_id))
                .filter(jobs::Column::State.eq(JobState::Waiting))
                .exec(&**tx)
                .await?;
        } else {
            row.state = Set(CommandState::Stopping);
        }
        row.update(&**tx).await?;
        let reason = "Run the command again instead.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// The IDs of all services of a team.
pub(super) fn services_of_team(team_id: &str) -> SelectStatement {
    let projects = projects::Entity::find()
        .select_only()
        .column(projects::Column::Id)
        .filter(projects::Column::TeamId.eq(team_id))
        .into_query();
    let environments = environments::Entity::find()
        .select_only()
        .column(environments::Column::Id)
        .filter(environments::Column::ProjectId.in_subquery(projects))
        .into_query();
    services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(services::Column::EnvironmentId.in_subquery(environments))
        .into_query()
}

/// How many commands of a team are not done yet.
pub(super) async fn open_of_team(tx: &WriteTx, team_id: &str) -> Result<u64> {
    open_runs(tx, command_runs::Column::ServiceId.in_subquery(services_of_team(team_id))).await
}

async fn open_runs(tx: &WriteTx, which: SimpleExpr) -> Result<u64> {
    let open =
        command_runs::Entity::find().filter(which).filter(command_runs::Column::State.is_in(OPEN));
    Ok(open.count(&**tx).await?)
}
