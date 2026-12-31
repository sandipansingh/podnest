//! Sandboxes: short-lived containers for code that nobody checked, such as from an AI.
//!
//! An action only saves what should happen. `podnest_engine::sandboxes` starts the containers, runs
//! what is asked for in them, and removes them. They are off until the owner of the install turns
//! them on.

mod settings;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{sandbox_runs, sandboxes, servers, teams},
    kinds::{SandboxRunKind, SandboxRunState, SandboxState},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, sea_query::Expr,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

pub use settings::{ChangeSandboxRules, SandboxRules};

/// The handlers of the jobs in `engine`. The payload holds the `id` of a sandbox, or of a run.
pub const START: &str = "sandboxes.start";
pub const RUN: &str = "sandboxes.run";
/// Removes the containers that nobody needs any more. After a change of the rules, also images.
pub const TIDY: &str = "sandboxes.tidy";

/// The folder where commands start and files go. It is in memory, like everything that can be
/// written in a sandbox.
pub const FOLDER: &str = "/workspace";
/// The largest file that can be written or read at once.
pub const LARGEST_FILE: usize = 1024 * 1024;
/// The states that take one of the places.
pub const OPEN: [SandboxState; 3] =
    [SandboxState::Waiting, SandboxState::Running, SandboxState::Ending];
pub const OPEN_RUNS: [SandboxRunState; 2] = [SandboxRunState::Waiting, SandboxRunState::Running];

const KIND: &str = "sandbox";
const LONGEST_COMMAND: usize = 10_000;
const LONGEST_PATH: usize = 1000;
const LONGEST_RUN: i64 = 600;
/// For a file. It is in memory, so this is more than enough.
const FILE_SECONDS: i64 = 30;
/// How much may wait in one sandbox. Each can hold a file.
const MOST_WAITING: u64 = 10;

/// What a person chooses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSpec {
    /// One of the allowed images. Empty means the first of them.
    pub image: Option<String>,
    pub internet: bool,
    /// All programs and files together.
    pub memory_mb: i64,
    /// It ends by itself after this time.
    pub minutes: i64,
}

impl Default for SandboxSpec {
    fn default() -> Self {
        Self { image: None, internet: false, memory_mb: 512, minutes: 15 }
    }
}

impl SandboxSpec {
    /// The image, if everything is allowed.
    fn check<'a>(&self, rules: &'a SandboxRules) -> Result<&'a str> {
        if !(128..=2048).contains(&self.memory_mb) {
            return Err(Error::invalid("memory_mb", "Choose between 128 and 2048 MB."));
        }
        if !(1..=60).contains(&self.minutes) {
            return Err(Error::invalid("minutes", "Choose between 1 and 60 minutes."));
        }
        let mut images = rules.images.iter();
        let image = match &self.image {
            Some(image) => images.find(|allowed| *allowed == image),
            None => images.next(),
        };
        image.map(String::as_str).ok_or_else(|| {
            let message = format!("Choose one of these images: {}.", rules.images.join(", "));
            Error::invalid("image", message)
        })
    }
}

fn target(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: KIND,
        id: Some(id.to_owned()),
    }
}

pub async fn find(db: &impl ConnectionTrait, id: &str) -> Result<sandboxes::Model> {
    let row = sandboxes::Entity::find_by_id(id).one(db).await?;
    row.ok_or_else(|| Error::not_found(KIND))
}

async fn save_job(
    tx: &WriteTx,
    cx: &Cx,
    server_id: &str,
    handler: &str,
    id: &str,
    group: Option<&str>,
) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Sandbox,
        payload: json!({ "handler": handler, "id": id }),
        server_id: server_id.to_owned(),
        // One thing at a time in each sandbox, in the order it was asked for.
        group_key: group.map(|id| format!("sandbox:{id}")),
        run_at_ms: cx.clock.now_ms(),
    };
    enqueue(tx, job).await.map(drop)
}

#[derive(Serialize, Deserialize)]
pub struct CreateSandbox {
    id: String,
    pub team_id: String,
    pub spec: SandboxSpec,
}

impl CreateSandbox {
    pub fn new(team_id: impl Into<String>, spec: SandboxSpec) -> Self {
        Self { id: new_id("sbx"), team_id: team_id.into(), spec }
    }
}

register_action!(CreateSandbox);

#[async_trait]
impl Action for CreateSandbox {
    const NAME: &'static str = "sandboxes.create";
    const PERMISSION: &'static str = "sandboxes.create";
    /// It reaches nothing and holds nothing.
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    /// With internet, an AI could send out what it knows.
    fn risk(&self) -> Risk {
        if self.spec.internet { Risk::Risky } else { Risk::Safe }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let team = teams::Entity::find_by_id(&self.team_id).one(&**tx).await?;
        Ok(target(&team.ok_or_else(|| Error::not_found("team"))?.id, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let rules = SandboxRules::read(&**tx).await?;
        if !rules.enabled {
            return Err(Error::conflict(
                "Sandboxes are off. The owner of this install can turn them on.",
            ));
        }
        let image = self.spec.check(&rules)?;
        if servers::Entity::find_by_id(&rules.server_id).one(&**tx).await?.is_none() {
            return Err(Error::conflict(
                "The server for sandboxes is gone. The owner of this install can choose another.",
            ));
        }
        let open = sandboxes::Entity::find().filter(sandboxes::Column::State.is_in(OPEN));
        let of_team = open.clone().filter(sandboxes::Column::TeamId.eq(&self.team_id));
        if of_team.count(&**tx).await? >= rules.per_team {
            return Err(Error::conflict(format!(
                "This team has {} sandboxes, which is the most it may have. Stop one first.",
                rules.per_team
            )));
        }
        if open.count(&**tx).await? >= rules.at_once {
            return Err(Error::conflict("All places for sandboxes are taken. Try again later."));
        }
        let mut warnings = Vec::new();
        if self.spec.internet {
            warnings.push(
                "Until it ends, everything that runs in it can send data to the internet. Nobody \
                 is asked again."
                    .to_owned(),
            );
        }
        let after = describe(image, &self.spec);
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let rules = SandboxRules::read(&**tx).await?;
        let image = self.spec.check(&rules)?;
        let row = sandboxes::Model {
            id: self.id.clone(),
            team_id: self.team_id.clone(),
            server_id: rules.server_id.clone(),
            image: image.to_owned(),
            internet: self.spec.internet,
            memory_mb: self.spec.memory_mb,
            minutes: self.spec.minutes,
            state: SandboxState::Waiting,
            isolation: None,
            network_subnet: None,
            created_at: cx.clock.now_ms(),
            started_at: None,
            ends_at: None,
            ended_at: None,
            message: None,
        };
        sandboxes::Entity::insert(row.into_active_model()).exec_without_returning(&**tx).await?;
        save_job(tx, cx, &rules.server_id, START, &self.id, Some(&self.id)).await?;
        let undo = Undo::Run {
            action: StopSandbox::NAME,
            args: json!({ "id": self.id }),
            expects: describe(image, &self.spec),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

fn describe(image: &str, spec: &SandboxSpec) -> Value {
    json!({
        "image": image,
        "internet": spec.internet,
        "memory_mb": spec.memory_mb,
        "minutes": spec.minutes,
    })
}

/// Everything in it is lost.
#[derive(Serialize, Deserialize)]
pub struct StopSandbox {
    pub id: String,
}

register_action!(StopSandbox);

#[async_trait]
impl Action for StopSandbox {
    const NAME: &'static str = "sandboxes.stop";
    const PERMISSION: &'static str = "sandboxes.stop";
    /// It would end by itself in at most an hour.
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find(&**tx, &self.id).await?.team_id, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(&**tx, &self.id).await?;
        still_there(&row)?;
        let spec = SandboxSpec {
            image: None,
            internet: row.internet,
            memory_mb: row.memory_mb,
            minutes: row.minutes,
        };
        let warnings = vec!["Everything in it is lost.".to_owned()];
        Ok(Change { before: describe(&row.image, &spec), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(&**tx, &self.id).await?;
        end(tx, Some(&self.id), "It was stopped.").await?;
        // Without a group, because it must not wait for a command that runs.
        save_job(tx, cx, &row.server_id, TIDY, &self.id, None).await?;
        let reason = "A sandbox that was stopped cannot come back.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// From now on, nothing more starts in them. `engine` removes the containers.
async fn end(tx: &WriteTx, id: Option<&str>, why: &str) -> Result<()> {
    let mut rows = sandboxes::Entity::update_many()
        .col_expr(sandboxes::Column::State, Expr::value(SandboxState::Ending))
        .col_expr(sandboxes::Column::Message, Expr::value(why))
        .filter(sandboxes::Column::State.is_in([SandboxState::Waiting, SandboxState::Running]));
    if let Some(id) = id {
        rows = rows.filter(sandboxes::Column::Id.eq(id));
    }
    rows.exec(&**tx).await?;
    Ok(())
}

fn still_there(row: &sandboxes::Model) -> Result<()> {
    match row.state {
        SandboxState::Waiting | SandboxState::Running => Ok(()),
        _ => Err(Error::conflict("This sandbox has ended. Make a new one.")),
    }
}

/// What to do in a sandbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Work {
    /// Runs in `/bin/sh`.
    Command {
        command: String,
        seconds: i64,
    },
    /// `content` is base64.
    Write {
        path: String,
        content: String,
    },
    Read {
        path: String,
    },
}

impl Work {
    pub fn write(path: impl Into<String>, content: &[u8]) -> Self {
        Self::Write { path: path.into(), content: BASE64_STANDARD.encode(content) }
    }

    fn kind(&self) -> SandboxRunKind {
        match self {
            Self::Command { .. } => SandboxRunKind::Command,
            Self::Write { .. } => SandboxRunKind::Write,
            Self::Read { .. } => SandboxRunKind::Read,
        }
    }

    fn seconds(&self) -> i64 {
        if let Self::Command { seconds, .. } = self { *seconds } else { FILE_SECONDS }
    }

    /// The command, or the whole path of the file.
    fn what(&self) -> Result<String> {
        match self {
            Self::Command { command, seconds } => {
                let wrong = |message: &str| Err(Error::invalid("command", message));
                if !(1..=LONGEST_RUN).contains(seconds) {
                    let message = format!("Choose between 1 and {LONGEST_RUN} seconds.");
                    return Err(Error::invalid("seconds", message));
                }
                if command.trim().is_empty() {
                    return wrong("The command is empty.");
                }
                if command.len() > LONGEST_COMMAND {
                    return wrong("The command is too long. Write it into a file and run that.");
                }
                if command.contains('\0') {
                    return wrong("The command has a zero byte, which Linux refuses.");
                }
                Ok(command.clone())
            }
            Self::Write { path, .. } | Self::Read { path } => {
                let wrong = |message: &str| Err(Error::invalid("path", message));
                if path.is_empty() || path.ends_with('/') {
                    return wrong("Give the path of a file.");
                }
                if path.len() > LONGEST_PATH || path.contains('\0') {
                    return wrong("This path is too long, or has a zero byte.");
                }
                Ok(if path.starts_with('/') { path.clone() } else { format!("{FOLDER}/{path}") })
            }
        }
    }

    /// The size of the file to write.
    fn size(&self) -> Result<Option<usize>> {
        let Self::Write { content, .. } = self else { return Ok(None) };
        let content = BASE64_STANDARD.decode(content);
        let content = content.map_err(|_| Error::invalid("content", "This is not base64."))?;
        if content.len() > LARGEST_FILE {
            let message = "A file can have 1 MB. Write it in parts and join them with a command.";
            return Err(Error::invalid("content", message));
        }
        Ok(Some(content.len()))
    }
}

/// Runs a command in a sandbox, or writes or reads a file there. Gives back the ID of the run.
#[derive(Serialize, Deserialize)]
pub struct RunInSandbox {
    id: String,
    pub sandbox_id: String,
    pub work: Work,
}

impl RunInSandbox {
    pub fn new(sandbox_id: impl Into<String>, work: Work) -> Self {
        Self { id: new_id("run"), sandbox_id: sandbox_id.into(), work }
    }
}

register_action!(RunInSandbox);

#[async_trait]
impl Action for RunInSandbox {
    const NAME: &'static str = "sandboxes.run";
    const PERMISSION: &'static str = "sandboxes.run";
    /// That is what a sandbox is for. A person approved it if it has internet.
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find(&**tx, &self.sandbox_id).await?.team_id, &self.sandbox_id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        still_there(&find(&**tx, &self.sandbox_id).await?)?;
        let waiting = sandbox_runs::Entity::find()
            .filter(sandbox_runs::Column::SandboxId.eq(&self.sandbox_id))
            .filter(sandbox_runs::Column::State.is_in(OPEN_RUNS));
        if waiting.count(&**tx).await? >= MOST_WAITING {
            return Err(Error::conflict("Too much waits in this sandbox. Wait for some of it."));
        }
        // What is in a file is not written into the audit log.
        let after = json!({
            "kind": self.work.kind(),
            "what": self.work.what()?,
            "bytes": self.work.size()?,
        });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let sandbox = find(&**tx, &self.sandbox_id).await?;
        let input = match &self.work {
            Work::Write { content, .. } => Some(content.clone()),
            _ => None,
        };
        sandbox_runs::Entity::insert(sandbox_runs::ActiveModel {
            id: Set(self.id.clone()),
            sandbox_id: Set(self.sandbox_id.clone()),
            kind: Set(self.work.kind()),
            what: Set(self.work.what()?),
            input: Set(input),
            seconds: Set(self.work.seconds()),
            state: Set(SandboxRunState::Waiting),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        save_job(tx, cx, &sandbox.server_id, RUN, &self.id, Some(&sandbox.id)).await?;
        let reason = "What ran in a sandbox cannot be taken back. Stop the sandbox.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
