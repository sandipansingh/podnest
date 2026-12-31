//! Taking a whole import back, and bringing it back again.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::WriteTx;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::target;
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::projects::{DeleteProject, RestoreProject},
    register_action,
};

/// Moves every project of an import to the bin. Only undo uses it.
#[derive(Serialize, Deserialize)]
pub struct RemoveImport {
    pub(super) id: String,
    pub(super) project_ids: Vec<String>,
}

/// Takes them out of the bin again.
#[derive(Serialize, Deserialize)]
pub struct RestoreImport {
    id: String,
    project_ids: Vec<String>,
}

/// Both do one action to every project, in two directions.
macro_rules! each_project {
    ($action:ident, $name:literal, $one:ident, $opposite:ident) => {
        register_action!($action);

        #[async_trait]
        impl Action for $action {
            const NAME: &'static str = $name;
            const PERMISSION: &'static str = "projects.delete";
            const RISK: Risk = Risk::Risky;
            type Output = Ref;

            async fn target(&self, tx: &WriteTx) -> Result<Target> {
                let mut team = None;
                for id in &self.project_ids {
                    let found = $one { id: id.clone() }.target(tx).await?.team_id;
                    if team.as_ref().is_some_and(|team| *team != found) {
                        return Err(Error::conflict("These projects belong to several teams now."));
                    }
                    team = Some(found);
                }
                let team = team.ok_or_else(|| Error::not_found("import"))?;
                Ok(target(&team, &self.id))
            }

            async fn preview(&self, tx: &WriteTx) -> Result<Change> {
                let mut all = Change { before: json!([]), after: json!([]), warnings: Vec::new() };
                for id in &self.project_ids {
                    let one = $one { id: id.clone() }.preview(tx).await?;
                    for (list, item) in [(&mut all.before, one.before), (&mut all.after, one.after)]
                    {
                        list.as_array_mut().expect("made as a list above").push(item);
                    }
                    all.warnings.extend(one.warnings);
                }
                Ok(all)
            }

            async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
                for id in &self.project_ids {
                    $one { id: id.clone() }.apply(cx, tx).await?;
                }
                let back =
                    $opposite { id: self.id.clone(), project_ids: self.project_ids.clone() };
                let undo = Undo::Run {
                    action: $opposite::NAME,
                    args: json!({ "id": back.id, "project_ids": back.project_ids }),
                    expects: back.preview(tx).await?.before,
                };
                Ok((Ref { id: self.id.clone() }, undo))
            }
        }
    };
}

each_project!(RemoveImport, "imports.remove", DeleteProject, RestoreImport);
each_project!(RestoreImport, "imports.restore", RestoreProject, RemoveImport);
