//! Environments of a project, such as "production" and "staging".

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{environments, projects, services},
    kinds::EnvironmentKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryFilter,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        projects::{move_services, same_time, services_in},
        teams::limits,
    },
    register_action,
};

/// An environment with the project and team around it.
#[derive(Clone, Debug)]
pub struct Place {
    pub environment: environments::Model,
    pub project: projects::Model,
}

impl Place {
    /// Also finds what is in the bin.
    pub async fn find(db: &impl ConnectionTrait, environment_id: &str) -> Result<Self> {
        let missing = || Error::not_found("environment");
        let environment = environments::Entity::find_by_id(environment_id).one(db).await?;
        let environment = environment.ok_or_else(missing)?;
        let project = projects::Entity::find_by_id(&environment.project_id).one(db).await?;
        Ok(Self { environment, project: project.ok_or_else(missing)? })
    }

    pub fn is_active(&self) -> bool {
        self.environment.deleted_at.is_none() && self.project.deleted_at.is_none()
    }

    pub async fn find_active(db: &impl ConnectionTrait, environment_id: &str) -> Result<Self> {
        let place = Self::find(db, environment_id).await?;
        if place.is_active() { Ok(place) } else { Err(Error::not_found("environment")) }
    }

    pub fn target(&self, kind: &'static str, id: impl Into<String>) -> Target {
        Target {
            team_id: self.project.team_id.clone(),
            project_id: Some(self.project.id.clone()),
            environment_id: Some(self.environment.id.clone()),
            kind,
            id: Some(id.into()),
        }
    }

    fn own_target(&self) -> Target {
        self.target("environment", &self.environment.id)
    }
}

#[derive(Serialize, Deserialize)]
pub struct CreateEnvironment {
    id: String,
    pub project_id: String,
    pub name: String,
}

impl CreateEnvironment {
    pub fn new(project_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: new_id("env"), project_id: project_id.into(), name: name.into() }
    }
}

register_action!(CreateEnvironment);

#[async_trait]
impl Action for CreateEnvironment {
    const NAME: &'static str = "environments.create";
    const PERMISSION: &'static str = "environments.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let project = projects::Entity::find_by_id(&self.project_id).one(&**tx).await?;
        let project = project.filter(|project| project.deleted_at.is_none());
        let project = project.ok_or_else(|| Error::not_found("project"))?;
        Ok(Target {
            team_id: project.team_id,
            project_id: Some(project.id),
            environment_id: None,
            kind: "environment",
            id: Some(self.id.clone()),
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let name = free_name(tx, &self.project_id, &self.name, &self.id).await?;
        Ok(Change { after: json!({ "name": name }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = environments::ActiveModel {
            id: Set(self.id.clone()),
            project_id: Set(self.project_id.clone()),
            name: Set(free_name(tx, &self.project_id, &self.name, &self.id).await?),
            kind: Set(EnvironmentKind::Standard),
            ..Default::default()
        };
        environments::Entity::insert(row).exec_without_returning(&**tx).await?;
        let expects = describe(tx, &Place::find(&**tx, &self.id).await?).await?;
        let args = json!({ "id": self.id });
        let undo = Undo::Run { action: DeleteEnvironment::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

#[derive(Serialize, Deserialize)]
pub struct RenameEnvironment {
    pub id: String,
    pub name: String,
}

register_action!(RenameEnvironment);

#[async_trait]
impl Action for RenameEnvironment {
    const NAME: &'static str = "environments.rename";
    const PERMISSION: &'static str = "environments.update";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Place::find_active(&**tx, &self.id).await?.own_target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let environment = Place::find_active(&**tx, &self.id).await?.environment;
        let name = free_name(tx, &environment.project_id, &self.name, &self.id).await?;
        let before = json!({ "name": environment.name });
        Ok(Change { before, after: json!({ "name": name }), warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let environment = Place::find_active(&**tx, &self.id).await?.environment;
        let name = free_name(tx, &environment.project_id, &self.name, &self.id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "id": self.id, "name": environment.name }),
            expects: json!({ "name": name }),
        };
        let mut row = environment.into_active_model();
        row.name = Set(name);
        row.update(&**tx).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Moves an environment and everything in it to the bin.
#[derive(Serialize, Deserialize)]
pub struct DeleteEnvironment {
    pub id: String,
}

register_action!(DeleteEnvironment);

#[async_trait]
impl Action for DeleteEnvironment {
    const NAME: &'static str = "environments.delete";
    const PERMISSION: &'static str = "environments.delete";
    const RISK: Risk = Risk::Risky;
    const AI_MAY_BE_ALLOWED: bool = true;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Place::find_active(&**tx, &self.id).await?.own_target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let place = Place::find_active(&**tx, &self.id).await?;
        if place.environment.kind == EnvironmentKind::Production {
            return Err(Error::conflict(
                "Every project keeps its production environment. Delete the project instead.",
            ));
        }
        let before = describe(tx, &place).await?;
        let mut after = before.clone();
        after["in_bin"] = json!(true);
        let warnings = match before["services"].as_u64() {
            None | Some(0) => Vec::new(),
            Some(count) => vec![format!("Services in it that stop: {count}.")],
        };
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        move_to(cx, tx, &self.id, Some(cx.clock.now_ms()), RestoreEnvironment::NAME).await
    }
}

#[derive(Serialize, Deserialize)]
pub struct RestoreEnvironment {
    pub id: String,
}

register_action!(RestoreEnvironment);

#[async_trait]
impl Action for RestoreEnvironment {
    const NAME: &'static str = "environments.restore";
    const PERMISSION: &'static str = "environments.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Place::find(&**tx, &self.id).await?.own_target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let place = Place::find(&**tx, &self.id).await?;
        if place.environment.deleted_at.is_none() {
            return Err(Error::conflict("This environment is not in the bin."));
        }
        if place.project.deleted_at.is_some() {
            return Err(Error::conflict("Its project is in the bin. Restore the project first."));
        }
        free_name(tx, &place.project.id, &place.environment.name, &self.id).await?;
        let before = describe(tx, &place).await?;
        let mut after = before.clone();
        after["in_bin"] = json!(false);
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let done = move_to(cx, tx, &self.id, None, DeleteEnvironment::NAME).await?;
        limits::hold(tx, &self.id, None).await?;
        Ok(done)
    }
}

async fn move_to(
    cx: &Cx,
    tx: &WriteTx,
    id: &str,
    to: Option<i64>,
    back: &'static str,
) -> Result<(Ref, Undo)> {
    let environment = Place::find(&**tx, id).await?.environment;
    move_services(cx, tx, services_in([id]), environment.deleted_at, to).await?;
    let mut row = environment.into_active_model();
    row.deleted_at = Set(to);
    row.update(&**tx).await?;
    let expects = describe(tx, &Place::find(&**tx, id).await?).await?;
    let undo = Undo::Run { action: back, args: json!({ "id": id }), expects };
    Ok((Ref { id: id.to_owned() }, undo))
}

pub(crate) async fn describe(tx: &WriteTx, place: &Place) -> Result<Value> {
    let services = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(&*place.environment.id))
        .filter(same_time(services::Column::DeletedAt, place.environment.deleted_at))
        .count(&**tx)
        .await?;
    let in_bin = place.environment.deleted_at.is_some();
    Ok(json!({ "name": place.environment.name, "services": services, "in_bin": in_bin }))
}

/// Checks the name. Capitals do not make it different, because people would mix them up.
pub(crate) async fn free_name(
    tx: &WriteTx,
    project_id: &str,
    name: &str,
    own_id: &str,
) -> Result<String> {
    let name = clean_name(name)?;
    let others = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project_id))
        .filter(environments::Column::DeletedAt.is_null())
        .filter(environments::Column::Id.ne(own_id))
        .all(&**tx)
        .await?;
    if others.iter().any(|other| other.name.to_lowercase() == name.to_lowercase()) {
        let message = format!("This project already has an environment \"{name}\".");
        return Err(Error::conflict(message));
    }
    Ok(name)
}
