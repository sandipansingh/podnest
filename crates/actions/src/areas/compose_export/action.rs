//! Exporting everything, which can hold passwords. It changes nothing, but it is an action so that
//! the history says who took the files.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{environments, projects},
    kinds::EnvironmentKind,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Files, Including, NEEDS, Place, export};
use crate::{Action, Actor, ActorKind, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// The environments that an export holds.
pub async fn places(db: &impl ConnectionTrait, project: &projects::Model) -> Result<Vec<Place>> {
    let rows = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(&project.id))
        .filter(environments::Column::DeletedAt.is_null())
        .filter(environments::Column::Kind.ne(EnvironmentKind::Preview))
        .order_by_asc(environments::Column::Id)
        .all(db)
        .await?;
    let place = |environment| Place { environment, project: project.clone() };
    Ok(rows.into_iter().map(place).collect())
}

/// The files of a project with its Compose projects, and with all secret values if `secrets` is
/// set. Only for whoever just did `ExportProject`, with the same `secrets`.
pub async fn everything(cx: &Cx, project_id: &str, secrets: bool) -> Result<Files> {
    let db = cx.db.read();
    let project = find(db, project_id).await?;
    export(cx, &places(db, &project).await?, Including { stacks: true, secrets }).await
}

async fn find(db: &impl ConnectionTrait, id: &str) -> Result<projects::Model> {
    let project = projects::Entity::find_by_id(id).one(db).await?;
    let project = project.filter(|project| project.deleted_at.is_none());
    project.ok_or_else(|| Error::not_found("project"))
}

/// Checks who may have `everything` and writes it down. By itself it gives nothing out.
#[derive(Serialize, Deserialize)]
pub struct ExportProject {
    id: String,
    secrets: bool,
}

impl ExportProject {
    pub fn new(actor: &Actor, id: impl Into<String>, secrets: bool) -> Result<Self> {
        // It may not even ask: an approval by mistake would hand it the passwords.
        if actor.kind == ActorKind::Mcp {
            return Err(Error::conflict(
                "An AI cannot export Compose projects, only a person can.",
            ));
        }
        if secrets && actor.kind != ActorKind::Person {
            let message = "Only a signed-in person can export secret values, not a key.";
            return Err(Error::conflict(message));
        }
        Ok(Self { id: id.into(), secrets })
    }
}

register_action!(ExportProject);

#[async_trait]
impl Action for ExportProject {
    const NAME: &'static str = "projects.export";
    const PERMISSION: &'static str = "projects.export";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let project = find(&**tx, &self.id).await?;
        Ok(Target {
            team_id: project.team_id,
            project_id: Some(project.id.clone()),
            environment_id: None,
            kind: "project",
            id: Some(project.id),
        })
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        // Who may change a Compose file or a secret could also make an app print it.
        let mut needed = NEEDS.to_vec();
        needed.push("services.update");
        if self.secrets {
            needed.extend(["env_vars.update", "databases.update"]);
        }
        let project = find(&**tx, &self.id).await?;
        // The project itself counts too, because its own env vars are in the files. Those of the
        // team are as well, but only the ones that its services get and could print anyway.
        let mut targets = vec![self.target(tx).await?];
        for place in places(&**tx, &project).await? {
            targets.push(place.target("environment", &place.environment.id));
        }
        let all = targets
            .iter()
            .flat_map(|target| needed.iter().map(|name| ((*name).to_owned(), target.clone())));
        Ok(all.collect())
    }

    async fn preview(&self, _: &WriteTx) -> Result<Change> {
        let warning = if self.secrets {
            "The files hold all passwords and other secrets of the project. Keep them private."
        } else {
            "The files of Compose projects are in it, and someone may have typed a password there."
        };
        Ok(Change {
            after: json!({ "with_secret_values": self.secrets }),
            warnings: vec![warning.to_owned()],
            ..Default::default()
        })
    }

    async fn apply(&self, _: &Cx, _: &WriteTx) -> Result<(Ref, Undo)> {
        let reason = "Files that were taken out cannot be taken back.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
