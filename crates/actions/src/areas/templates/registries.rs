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
    areas::{
        compose::{check_registries, read_connection},
        services::Found,
    },
    register_action,
};

/// Changes which registries a one-click service may get private images from. One that is taken away
/// counts at once, a new one with the next start.
#[derive(Serialize, Deserialize)]
pub struct ChangeTemplateRegistries {
    pub id: String,
    /// IDs of connections. Replaces all of them.
    pub registries: Vec<String>,
}

register_action!(ChangeTemplateRegistries);

fn describe(found: &Found, registries: &[String]) -> Value {
    json!({ "name": found.service.name, "registries": registries })
}

#[async_trait]
impl Action for ChangeTemplateRegistries {
    const NAME: &'static str = "templates.change_registries";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id, false).await?.target())
    }

    /// Its env vars can stand in the name of an image, so whoever adds a login can read all of its
    /// images.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = find(tx, &self.id, false).await?;
        let now = TemplateSettings::of(&found.service)?.registries;
        let new = self.registries.iter().filter(|id| !now.contains(id));
        Ok(new.map(|id| read_connection(&found.place.project.team_id, id)).collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find(tx, &self.id, false).await?;
        check_registries(tx, &found.place.project.team_id, &self.registries).await?;
        // The old version may need its login while an update goes back.
        if is_busy(&**tx, &self.id).await? || TemplateSettings::of(&found.service)?.is_updating() {
            return Err(Error::conflict("It is still being installed or updated."));
        }
        let settings = TemplateSettings::of(&found.service)?;
        let before = describe(&found, &settings.registries);
        let after = describe(&found, &self.registries);
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = find(tx, &self.id, false).await?;
        let mut settings = TemplateSettings::of(&found.service)?;
        let args = json!({ "id": self.id, "registries": settings.registries });
        settings.registries.clone_from(&self.registries);
        let expects = describe(&found, &self.registries);
        let mut row = found.service.into_active_model();
        row.settings = Set(Json(settings.to_json()));
        row.update(&**tx).await?;
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}
