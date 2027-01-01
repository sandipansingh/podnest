//! GitHub Actions jobs on own servers.
//!
//! A job runs whatever the repository says, so this is only for the first team, and `engine` gives
//! each job a container that is thrown away. What a person set up and what `engine` found are kept
//! apart, because only the first is a change that somebody makes.

#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, settings},
    kinds::ConnectionKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo,
    areas::{
        connections::{find_in_team, target_of},
        repo_ids::Known,
    },
    instance_team, register_action,
};

pub const PERMISSION: &str = "ci_runners.update";
/// GitHub allows 5,000 questions an hour, and a busy repository needs about a fifth of them.
const MOST: usize = 5;
const MOST_AT_ONCE: u32 = 10;
/// GitHub's program alone needs about 200 MB.
const LEAST_MEMORY_MB: u64 = 512;
const MOST_MEMORY_MB: u64 = 1024 * 1024;
const LEAST_CPU_MILLI: u64 = 100;
const MOST_CPU_MILLI: u64 = 256_000;

/// Every runner has these too, so that `runs-on: [self-hosted, linux, podnest]` works.
pub const USUAL_LABELS: [&str; 2] = ["self-hosted", "linux"];

/// Where what a person set up is in `settings`, followed by the ID.
const SETUP: &str = "ci_runner:";
/// The same for what `engine` found.
const STATE: &str = "ci_runner_state:";

/// Whose jobs run where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CiRunnerSetup {
    /// The connection to GitHub.
    pub connection_id: String,
    /// GitHub's full name for the repository, such as `acme/shop`.
    pub repo: String,
    /// A job runs here if its `runs-on` has this.
    #[serde(default = "label")]
    pub label: String,
    #[serde(default = "server")]
    pub server_id: String,
    /// How many jobs may run at the same time.
    #[serde(default = "at_once")]
    pub at_once: u32,
    /// For each job. One that needs more is stopped.
    #[serde(default = "memory_mb")]
    pub memory_mb: u64,
    /// For each job, in thousandths of a CPU core.
    #[serde(default = "cpu_milli")]
    pub cpu_milli: u64,
}

fn label() -> String {
    "podnest".to_owned()
}

fn server() -> String {
    LOCAL_SERVER.to_owned()
}

fn at_once() -> u32 {
    1
}

fn memory_mb() -> u64 {
    2048
}

fn cpu_milli() -> u64 {
    2000
}

/// What `engine` found when it last looked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Where its containers are. It differs from the setup until those on the old server are gone.
    pub server_id: Option<String>,
    /// The address range of the jobs' network.
    pub subnet: Option<String>,
    /// When GitHub's program was fetched, in milliseconds.
    pub image_at: Option<i64>,
    /// How many containers there are, also those that still wait for their job.
    pub running: u32,
    /// Why no job can start, for people.
    pub problem: Option<String>,
    /// Whose jobs it runs, because a name at GitHub can go to somebody else.
    pub known: Option<Known>,
}

pub async fn read(db: &impl ConnectionTrait, id: &str) -> Result<Option<CiRunnerSetup>> {
    get(db, SETUP, id).await
}

/// All of them with their IDs, the oldest first.
pub async fn all(db: &impl ConnectionTrait) -> Result<Vec<(String, CiRunnerSetup)>> {
    list(db, SETUP).await
}

pub async fn state(db: &impl ConnectionTrait, id: &str) -> Result<Option<State>> {
    get(db, STATE, id).await
}

/// For `engine`. Also those of runners that a person deleted, until `engine` cleaned up after them.
pub async fn states(db: &impl ConnectionTrait) -> Result<Vec<(String, State)>> {
    list(db, STATE).await
}

/// Only for `engine`. `None` when nothing is left of it.
pub async fn save_state(tx: &WriteTx, id: &str, state: Option<&State>) -> Result<()> {
    put(tx, STATE, id, state).await
}

async fn get<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    place: &str,
    id: &str,
) -> Result<Option<T>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{place}{id}")));
    let value = row.one(db).await?.and_then(|row| row.value);
    value.map(|value| serde_json::from_value(value.0).internal()).transpose()
}

async fn list<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    place: &str,
) -> Result<Vec<(String, T)>> {
    let rows = settings::Entity::find()
        .filter(settings::Column::Key.starts_with(place))
        .order_by_asc(settings::Column::Key)
        .all(db)
        .await?;
    let read = |row: settings::Model| {
        let id = row.key.strip_prefix(place)?.to_owned();
        Some(serde_json::from_value(row.value?.0).internal().map(|value| (id, value)))
    };
    rows.into_iter().filter_map(read).collect()
}

async fn put<T: Serialize>(tx: &WriteTx, place: &str, id: &str, value: Option<&T>) -> Result<()> {
    let key = format!("{place}{id}");
    let Some(value) = value else {
        let row = settings::Entity::delete_many().filter(settings::Column::Key.eq(key));
        row.exec(&**tx).await?;
        return Ok(());
    };
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(serde_json::to_value(value).internal()?))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// Always the first team's: jobs share the server with the apps of all teams.
pub async fn target(db: &impl ConnectionTrait, id: Option<&str>) -> Result<Target> {
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "ci_runner",
        id: id.map(str::to_owned),
    })
}

/// Sets up a runner, changes it, or deletes it when `to` is empty.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangeCiRunner {
    pub id: String,
    pub to: Option<CiRunnerSetup>,
    /// It must be there already, so that a wrong ID does not make a new one.
    #[serde(default)]
    pub existing: bool,
}

impl ChangeCiRunner {
    pub fn create(setup: CiRunnerSetup) -> Self {
        Self { id: new_id("cir"), to: Some(setup), existing: false }
    }

    pub fn update(id: impl Into<String>, setup: CiRunnerSetup) -> Self {
        Self { id: id.into(), to: Some(setup), existing: true }
    }

    pub fn delete(id: impl Into<String>) -> Self {
        Self { id: id.into(), to: None, existing: true }
    }

    async fn before(&self, tx: &WriteTx) -> Result<Option<CiRunnerSetup>> {
        let before = read(&**tx, &self.id).await?;
        if self.existing && before.is_none() {
            return Err(Error::not_found("runner"));
        }
        Ok(before)
    }
}

register_action!(ChangeCiRunner);

fn shown(setup: &Option<CiRunnerSetup>) -> Value {
    json!({ "runner": setup })
}

#[async_trait]
impl Action for ChangeCiRunner {
    const NAME: &'static str = "ci_runners.change";
    const PERMISSION: &'static str = PERMISSION;
    // It lets everyone who can push to a repository run programs on the server.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, Some(&self.id)).await
    }

    /// Its jobs hold the code that the connection opens, as with the source of an app.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let before = self.before(tx).await?;
        let same = |now: &&CiRunnerSetup, to: &CiRunnerSetup| {
            (&now.connection_id, &now.repo) == (&to.connection_id, &to.repo)
        };
        Ok(match &self.to {
            Some(to) if before.as_ref().filter(|now| same(now, to)).is_none() => {
                let team_id = instance_team(&**tx).await?;
                vec![("connections.read".to_owned(), target_of(&team_id, &to.connection_id))]
            }
            _ => Vec::new(),
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = self.before(tx).await?;
        let warnings = match &self.to {
            None => vec!["Its jobs that run now are stopped.".to_owned()],
            Some(to) => {
                let server = check(tx, &self.id, to).await?;
                vec![
                    format!(
                        "Everyone who can push to {} can run their own programs on the server {}. \
                         Each job gets a container of its own, which is deleted afterwards.",
                        to.repo, server
                    ),
                    "Jobs that need Docker fail, and so do jobs for pull requests from forks."
                        .to_owned(),
                ]
            }
        };
        Ok(Change { before: shown(&before), after: shown(&self.to), warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Self::Output, Undo)> {
        let before = self.before(tx).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "id": self.id, "to": before }),
            expects: shown(&self.to),
        };
        put(tx, SETUP, &self.id, self.to.as_ref()).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Returns the server's name.
async fn check(tx: &WriteTx, id: &str, to: &CiRunnerSetup) -> Result<String> {
    let team_id = instance_team(&**tx).await?;
    let connection = find_in_team(&**tx, &team_id, &to.connection_id).await?;
    if (connection.kind, connection.provider.as_str()) != (ConnectionKind::Git, "github") {
        return Err(Error::invalid("connection_id", "This works only with a GitHub connection."));
    }
    let plain = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    if !to.repo.split_once('/').is_some_and(|(owner, name)| plain(owner) && plain(name)) {
        let message = "Give the repository's full name, such as acme/shop.";
        return Err(Error::invalid("repo", message));
    }
    if !plain(&to.label) || to.label.len() > 50 {
        let message = "A label has up to 50 letters, digits, - and _.";
        return Err(Error::invalid("label", message));
    }
    if USUAL_LABELS.iter().any(|usual| usual.eq_ignore_ascii_case(&to.label)) {
        let message = "Every runner has this label. Choose one that only your jobs name.";
        return Err(Error::invalid("label", message));
    }
    within("at_once", to.at_once.into(), 1, MOST_AT_ONCE.into())?;
    within("memory_mb", to.memory_mb, LEAST_MEMORY_MB, MOST_MEMORY_MB)?;
    within("cpu_milli", to.cpu_milli, LEAST_CPU_MILLI, MOST_CPU_MILLI)?;
    let server = servers::Entity::find_by_id(&to.server_id).one(&**tx).await?;
    let server = server.ok_or_else(|| Error::not_found("server"))?;

    let others: Vec<_> = all(&**tx).await?.into_iter().filter(|(other, _)| other != id).collect();
    if others.len() >= MOST {
        return Err(Error::conflict(format!("There can be at most {MOST} runners.")));
    }
    let twice = |other: &CiRunnerSetup| {
        other.repo.eq_ignore_ascii_case(&to.repo) && other.label.eq_ignore_ascii_case(&to.label)
    };
    if others.iter().any(|(_, other)| twice(other)) {
        let message = "This repository already has a runner with this label.";
        return Err(Error::conflict(message));
    }
    Ok(server.name)
}

fn within(field: &str, value: u64, least: u64, most: u64) -> Result<()> {
    if (least..=most).contains(&value) {
        return Ok(());
    }
    Err(Error::invalid(field, format!("Choose a number from {least} to {most}.")))
}
