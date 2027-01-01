//! Moving over from another platform.
//!
//! An importer in `crates/api/src/routes/imports/<platform>` reads what the platform has and
//! describes it as [`Found`]. [`RunImport`] creates all of it in one step with the same actions a
//! person would use, so every check, name and limit is the same. What one of them refuses is left
//! out and listed with the reason.

mod create;
mod found;
mod remove;
#[cfg(test)]
mod tests;
mod volumes;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, new_id};
use podnest_db::{WriteTx, sea_orm::ConnectionTrait};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo,
    areas::{
        crons::{IN_DATABASE, IN_SERVICE},
        site_rules::ChangeSiteRules,
        volumes::CreateVolume,
    },
    register_action,
};

pub use found::*;
pub use remove::{RemoveImport, RestoreImport};
pub use volumes::list_volumes;
use volumes::repeats_too_much;

/// The change waits for nobody else while it runs, so it has to stay short.
/// Importers should also check these before they do much work.
pub const MOST_PLACES: usize = 200;
pub const MOST_VARS: usize = 3_000;
/// All Compose files together, because reading them is slow.
const MOST_COMPOSE: usize = 1024 * 1024;
/// The files next to them, and Dockerfiles.
const MOST_FILES: usize = 8 * 1024 * 1024;

/// Creates everything that was found. It deploys no app; databases start empty.
#[derive(Serialize, Deserialize)]
pub struct RunImport {
    id: String,
    pub team_id: String,
    pub server_id: String,
    pub found: Found,
}

impl RunImport {
    pub fn new(team_id: impl Into<String>, found: Found) -> Self {
        Self {
            id: new_id("imp"),
            team_id: team_id.into(),
            server_id: LOCAL_SERVER.to_owned(),
            found,
        }
    }

    /// What it needs besides its own permission.
    fn permissions(&self) -> Vec<&'static str> {
        let mut needs = vec!["environments.create"];
        let projects = &self.found.projects;
        let environments = || projects.iter().flat_map(|project| &project.environments);
        let services = || environments().flat_map(|environment| &environment.services);
        if services().any(|service| matches!(service.what, What::App { .. } | What::Compose { .. }))
        {
            needs.push("services.create");
        }
        if services().any(|service| matches!(service.what, What::Database { .. })) {
            needs.push("databases.create");
        }
        if services().any(|service| !service.domains.is_empty()) {
            needs.push("domains.create");
        }
        let volume = |mount: &FoundMount| matches!(mount.what, MountKind::Volume { .. });
        if services().any(|service| {
            matches!(service.what, What::App { .. }) && service.mounts.iter().any(volume)
        }) {
            needs.push(CreateVolume::PERMISSION);
        }
        let mut crons = services().filter(|service| !service.crons.is_empty()).peekable();
        if crons.peek().is_some() {
            needs.push(IN_SERVICE);
        }
        if crons.any(|service| matches!(service.what, What::Database { .. })) {
            needs.push(IN_DATABASE);
        }
        if services().any(|service| service.rules != FoundRules::default()) {
            needs.push(ChangeSiteRules::PERMISSION);
        }
        let vars = projects.iter().any(|project| !project.env.is_empty())
            || environments().any(|environment| !environment.env.is_empty())
            || services().any(|service| !service.env.is_empty());
        if vars {
            needs.push("env_vars.create");
        }
        needs
    }

    fn check_size(&self) -> Result<()> {
        let projects = &self.found.projects;
        let environments = || projects.iter().flat_map(|project| &project.environments);
        let services = || environments().flat_map(|environment| &environment.services);
        let vars = projects.iter().map(|project| project.env.len()).sum::<usize>()
            + environments().map(|environment| environment.env.len()).sum::<usize>()
            + services()
                .map(|service| {
                    service.env.len()
                        + service.domains.len()
                        + service.crons.len()
                        + service.mounts.len()
                })
                .sum::<usize>();
        let places = projects.len() + environments().count() + services().count();
        if projects.is_empty() {
            return Err(Error::invalid("", "Nothing was found that could be brought over."));
        }
        let (mut compose, mut files) = (0, 0);
        for service in services() {
            match &service.what {
                What::Compose { stack, .. } => {
                    compose += stack.compose.expose().len();
                    files += stack.files.values().map(|text| text.expose().len()).sum::<usize>();
                }
                What::App { dockerfile: Some(text), .. } => files += text.expose().len(),
                _ => {}
            }
        }
        let texts = services().filter_map(|service| match &service.what {
            What::Compose { stack, .. } => Some(stack.compose.expose()),
            _ => None,
        });
        let much_text = compose > MOST_COMPOSE || files > MOST_FILES || repeats_too_much(texts);
        if places > MOST_PLACES || vars > MOST_VARS || much_text {
            let message = "This is too much for one import. Bring it over in several parts.";
            return Err(Error::invalid("", message));
        }
        Ok(())
    }
}

/// What an import made.
#[derive(Debug, Serialize)]
pub struct Imported {
    pub id: String,
    pub project_ids: Vec<String>,
}

register_action!(RunImport);

#[async_trait]
impl Action for RunImport {
    const NAME: &'static str = "imports.run";
    const PERMISSION: &'static str = "projects.create";
    const RISK: Risk = Risk::Risky;
    type Output = Imported;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.team_id, &self.id))
    }

    async fn needs(&self, _tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = target(&self.team_id, &self.id);
        Ok(self.permissions().into_iter().map(|need| (need.to_owned(), target.clone())).collect())
    }

    /// Makes everything for a moment, without its secrets, and takes it back. Only so can each
    /// check see what came before it, such as an address that is already taken.
    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.check_size()?;
        tx.execute_unprepared("SAVEPOINT import_preview").await?;
        let made = create::all(self, tx, None).await;
        tx.execute_unprepared("ROLLBACK TO SAVEPOINT import_preview").await?;
        tx.execute_unprepared("RELEASE SAVEPOINT import_preview").await?;
        let after = json!({
            "from": self.found.from,
            "items": serde_json::to_value(made?.items).internal()?,
        });
        Ok(Change { after, warnings: self.found.notes.clone(), ..Default::default() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        let mut vars = Vec::new();
        let mut files = Vec::new();
        let mut pages = Vec::new();
        let mut add = |place: &str, env: &[FoundVar]| {
            vars.extend(
                env.iter().map(|var| format!("{place}: {}={}", var.name, var.value.expose())),
            );
        };
        for project in &self.found.projects {
            add(&project.name, &project.env);
            for environment in &project.environments {
                let place = format!("{} / {}", project.name, environment.name);
                add(&place, &environment.env);
                for service in &environment.services {
                    let place = format!("{place} / {}", service.name);
                    add(&place, &service.env);
                    let own = service.rules.pages.iter();
                    pages.extend(own.map(|(status, page)| format!("{place}: {status}: {page}")));
                    if let What::App { dockerfile: Some(text), .. } = &service.what {
                        files.push(format!("{place}: Dockerfile\n{}", text.expose()));
                    }
                    let What::Compose { stack, .. } = &service.what else { continue };
                    let more = stack.files.iter().map(|(path, text)| (path.as_str(), text));
                    let all = [("Compose file", &stack.compose)].into_iter().chain(more);
                    for (path, text) in all.filter(|(_, text)| !text.expose().is_empty()) {
                        files.push(format!("{place}: {path}\n{}", text.expose()));
                    }
                }
            }
        }
        // A page can hold a script, and the record only names it.
        [("env_vars", vars.join("\n")), ("pages", pages.join("\n")), ("files", files.join("\n\n"))]
            .into_iter()
            .filter(|(_, text)| !text.is_empty())
            .map(|(name, text)| (name, text.into()))
            .collect()
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Imported, Undo)> {
        self.check_size()?;
        let made = create::all(self, tx, Some(cx)).await?;
        let remove = RemoveImport { id: self.id.clone(), project_ids: made.project_ids };
        let undo = Undo::Run {
            action: RemoveImport::NAME,
            args: serde_json::to_value(&remove).internal()?,
            expects: remove.preview(tx).await?.before,
        };
        Ok((Imported { id: self.id.clone(), project_ids: remove.project_ids }, undo))
    }
}

fn target(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "import",
        id: Some(id.to_owned()),
    }
}
