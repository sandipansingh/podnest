//! Copying a project, an environment or a service, and moving an app to another environment.
//!
//! Everything stays in its team. Another team has other secrets, servers and networks.

mod addresses;
mod copy;
mod moving;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{env_vars, environments, projects, servers, services, volumes},
    kinds::{EnvironmentKind, ScopeType, ServiceKind, VolumeKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        compose::DeleteCompose,
        databases::DeleteDatabase,
        env_vars::needs_to_copy,
        environments::{self as environments_area, DeleteEnvironment, Place},
        git_polls,
        projects::{self as projects_area, DeleteProject},
        servers::check_place,
        services::{DeleteService, Found, PrivateSubmodule},
        teams::limits,
        visitor_access,
    },
    register_action,
};
use copy::{Copy, can_copy, environments_of, services_of, warnings};

pub(crate) use addresses::Renamed;
pub use moving::{ChangeEnvironment, MOVED};

/// Env vars and code of the original end up in the copy, where whoever made it can read them. So it
/// takes someone who can change them in the original too.
/// The copy of a database has the password of its original.
/// Config files can hold passwords too, and whoever may change them can read them.
async fn of_original(
    tx: &WriteTx,
    target: &Target,
    all: &[services::Model],
) -> Result<Vec<(String, Target)>> {
    let database = all.iter().any(|service| service.kind == ServiceKind::Database);
    let files = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.is_in(all.iter().map(|service| &service.id)))
        .filter(volumes::Column::Kind.eq(VolumeKind::File));
    let file = files.one(&**tx).await?.is_some();
    Ok(["services.update", "env_vars.update"]
        .into_iter()
        .chain(database.then_some("databases.update"))
        .chain(file.then_some("volumes.update"))
        .map(|name| (name.to_owned(), target.clone()))
        .collect())
}

/// What it takes to set the values from secret stores and the private submodules that these have.
async fn of_stores(
    tx: &WriteTx,
    team_id: &str,
    places: impl IntoIterator<Item = String>,
    all: &[services::Model],
) -> Result<Vec<(String, Target)>> {
    let services = all.iter().map(|service| service.id.clone());
    let places = places.into_iter().chain(services).collect::<Vec<_>>();
    let mut needs = needs_to_copy(tx, team_id, &places).await?;
    for app in all.iter().filter(|service| service.kind == ServiceKind::App) {
        needs.extend(PrivateSubmodule::of_copy(&app.settings.0, team_id));
    }
    Ok(needs)
}

/// What it takes to make these services one by one.
fn of_copy(target: &Target, all: &[services::Model]) -> Vec<(String, Target)> {
    let database = all.iter().any(|service| service.kind == ServiceKind::Database);
    ["services.create", "env_vars.create"]
        .into_iter()
        .chain(database.then_some("databases.create"))
        .map(|name| (name.to_owned(), target.clone()))
        .collect()
}

/// New code of a copy that looks for commits goes live without a person.
async fn of_looks(
    tx: &WriteTx,
    target: &Target,
    all: &[services::Model],
) -> Result<Option<(String, Target)>> {
    for service in all.iter().filter(|service| can_copy(service.kind)) {
        if git_polls::rule(&**tx, &service.id).await?.is_some() {
            return Ok(Some(("deploys.create".to_owned(), target.clone())));
        }
    }
    Ok(None)
}

fn names(all: &[services::Model]) -> Vec<&str> {
    all.iter().filter(|service| can_copy(service.kind)).map(|service| &*service.name).collect()
}

/// Copies a project with its environments, services and env vars. Not the data, the domains, the
/// deploys and the people.
#[derive(Serialize, Deserialize)]
pub struct DuplicateProject {
    id: String,
    pub project_id: String,
    pub name: String,
}

impl DuplicateProject {
    pub fn new(project_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: new_id("prj"), project_id: project_id.into(), name: name.into() }
    }

    async fn original(&self, tx: &WriteTx) -> Result<projects::Model> {
        projects_area::find_active(tx, &self.project_id).await
    }

    async fn services(&self, tx: &WriteTx) -> Result<Vec<services::Model>> {
        let mut all = Vec::new();
        for environment in environments_of(tx, &self.project_id).await? {
            all.extend(services_of(tx, &environment.id).await?);
        }
        Ok(all)
    }
}

register_action!(DuplicateProject);

#[async_trait]
impl Action for DuplicateProject {
    const NAME: &'static str = "projects.duplicate";
    const PERMISSION: &'static str = "projects.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Target {
            team_id: self.original(tx).await?.team_id,
            project_id: None,
            environment_id: None,
            kind: "project",
            id: Some(self.id.clone()),
        })
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let services = self.services(tx).await?;
        let target = self.target(tx).await?;
        let mut needs = of_copy(&target, &services);
        needs.extend(of_looks(tx, &target, &services).await?);
        let original = projects_area::target(self.original(tx).await?);
        needs.extend(of_original(tx, &original, &services).await?);
        let environments = environments_of(tx, &self.project_id).await?;
        let places = environments.into_iter().map(|environment| environment.id);
        let places = places.chain([self.project_id.clone()]);
        needs.extend(of_stores(tx, &original.team_id, places, &services).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let original = self.original(tx).await?;
        let name = clean_name(&self.name)?;
        let services = self.services(tx).await?;
        let environments = environments_of(tx, &original.id).await?;
        let after = json!({
            "name": name,
            "slug": projects_area::free_slug(tx, &original.team_id, &name).await?,
            "copy_of": original.name,
            "environments": environments.iter().map(|one| &one.name).collect::<Vec<_>>(),
            "services": names(&services),
        });
        Ok(Change { after, warnings: warnings(tx, &services).await?, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let original = self.original(tx).await?;
        let name = clean_name(&self.name)?;
        projects::Entity::insert(projects::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(original.team_id.clone()),
            slug: Set(projects_area::free_slug(tx, &original.team_id, &name).await?),
            name: Set(name),
            icon: Set(original.icon),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let mut copy = Copy::default();
        copy.scope(tx, ScopeType::Project, &original.id, &self.id).await?;
        visitor_access::copy(cx, tx, &original.id, &self.id).await?;
        let mut made = Vec::new();
        for old in environments_of(tx, &original.id).await? {
            let id = new_id("env");
            environments::Entity::insert(environments::ActiveModel {
                id: Set(id.clone()),
                project_id: Set(self.id.clone()),
                name: Set(old.name),
                kind: Set(old.kind),
                locked: Set(old.locked),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
            copy.scope(tx, ScopeType::Environment, &old.id, &id).await?;
            visitor_access::copy(cx, tx, &old.id, &id).await?;
            copy.environment(cx, tx, &old.id, &id).await?;
            made.push(id);
        }
        copy.finish(cx, tx).await?;
        for id in made {
            limits::hold(tx, &id, None).await?;
        }
        let project = projects_area::find_active(tx, &self.id).await?;
        let undo = Undo::Run {
            action: DeleteProject::NAME,
            args: json!({ "id": self.id }),
            expects: projects_area::describe(tx, &project).await?,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Copies an environment with its services and env vars, inside the same project. Such as a
/// "staging" that is like "production".
#[derive(Serialize, Deserialize)]
pub struct DuplicateEnvironment {
    id: String,
    pub environment_id: String,
    pub name: String,
}

impl DuplicateEnvironment {
    pub fn new(environment_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: new_id("env"), environment_id: environment_id.into(), name: name.into() }
    }

    async fn original(&self, tx: &WriteTx) -> Result<Place> {
        Place::find_active(&**tx, &self.environment_id).await
    }

    async fn name(&self, tx: &WriteTx, original: &Place) -> Result<String> {
        environments_area::free_name(tx, &original.project.id, &self.name, &self.id).await
    }
}

register_action!(DuplicateEnvironment);

#[async_trait]
impl Action for DuplicateEnvironment {
    const NAME: &'static str = "environments.duplicate";
    const PERMISSION: &'static str = "environments.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let target = self.original(tx).await?.target("environment", &self.id);
        Ok(Target { environment_id: None, ..target })
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let services = services_of(tx, &self.environment_id).await?;
        let target = self.target(tx).await?;
        let mut needs = of_copy(&target, &services);
        needs.extend(of_looks(tx, &target, &services).await?);
        let original = self.original(tx).await?;
        let original = original.target("environment", &self.environment_id);
        needs.extend(of_original(tx, &original, &services).await?);
        let places = [self.environment_id.clone()];
        needs.extend(of_stores(tx, &original.team_id, places, &services).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let original = self.original(tx).await?;
        not_a_preview(&original)?;
        let services = services_of(tx, &self.environment_id).await?;
        let after = json!({
            "name": self.name(tx, &original).await?,
            "copy_of": original.environment.name,
            "services": names(&services),
        });
        let mut warnings = warnings(tx, &services).await?;
        warnings.extend(shared_vars(tx, &original.project.id).await?);
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let original = self.original(tx).await?;
        environments::Entity::insert(environments::ActiveModel {
            id: Set(self.id.clone()),
            project_id: Set(original.project.id.clone()),
            name: Set(self.name(tx, &original).await?),
            // A project has one production.
            kind: Set(EnvironmentKind::Standard),
            locked: Set(original.environment.locked),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let mut copy = Copy::default();
        copy.scope(tx, ScopeType::Environment, &self.environment_id, &self.id).await?;
        visitor_access::copy(cx, tx, &self.environment_id, &self.id).await?;
        copy.environment(cx, tx, &self.environment_id, &self.id).await?;
        copy.finish(cx, tx).await?;
        limits::hold(tx, &self.id, None).await?;
        let place = Place::find(&**tx, &self.id).await?;
        let undo = Undo::Run {
            action: DeleteEnvironment::NAME,
            args: json!({ "id": self.id }),
            expects: environments_area::describe(tx, &place).await?,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Copies one app or database, into the same environment or another one of the team.
#[derive(Serialize, Deserialize)]
pub struct DuplicateService {
    id: String,
    pub service_id: String,
    pub name: String,
    /// Empty means the one of the original.
    pub environment_id: Option<String>,
    /// The same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
}

impl DuplicateService {
    pub fn new(service_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: new_id("svc"),
            service_id: service_id.into(),
            name: name.into(),
            environment_id: None,
            server_id: None,
        }
    }

    async fn original(&self, tx: &WriteTx) -> Result<Found> {
        Found::find_active(&**tx, &self.service_id).await
    }

    async fn place(&self, tx: &WriteTx, original: &Found) -> Result<Place> {
        match &self.environment_id {
            Some(id) => Place::find_active(&**tx, id).await,
            None => Ok(original.place.clone()),
        }
    }

    /// The server of the copy, if it is not that of the original.
    async fn other_server(&self, tx: &WriteTx, original: &Found) -> Result<Option<servers::Model>> {
        let id = self.server_id.as_ref().filter(|id| **id != original.service.server_id);
        let Some(id) = id else { return Ok(None) };
        let server = servers::Entity::find_by_id(id).one(&**tx).await?;
        check_place(server, &original.place.project.team_id).map(Some)
    }
}

register_action!(DuplicateService);

#[async_trait]
impl Action for DuplicateService {
    const NAME: &'static str = "services.duplicate";
    const PERMISSION: &'static str = "services.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let original = self.original(tx).await?;
        Ok(self.place(tx, &original).await?.target("service", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let original = self.original(tx).await?;
        let services = [original.service.clone()];
        let mut needs = of_original(tx, &original.target(), &services).await?;
        let target = self.target(tx).await?;
        needs.extend(of_copy(&target, &services));
        needs.extend(of_looks(tx, &target, &services).await?);
        needs.extend(of_stores(tx, &original.target().team_id, [], &services).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let original = self.original(tx).await?;
        if !can_copy(original.service.kind) {
            let message = "Install it a second time from the one-click services instead.";
            return Err(Error::conflict(message));
        }
        not_a_preview(&original.place)?;
        let place = self.place(tx, &original).await?;
        not_a_preview(&place)?;
        same_team(&original.place, &place)?;
        let server = self.other_server(tx, &original).await?;
        let mut after = json!({
            "name": clean_name(&self.name)?,
            "copy_of": original.service.name,
            "project": place.project.name,
            "environment": place.environment.name,
        });
        if let Some(server) = &server {
            after["server"] = json!(server.name);
        }
        let mut warnings = warnings(tx, &[original.service]).await?;
        let other = place.environment.id != original.place.environment.id;
        if other || server.is_some() {
            warnings.extend(databases_stay(tx, &self.service_id, other).await?);
        }
        if let Some(server) = &server {
            warnings.extend(out_of_reach(tx, &place.environment.id, server).await?);
        }
        if other && place.project.id == original.place.project.id {
            warnings.extend(shared_vars(tx, &place.project.id).await?);
        }
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let mut original = self.original(tx).await?;
        let place = self.place(tx, &original).await?;
        let name = clean_name(&self.name)?;
        if let Some(server) = self.other_server(tx, &original).await? {
            original.service.server_id = server.id;
        }
        let mut copy = Copy::default();
        let into = &place.environment.id;
        copy.service(cx, tx, &original.service, &self.id, &name, into).await?;
        copy.finish(cx, tx).await?;
        limits::hold(tx, into, Some(&self.id)).await?;
        let mut expects = json!({ "name": name, "in_bin": false });
        let action = match original.service.kind {
            ServiceKind::Database => {
                let (_, connection) =
                    crate::areas::databases::connection(&**tx, &self.service_id).await?;
                expects["engine"] = json!(connection.engine);
                DeleteDatabase::NAME
            }
            ServiceKind::Compose => DeleteCompose::NAME,
            _ => DeleteService::NAME,
        };
        let undo = Undo::Run { action, args: json!({ "id": self.id }), expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// A preview may hold a stranger's code. Outside of its own environment it would get the env vars
/// of the team. And what is put into one disappears when its pull request is closed.
fn not_a_preview(place: &Place) -> Result<()> {
    if place.environment.kind == EnvironmentKind::Preview {
        return Err(Error::conflict("This does not work with the preview of a pull request."));
    }
    Ok(())
}

fn same_team(from: &Place, to: &Place) -> Result<()> {
    if from.project.team_id != to.project.team_id {
        return Err(Error::conflict("Both environments must belong to the same team."));
    }
    Ok(())
}

/// An app reaches only the databases of its own environment, and those only on its own server.
async fn databases_stay(
    tx: &WriteTx,
    service_id: &str,
    other_environment: bool,
) -> Result<Option<String>> {
    let vars = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeType.eq(ScopeType::Service))
        .filter(env_vars::Column::ScopeId.eq(service_id))
        .filter(env_vars::Column::DatabaseId.is_not_null())
        .order_by_asc(env_vars::Column::Name)
        .all(&**tx)
        .await?;
    let names: Vec<_> = vars.iter().map(|var| &*var.name).collect();
    let stays = if other_environment { "in its environment" } else { "on its server" };
    Ok((!names.is_empty()).then(|| {
        format!(
            "The copy does not get {}, because the database stays {stays}. Connect the copy to \
             another one.",
            names.join(", ")
        )
    }))
}

/// What the copy finds by its name only from another server than its own.
async fn out_of_reach(
    tx: &WriteTx,
    environment_id: &str,
    server: &servers::Model,
) -> Result<Option<String>> {
    let others = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(environment_id))
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::ServerId.ne(&server.id))
        .order_by_asc(services::Column::Name)
        .all(&**tx)
        .await?;
    let names: Vec<_> = others.iter().map(|other| &*other.name).collect();
    Ok((!names.is_empty()).then(|| {
        format!(
            "These run on another server than the copy, and neither side can reach the other by \
             its name: {}.",
            names.join(", ")
        )
    }))
}

/// Env vars of a project are not copied inside it, so they cannot name what was copied.
async fn shared_vars(tx: &WriteTx, project_id: &str) -> Result<Option<String>> {
    let there = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeType.eq(ScopeType::Project))
        .filter(env_vars::Column::ScopeId.eq(project_id))
        .one(&**tx)
        .await?;
    let text = "Env vars of the project stay as they are. One that names a service of the original \
                environment does not work in the copy.";
    Ok(there.map(|_| text.to_owned()))
}
