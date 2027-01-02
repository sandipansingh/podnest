//! Giving an env var to more apps, or to fewer.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    kinds::ScopeType,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    FromStore, can_use_stores, check_free, describe, find, needs_for, scope_target, target,
};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// Moves an env var to the environment, project or team of its app, or back. Its value stays hidden.
#[derive(Serialize, Deserialize)]
pub struct ShareEnvVar {
    pub id: String,
    pub scope_type: ScopeType,
    pub scope_id: String,
}

register_action!(ShareEnvVar);

fn width(scope: ScopeType) -> u8 {
    match scope {
        ScopeType::Service => 0,
        ScopeType::Environment => 1,
        ScopeType::Project => 2,
        ScopeType::Team => 3,
    }
}

/// Whether the narrow place is inside the wide one.
fn is_inside(narrow: &Target, wide: &Target) -> bool {
    let fits = |wide: &Option<String>, narrow: &Option<String>| wide.is_none() || wide == narrow;
    wide.team_id == narrow.team_id
        && fits(&wide.project_id, &narrow.project_id)
        && fits(&wide.environment_id, &narrow.environment_id)
}

impl ShareEnvVar {
    async fn there(&self, tx: &WriteTx) -> Result<Target> {
        scope_target(&**tx, self.scope_type, &self.scope_id).await
    }
}

#[async_trait]
impl Action for ShareEnvVar {
    const NAME: &'static str = "env_vars.share";
    const PERMISSION: &'static str = "env_vars.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let there = self.there(tx).await?;
        let store = FromStore::of(&find(tx, &self.id).await?);
        let mut needs = needs_for(tx, &there.team_id, store.as_ref(), None).await?;
        needs.push(("env_vars.create".to_owned(), there));
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let var = find(tx, &self.id).await?;
        if var.database_id.is_some() {
            let message = "Its value comes from a database, and only this app is connected to it.";
            return Err(Error::conflict(message));
        }
        let (here, there) = (self.target(tx).await?, self.there(tx).await?);
        let inside = match width(self.scope_type).cmp(&width(var.scope_type)) {
            std::cmp::Ordering::Greater => is_inside(&here, &there),
            std::cmp::Ordering::Less => is_inside(&there, &here),
            std::cmp::Ordering::Equal => false,
        };
        if !inside {
            let message = "An env var can only go to the environment, project or team of its app.";
            return Err(Error::conflict(message));
        }
        if var.connection_id.is_some() {
            can_use_stores(tx, self.scope_type, &self.scope_id).await?;
        }
        check_free(tx, self.scope_type, &self.scope_id, &var.name).await?;
        let mut after = describe(&var);
        after["scope_type"] = json!(self.scope_type);
        after["scope_id"] = json!(self.scope_id);
        Ok(Change { before: describe(&var), after, ..Default::default() })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let var = find(tx, &self.id).await?;
        let args = json!({ "id": var.id, "scope_type": var.scope_type, "scope_id": var.scope_id });
        let mut row = var.into_active_model();
        row.scope_type = Set(self.scope_type);
        row.scope_id = Set(self.scope_id.clone());
        let expects = describe(&row.update(&**tx).await?);
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

#[cfg(test)]
mod tests;
