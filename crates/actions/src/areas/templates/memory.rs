use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{TemplateSettings, bin::find, install::is_busy};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{compose::StackSettings, services::Found},
    register_action,
};

/// Changes how much memory each container of a one-click service gets. Those with a limit in the
/// template keep that one. It counts from the next start of a version.
#[derive(Serialize, Deserialize)]
pub struct ChangeTemplateMemory {
    pub id: String,
    /// `None` is what the template says.
    pub memory_mb: Option<u64>,
}

register_action!(ChangeTemplateMemory);

fn describe(found: &Found, memory_mb: Option<u64>) -> Value {
    json!({ "name": found.service.name, "memory_mb": memory_mb })
}

#[async_trait]
impl Action for ChangeTemplateMemory {
    const NAME: &'static str = "templates.change_memory";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id, false).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find(tx, &self.id, false).await?;
        if let Some(memory_mb) = self.memory_mb {
            StackSettings { memory_mb, ..Default::default() }.check()?;
        }
        let settings = TemplateSettings::of(&found.service)?;
        if is_busy(&**tx, &self.id).await? || settings.is_updating() {
            return Err(Error::conflict("It is still being installed or updated."));
        }
        Ok(Change {
            before: describe(&found, settings.memory_mb),
            after: describe(&found, self.memory_mb),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = find(tx, &self.id, false).await?;
        let mut settings = TemplateSettings::of(&found.service)?;
        let args = json!({ "id": self.id, "memory_mb": settings.memory_mb });
        settings.memory_mb = self.memory_mb;
        let expects = describe(&found, self.memory_mb);
        let mut row = found.service.into_active_model();
        row.settings = Set(Json(settings.to_json()));
        row.update(&**tx).await?;
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}
