use std::{cell::RefCell, collections::BTreeSet};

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
        compose::{Project, Stack, StackSettings, fill},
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

/// The file as data.
fn read(text: &str) -> Result<Value> {
    let options = serde_saphyr::options! { with_snippet: false };
    serde_saphyr::from_str_with_options(text, options).internal()
}

/// Every env var that a memory limit in the file asks for.
fn in_limits(file: &Value) -> BTreeSet<String> {
    let names = RefCell::new(BTreeSet::new());
    let note = |name: &str| {
        names.borrow_mut().insert(name.to_owned());
        None
    };
    let services = file["services"].as_object().into_iter().flatten();
    for (_, service) in services {
        let places = [service.get("mem_limit"), service.pointer("/deploy/resources/limits/memory")];
        for text in places.into_iter().flatten().filter_map(Value::as_str) {
            // A mistake in it is told when the service starts.
            let _ = fill(text, &note);
        }
    }
    names.into_inner()
}

/// The project with its env vars. Some files cannot be read while one has no value. Then it gets a
/// stand-in, because it is asked for later, with a better message. A limit never has one, so that
/// its own default counts.
fn project(stack: &Stack, file: &Value) -> Result<Project> {
    let text = stack.compose.expose();
    let value = |name: &str| stack.env.get(name).map(|value| value.expose().to_owned());
    Project::read(text, &value).or_else(|_| {
        let limits = in_limits(file);
        let stand_in = |name: &str| (!limits.contains(name)).then(|| "1".to_owned());
        Project::read(text, &|name| value(name).or_else(|| stand_in(name)))
    })
}

/// Gives each container at least what a person chose. A template can set a lower limit, also one
/// that came with an update, and would take the memory away again.
pub(super) fn give_at_least(stack: &mut Stack, memory_mb: u64) -> Result<()> {
    stack.memory_mb = memory_mb;
    let mut file = read(stack.compose.expose())?;
    let project = project(stack, &file)?;
    let low = |of: Option<u64>| of.is_some_and(|own| own < memory_mb);
    let low: Vec<_> = project.services.iter().filter(|(_, one)| low(one.memory_mb)).collect();
    if low.is_empty() {
        return Ok(());
    }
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

/// What all containers of the next version may use together. `chosen` is from a person, and `there`
/// has the names of the service's env vars. Their values are sealed, so nobody knows the amount if
/// a limit asks for one of them.
pub(super) fn total_of_next(
    template: &Definition,
    there: &BTreeSet<String>,
    chosen: Option<u64>,
) -> Option<u64> {
    let mut stack = Stack::new(&*template.compose);
    stack.memory_mb = template.memory_mb.unwrap_or(stack.memory_mb);
    for variable in &template.variables {
        if let Some(value) = &variable.value {
            stack.env.insert(variable.name.clone(), Secret::from(value.as_str()));
        }
    }
    if !in_limits(&read(&template.compose).ok()?).is_disjoint(there) {
        return None;
    }
    if let Some(chosen) = chosen {
        give_at_least(&mut stack, chosen).ok()?;
    }
    let file = read(stack.compose.expose()).ok()?;
    let project = project(&stack, &file).ok()?;
    let open_ports = template.needs.iter().any(|need| need == "ports");
    let (copies, _) = project.copies(open_ports, &BTreeSet::new());
    Some(project.totals(stack.memory_mb, false, &copies).0)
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
