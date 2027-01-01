//! One-click services: installing one from the catalog or from the team's own templates, and
//! updating it.
//!
//! The actions save a version of `areas::compose` and a job. `podnest_engine::templates` starts it,
//! and goes back by itself if an update does not work.

mod address;
mod bin;
mod definition;
mod install;
mod memory;
mod own;
mod registries;
mod render;
mod settings;
mod stack;
#[cfg(test)]
mod tests;
mod update;

pub use address::ChangeTemplateAddress;
pub use bin::{DeleteTemplateService, RenameTemplateService, RestoreTemplateService};
pub use definition::{Definition, File, Make, Origin, Variable, WebPort};
pub use install::{InstallBackups, InstallTemplate, Installed, START, is_busy};
pub use memory::ChangeTemplateMemory;
pub use own::{
    ChangeTeamTemplate, CreateTeamTemplate, DeleteTeamTemplate, OpenTeamTemplate, Summary,
    TeamTemplate, TeamTemplateContent, TeamTemplateVariable, ValueFrom, find, is_own,
    is_secret_name, list, read, target,
};
pub use registries::ChangeTemplateRegistries;
pub use render::{Fill, Rendered, Values};
pub use settings::{TemplateSettings, UpdateMark};
pub use stack::{check, keeps_data};
pub use update::UpdateTemplateService;

/// The ID of a template's row. It starts with the name, so that a list in the order of the IDs is
/// also in the order of the names.
pub fn template_id(slug: &str) -> String {
    format!("tpl_{slug}")
}
