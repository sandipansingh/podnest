//! Places that hear only about some apps or projects of their team, not about all of it.
//!
//! A chosen app that is deleted stays chosen. Otherwise the place would suddenly hear about the
//! whole team, and it could not come back with the app.

use std::collections::{BTreeMap, BTreeSet};

use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{environments, previews, projects, services, settings},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect,
    },
    values::Json,
};
use serde_json::json;

use crate::{Target, areas::services::Found};

const MOST: usize = 100;

/// Each place that is not for the whole team has a row in `settings` with this and its ID.
const KEY: &str = "notifications.only:";

fn key(target_id: &str) -> String {
    format!("{KEY}{target_id}")
}

/// The IDs of the apps and projects of one place. Empty means the whole team.
pub async fn of(db: &impl ConnectionTrait, target_id: &str) -> Result<Vec<String>> {
    Ok(of_all(db, [target_id]).await?.remove(target_id).unwrap_or_default())
}

/// The same for many places, by their ID. Those for the whole team are left out.
pub async fn of_all(
    db: &impl ConnectionTrait,
    target_ids: impl IntoIterator<Item = &str>,
) -> Result<BTreeMap<String, Vec<String>>> {
    let keys = target_ids.into_iter().map(key);
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    let read = |row: settings::Model| {
        let id = row.key.strip_prefix(KEY).unwrap_or_default().to_owned();
        Ok((id, serde_json::from_value(row.value.unwrap_or_default().0).internal()?))
    };
    rows.into_iter().map(read).collect()
}

pub async fn save(tx: &WriteTx, target_id: &str, only: &[String]) -> Result<()> {
    let row = settings::Column::Key.eq(key(target_id));
    settings::Entity::delete_many().filter(row).exec(&**tx).await?;
    if only.is_empty() {
        return Ok(());
    }
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key(target_id)),
        value: Set(Some(Json(json!(only)))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// Everything that a message about this service is about: itself, its project, and the app that it
/// is a preview of.
pub(super) async fn about(tx: &WriteTx, service_id: &str) -> Result<BTreeSet<String>> {
    let mut about = BTreeSet::from([service_id.to_owned()]);
    let Some(service) = services::Entity::find_by_id(service_id).one(&**tx).await? else {
        return Ok(about);
    };
    let place = environments::Entity::find_by_id(&service.environment_id).one(&**tx).await?;
    about.extend(place.map(|environment| environment.project_id));
    let previewed: Vec<String> = previews::Entity::find()
        .select_only()
        .column(previews::Column::ServiceId)
        .filter(previews::Column::EnvironmentId.eq(&service.environment_id))
        .into_tuple()
        .all(&**tx)
        .await?;
    about.extend(previewed);
    Ok(about)
}

/// The same IDs in one order, each once.
pub(super) fn tidy(only: &[String]) -> Vec<String> {
    only.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect()
}

/// An app or project that is chosen now.
pub(super) struct Chosen {
    name: String,
    permission: &'static str,
    target: Target,
}

impl Chosen {
    /// Whoever chooses an app must be allowed to see it.
    pub fn need(self) -> (String, Target) {
        (self.permission.to_owned(), self.target)
    }
}

/// Finds what `only` holds beyond `before`. `again` is for an undo, which leaves out what was
/// deleted since.
pub(super) async fn chosen(
    tx: &WriteTx,
    team_id: &str,
    only: &[String],
    before: &[String],
    again: bool,
) -> Result<Vec<Chosen>> {
    let only = tidy(only);
    if only.len() > MOST {
        return Err(Error::invalid("only", format!("Choose {MOST} apps and projects at most.")));
    }
    let mut all = Vec::new();
    for id in only.iter().filter(|id| !before.contains(id)) {
        match find(tx, team_id, id).await? {
            Some(chosen) => all.push(chosen),
            None if again => {}
            None => return Err(Error::not_found("app or project")),
        }
    }
    Ok(all)
}

async fn find(tx: &WriteTx, team_id: &str, id: &str) -> Result<Option<Chosen>> {
    let project = projects::Entity::find_by_id(id)
        .filter(projects::Column::DeletedAt.is_null())
        .one(&**tx)
        .await?;
    let found = match project {
        Some(project) => Chosen {
            name: format!("the project {}", project.name),
            permission: "projects.read",
            target: Target {
                team_id: project.team_id,
                project_id: Some(project.id.clone()),
                environment_id: None,
                kind: "project",
                id: Some(project.id),
            },
        },
        None => match Found::find_active(&**tx, id).await {
            Ok(found) => Chosen {
                target: found.target(),
                permission: "services.read",
                name: found.service.name,
            },
            Err(Error::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(error),
        },
    };
    // Messages of another team never come here, and nobody may find out that it exists.
    Ok((found.target.team_id == team_id).then_some(found))
}

/// What a person who approves it should know. It names only what is chosen now, because whoever
/// changes it may not see what somebody else chose before.
pub(super) fn explain(only: &[String], chosen: &[Chosen]) -> String {
    let only = tidy(only);
    if only.is_empty() {
        return "It gets messages about the whole team.".to_owned();
    }
    let mut names: Vec<_> = chosen.iter().map(|chosen| chosen.name.clone()).collect();
    match only.len().saturating_sub(names.len()) {
        0 => {}
        1 => names.push("one more that was chosen before".to_owned()),
        more => names.push(format!("{more} more that were chosen before")),
    }
    format!("It gets messages only about {}.", names.join(", "))
}
