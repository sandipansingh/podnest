//! Looks for new commits by itself, for apps whose Git host cannot send Podnest a message. Off by
//! default.
//!
//! `engine` asks the host, see its `git_polls`. What it finds goes the way of a push, so all rules for
//! pushes count here too.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{services, settings},
    kinds::{EnvironmentKind, ServiceKind, SourceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::{
        deploy_keys,
        environments::Place,
        services::{Found, SourceSpec, is_by_hand},
    },
    register_action,
};

/// Each divides the next one, so apps with the same code can share one question.
pub const MINUTES: [u32; 3] = [5, 15, 60];

/// Each app that looks has a row in `settings` with this and the ID of the service. The other one
/// holds what the last look found. `purge` removes both, because they end in the ID.
const RULE: &str = "git_polls:";
const LOOKED: &str = "git_polls_looked:";

/// What the last look found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Looked {
    pub at: i64,
    /// Which code it was. With another branch or repository, the rest says nothing any more.
    pub place: String,
    /// The newest commit, or a mark for all tags. Empty if no look worked yet.
    pub seen: Option<String>,
    /// How many looks in a row did not work.
    pub fails: u32,
    /// Why the last one did not work.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poll {
    pub every_minutes: u32,
    pub looked: Option<Looked>,
}

/// The minutes between two looks. `None` if the app does not look.
pub async fn rule(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<u32>> {
    read(db, RULE, service_id).await
}

pub async fn last(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Looked>> {
    read(db, LOOKED, service_id).await
}

/// The copy of an app looks as often. What the last look found says nothing about it. Whoever makes
/// the copy needs what [`SetGitPoll`] needs.
pub async fn copy(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    save(tx, RULE, to, rule(&**tx, from).await?.as_ref()).await
}

/// All services that look, by their ID.
pub async fn all(db: &impl ConnectionTrait) -> Result<BTreeMap<String, Poll>> {
    let rules = rows::<u32>(db, RULE).await?;
    if rules.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut looked = rows::<Looked>(db, LOOKED).await?;
    let poll = |(id, every_minutes)| {
        let looked = looked.remove(&id);
        (id, Poll { every_minutes, looked })
    };
    Ok(rules.into_iter().map(poll).collect())
}

/// Only for `engine`, which sees it. Nobody changes this, so it is not an action.
pub async fn save_looked(tx: &WriteTx, service_id: &str, looked: &Looked) -> Result<()> {
    save(tx, LOOKED, service_id, Some(looked)).await
}

async fn rows<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    start: &str,
) -> Result<BTreeMap<String, T>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(start));
    let mut found = BTreeMap::new();
    for row in rows.all(db).await? {
        // For the database, `_` is any character.
        let (Some(id), Some(value)) = (row.key.strip_prefix(start), row.value) else { continue };
        found.insert(id.to_owned(), serde_json::from_value(value.0).internal()?);
    }
    Ok(found)
}

async fn read<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    start: &str,
    service_id: &str,
) -> Result<Option<T>> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{start}{service_id}")))
        .one(db)
        .await?;
    row.and_then(|row| row.value)
        .map(|value| serde_json::from_value(value.0))
        .transpose()
        .internal()
}

async fn save<T: Serialize>(
    tx: &WriteTx,
    start: &str,
    service_id: &str,
    value: Option<&T>,
) -> Result<()> {
    let key = format!("{start}{service_id}");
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

/// Why Podnest cannot look for new commits of this service, if it cannot.
pub fn why_not(place: &Place, source: Option<&SourceSpec>) -> Option<&'static str> {
    if place.environment.kind == EnvironmentKind::Preview {
        return Some("A preview gets its new versions from its pull request or branch.");
    }
    let from_git = source.is_some_and(|source| {
        matches!(source.kind, SourceKind::Git | SourceKind::Github)
            && source.repo.is_some()
            // Such as the code of a fork, which a person has to look at first.
            && !source.branch.as_ref().is_some_and(|branch| branch.starts_with("refs/"))
    });
    (!from_git).then_some("Podnest can only look for new commits on a branch of a Git repository.")
}

/// What a look has to know about a service. The settings of a Compose project can be megabytes, and a
/// round is every minute, so they are left out.
pub struct Follower {
    pub server_id: String,
    pub team_id: String,
    pub source: SourceSpec,
    /// The public half. With another key, the host may answer something else.
    pub deploy_key: Option<String>,
}

impl Follower {
    /// `None` if Podnest cannot or should not look for it, or if it is in the bin.
    pub async fn find(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Self>> {
        let row = services::Entity::find_by_id(service_id)
            .filter(services::Column::DeletedAt.is_null())
            .select_only()
            .columns([services::Column::EnvironmentId, services::Column::ServerId])
            .column(services::Column::Kind)
            .into_tuple::<(String, String, ServiceKind)>();
        let Some((environment_id, server_id, kind)) = row.one(db).await? else { return Ok(None) };
        if kind == ServiceKind::App {
            let app = services::Entity::find_by_id(service_id).one(db).await?;
            // What is new stays unseen, so that it is found when the app gets pushes again.
            if app.is_none_or(|app| is_by_hand(&app)) {
                return Ok(None);
            }
        }
        // It can be deleted for good right now, and that must not stop the looks of others.
        let Ok(place) = Place::find(db, &environment_id).await else { return Ok(None) };
        let source = SourceSpec::find(db, service_id).await?;
        if !place.is_active() || why_not(&place, source.as_ref()).is_some() {
            return Ok(None);
        }
        let team_id = place.project.team_id;
        let deploy_key = deploy_keys::of(db, service_id).await?.map(|key| key.public_key);
        Ok(source.map(|source| Self { server_id, team_id, source, deploy_key }))
    }
}

/// What else somebody needs to give a service other code. While Podnest looks for new commits, that
/// code goes live without another step.
pub(crate) async fn needs_for_code(
    db: &impl ConnectionTrait,
    found: &Found,
) -> Result<Option<(String, Target)>> {
    let looks = rule(db, &found.service.id).await?.is_some();
    Ok(looks.then(|| ("deploys.create".to_owned(), found.target())))
}

#[derive(Debug, Serialize)]
pub struct PollState {
    pub every_minutes: Option<u32>,
}

/// Lets Podnest look for new commits of a service, or not any more.
#[derive(Debug, Serialize, Deserialize)]
pub struct SetGitPoll {
    pub service_id: String,
    /// Empty switches it off.
    pub every_minutes: Option<u32>,
}

register_action!(SetGitPoll);

fn shown(every_minutes: Option<u32>) -> Value {
    json!({ "look_for_commits_every_minutes": every_minutes })
}

#[async_trait]
impl Action for SetGitPoll {
    const NAME: &'static str = "git_polls.set";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = PollState;

    /// With it, new code goes live without a person.
    fn risk(&self) -> Risk {
        if self.every_minutes.is_some() { Self::RISK } else { Risk::Safe }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(match self.every_minutes {
            Some(_) => vec![("deploys.create".to_owned(), self.target(tx).await?)],
            None => vec![],
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        if let Some(minutes) = self.every_minutes {
            if !MINUTES.contains(&minutes) {
                let message = "Podnest can look every 5, 15 or 60 minutes.";
                return Err(Error::invalid("every_minutes", message));
            }
            let source = SourceSpec::find(&**tx, &self.service_id).await?;
            if let Some(why) = why_not(&found.place, source.as_ref()) {
                return Err(Error::conflict(why));
            }
        }
        Ok(Change {
            before: shown(rule(&**tx, &self.service_id).await?),
            after: shown(self.every_minutes),
            ..Default::default()
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(PollState, Undo)> {
        let before = rule(&**tx, &self.service_id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "every_minutes": before }),
            expects: shown(self.every_minutes),
        };
        save(tx, RULE, &self.service_id, self.every_minutes.as_ref()).await?;
        if self.every_minutes.is_none() {
            save::<Looked>(tx, LOOKED, &self.service_id, None).await?;
        }
        Ok((PollState { every_minutes: self.every_minutes }, undo))
    }
}

#[cfg(test)]
mod tests;
