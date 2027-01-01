//! Deploys a push only after the tests of its commit passed at the Git host. Off by default.
//!
//! `engine` looks at the tests, see its `git::waits`. A person who presses Deploy does not wait.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{deploys, settings},
    kinds::SourceKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::services::{Found, SourceSpec},
    register_action,
};

pub mod apps;

/// How long Podnest looks at the tests of one commit.
pub const LOOKS_MS: i64 = 2 * 60 * 60 * 1000;
/// How long a commit may be without any test before Podnest believes that it has none.
pub const NONE_AFTER_MS: i64 = 3 * 60 * 1000;

/// Each app that waits has a row in `settings` with this and the ID of the service. The other one
/// holds the version that waits now. `purge` removes both, because they end in the ID.
const RULE: &str = "deploy_waits:";
const NOW: &str = "deploy_waits_now:";

/// How an app waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Whether a commit without any test is deployed.
    pub without_tests: bool,
}

/// The version that is not deployed yet, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub commit: String,
    pub message: Option<String>,
    pub since: i64,
    pub state: HeldState,
    /// The tests that are the reason.
    pub tests: Vec<Test>,
    /// Why the host could not be asked.
    pub problem: Option<String>,
    /// Podnest looks again until then. Empty if it stopped.
    pub until: Option<i64>,
    /// The number of the app's newest deploy when the wait began. A commit can have older ones, such
    /// as after a forced push.
    pub after: i64,
    /// How many tests there were if all of them passed. See `may_deploy` in `engine`.
    pub passed: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeldState {
    /// Some tests still run.
    Running,
    Failed,
    /// There is no test.
    NoTests,
    /// The host does not say it.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Test {
    pub name: String,
    pub url: Option<String>,
}

/// `None` if the app does not wait.
pub async fn rule(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Rule>> {
    read(db, RULE, service_id).await
}

/// The version that waits. Once somebody deployed it, it does not wait any more.
pub async fn held(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Held>> {
    let Some(held) = read::<Held>(db, NOW, service_id).await? else { return Ok(None) };
    let deployed = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::CommitSha.eq(&held.commit))
        .filter(deploys::Column::Number.gt(held.after))
        .one(db)
        .await?;
    Ok(deployed.is_none().then_some(held))
}

/// The number of the newest deploy of a service, or 0.
pub async fn newest_number(db: &impl ConnectionTrait, service_id: &str) -> Result<i64> {
    let newest = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .order_by_desc(deploys::Column::Number)
        .one(db)
        .await?;
    Ok(newest.map_or(0, |deploy| deploy.number))
}

/// Only for `engine`, which sees it. Nobody changes this, so it is not an action.
pub async fn save_held(cx: &Cx, service_id: &str, held: Option<&Held>) -> Result<()> {
    if read::<Held>(cx.db.read(), NOW, service_id).await?.as_ref() == held {
        return Ok(());
    }
    let tx = cx.db.begin_write().await?;
    save(&tx, NOW, service_id, held).await?;
    tx.commit().await
}

/// Only for actions that make a copy of a service: a copy that deploys what the original holds back
/// would be a surprise.
pub async fn copy(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    save(tx, RULE, to, rule(&**tx, from).await?.as_ref()).await
}

async fn read<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    key: &str,
    service_id: &str,
) -> Result<Option<T>> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{key}{service_id}")))
        .one(db)
        .await?;
    row.and_then(|row| row.value)
        .map(|value| serde_json::from_value(value.0))
        .transpose()
        .internal()
}

async fn save<T: Serialize>(
    tx: &WriteTx,
    key: &str,
    service_id: &str,
    value: Option<&T>,
) -> Result<()> {
    let key = format!("{key}{service_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
    if let Some(value) = value {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(json!(value)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// Whether Podnest can read the tests of this code.
pub fn is_possible(source: Option<&SourceSpec>) -> bool {
    source.is_some_and(|source| {
        source.kind == SourceKind::Github && source.connection_id.is_some() && source.repo.is_some()
    })
}

#[derive(Debug, Serialize)]
pub struct WaitState {
    pub on: bool,
    pub without_tests: bool,
}

/// Lets the pushes of an app wait for their tests, or not any more.
#[derive(Debug, Serialize, Deserialize)]
pub struct SetDeployWait {
    pub service_id: String,
    pub on: bool,
    /// Whether a commit without any test is deployed.
    pub without_tests: bool,
}

register_action!(SetDeployWait);

fn shown(rule: Option<Rule>) -> serde_json::Value {
    json!({
        "wait_for_tests": rule.is_some(),
        "deploy_without_tests": rule.is_some_and(|rule| rule.without_tests),
    })
}

impl SetDeployWait {
    fn rule(&self) -> Option<Rule> {
        self.on.then_some(Rule { without_tests: self.without_tests })
    }
}

#[async_trait]
impl Action for SetDeployWait {
    const NAME: &'static str = "deploy_waits.set";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = WaitState;

    /// Without it, code that failed its tests can go live.
    fn risk(&self) -> Risk {
        if self.on && !self.without_tests { Self::RISK } else { Risk::Risky }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        Found::find_active(&**tx, &self.service_id).await?;
        let source = SourceSpec::find(&**tx, &self.service_id).await?;
        if self.on && !is_possible(source.as_ref()) {
            return Err(Error::conflict(
                "Podnest can only read the tests of an app that comes from a GitHub connection.",
            ));
        }
        let mut warnings = Vec::new();
        if !self.on
            && let Some(held) = held(&**tx, &self.service_id).await?
            && held.until.is_some()
        {
            warnings.push(format!(
                "The version {} waits for its tests and is deployed now.",
                held.commit.chars().take(7).collect::<String>()
            ));
        }
        Ok(Change {
            before: shown(rule(&**tx, &self.service_id).await?),
            after: shown(self.rule()),
            warnings,
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(WaitState, Undo)> {
        let before = rule(&**tx, &self.service_id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "service_id": self.service_id,
                "on": before.is_some(),
                "without_tests": before.is_some_and(|rule| rule.without_tests),
            }),
            expects: shown(self.rule()),
        };
        save(tx, RULE, &self.service_id, self.rule().as_ref()).await?;
        if !self.on {
            save::<Held>(tx, NOW, &self.service_id, None).await?;
        }
        let without_tests = self.rule().is_some_and(|rule| rule.without_tests);
        Ok((WaitState { on: self.on, without_tests }, undo))
    }
}

#[cfg(test)]
mod tests;
