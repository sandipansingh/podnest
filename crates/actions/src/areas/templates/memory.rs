use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_db::{
    WriteTx,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Definition, TemplateSettings, bin::find, install::is_busy};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        compose::{Project, Stack, StackSettings},
        services::Found,
    },
    register_action,
};

/// Changes how much memory each container of a one-click service gets. Those with a higher limit in
/// the template keep that one. It counts from the next start of a version.
#[derive(Serialize, Deserialize)]
pub struct ChangeTemplateMemory {
    pub id: String,
    /// `None` is what the template says.
    pub memory_mb: Option<u64>,
}

register_action!(ChangeTemplateMemory);

/// Gives each container at least what a person chose. A template can set a lower limit, also one
/// that came with an update, and would take the memory away again.
pub(super) fn give_at_least(stack: &mut Stack, memory_mb: u64) -> Result<()> {
    stack.memory_mb = memory_mb;
    let env = |name: &str| {
        // What is missing is found later, with a better message.
        let value = stack.env.get(name).map(|value| value.expose().to_owned());
        value.or_else(|| Some("1".to_owned()))
    };
    let project = Project::read(stack.compose.expose(), &env)?;
    let low = |of: Option<u64>| of.is_some_and(|own| own < memory_mb);
    let low: Vec<_> = project.services.iter().filter(|(_, one)| low(one.memory_mb)).collect();
    if low.is_empty() {
        return Ok(());
    }
    let options = serde_saphyr::options! { with_snippet: false };
    let mut file: Value =
        serde_saphyr::from_str_with_options(stack.compose.expose(), options).internal()?;
    for (name, _) in low {
        let service = &mut file["services"][name.as_str()];
        if let Some(limits) = service.pointer_mut("/deploy/resources/limits") {
            limits.as_object_mut().map(|limits| limits.remove("memory"));
        }
        service["mem_limit"] = json!(format!("{memory_mb}m"));
    }
    // JSON is YAML too.
    stack.compose = Secret::from(file.to_string());
    Ok(())
}

/// What all containers of the next version may use together. `chosen` is from a person.
pub(super) fn total_of_next(template: &Definition, chosen: Option<u64>) -> Option<u64> {
    let mut stack = Stack::new(&*template.compose);
    stack.memory_mb = template.memory_mb.unwrap_or(stack.memory_mb);
    if let Some(chosen) = chosen {
        give_at_least(&mut stack, chosen).ok()?;
    }
    let mut settings = StackSettings { memory_mb: stack.memory_mb, ..Default::default() };
    settings.count_text(stack.compose.expose(), &|_| None);
    settings.total_memory_mb
}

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
