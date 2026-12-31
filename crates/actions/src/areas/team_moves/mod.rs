//! Moving a project to another team.
#[cfg(test)]
mod tests;
use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{deploys, projects},
    kinds::ServiceKind,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait, sea_query::Expr},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Actor, Change, Cx, Ref, Risk, Target, Undo, areas::projects as projects_area,
    register_action,
};

#[derive(Clone, Debug, Default, Serialize)]
pub struct Look {
    pub blockers: Vec<String>,
    pub prepare: Option<Prepare>,
    pub preparing: bool,
    pub stays: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Prepare {
    pub versions: usize,
    pub networks: usize,
}
pub async fn look(cx: &Cx, actor: &Actor, action: &MoveProject) -> Result<Look> {
    let tx = cx.db.begin_write().await?;
    crate::run::check(cx, &tx, actor, action).await.map_err(crate::run::Stop::into_error)?;
    Ok(Look::default())
}
pub async fn versions_to_remove(
    _cx: &Cx,
    _db: &impl ConnectionTrait,
    _project_id: &str,
) -> Result<Vec<deploys::Model>> {
    Ok(Vec::new())
}
pub async fn forget_version(_tx: &WriteTx, _id: &str) -> Result<()> {
    Ok(())
}
macro_rules! naive {
    ($type:ident, $name:literal) => {
        #[derive(Serialize, Deserialize)]
        pub struct $type {
            pub project_id: String,
            pub team_id: String,
        }
        register_action!($type);
        #[async_trait]
        impl Action for $type {
            const NAME: &'static str = $name;
            const PERMISSION: &'static str = "projects.delete";
            const RISK: Risk = Risk::Risky;
            type Output = Ref;
            async fn target(&self, tx: &WriteTx) -> Result<Target> {
                projects_area::find_active(tx, &self.project_id).await.map(projects_area::target)
            }
            async fn preview(&self, tx: &WriteTx) -> Result<Change> {
                let row = projects_area::find_active(tx, &self.project_id).await?;
                Ok(Change { before: json!(row.team_id), ..Default::default() })
            }
            async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
                let old = projects_area::find_active(tx, &self.project_id).await?.team_id;
                if Self::NAME == "team_moves.move" {
                    let row = projects::ActiveModel {
                        id: Set(self.project_id.clone()),
                        team_id: Set(self.team_id.clone()),
                        ..Default::default()
                    };
                    row.update(&**tx).await?;
                }
                let args = json!({ "project_id": self.project_id, "team_id": old });
                let undo =
                    Undo::Run { action: Self::NAME, args, expects: json!(self.team_id) };
                Ok((Ref { id: self.project_id.clone() }, undo))
            }
        }
    };
}
naive!(MoveProject, "team_moves.move");
naive!(PrepareMove, "team_moves.prepare");
