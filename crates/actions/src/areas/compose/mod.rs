//! Projects made of several containers, from a Compose file.
//!
//! The actions only save what should run. `podnest_engine::compose` runs it, as a deploy.

mod databases;
mod env_file;
mod file;
mod fill;
mod merge;
mod power;
mod stack;
mod state;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{deploys, domains, env_vars, servers, services},
    kinds::{ConnectionKind, DeployState, DeployTrigger, ScopeType, ServiceKind, SourceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo,
    areas::{
        connections::{find_in_team, target_of},
        crons,
        deploys::{DeployEnv, EnvValue, current_env, new_url_id, seal_env, switch_group},
        env_vars::CreateEnvVar,
        environments::Place,
        git_polls, host_network,
        servers::check_place,
        services::{BaseImage, BuildPlace, Found, SourceSpec, free_slug, move_to},
        teams::limits,
        volumes,
    },
    instance_team, register_action,
};

pub use databases::{UsedVolume, databases_in, volumes_in};
pub use env_file::{read_env_file, read_old_env_file};
pub use file::*;
pub use fill::fill;
pub use merge::merge;
pub use power::{RestartCompose, StartCompose, StopCompose};
pub use stack::{
    Checked, Content, Shares, Stack, StackSettings, Web, check_file, check_server_folders,
    folders_warning, for_sealing_map, missing_warning, page_addresses,
};
pub use state::{PartNow, PartState};

use stack::read_pages;

/// The handler in `engine` that makes the containers of a project what the database says.
pub const APPLY: &str = "compose.apply";

const MOUNT: &str = "servers.mount";
const MOST_REGISTRIES: usize = 20;

/// Folders of the server give control over it, so the owner of the install must agree.
pub(super) async fn mount_needed(db: &impl ConnectionTrait) -> Result<Vec<(String, Target)>> {
    let team_id = instance_team(db).await?;
    let target =
        Target { team_id, project_id: None, environment_id: None, kind: "server", id: None };
    Ok(vec![(MOUNT.to_owned(), target)])
}

/// What else somebody needs to run a command in a container of this service. Whoever has a shell
/// beside folders of the server has these folders too, and one in its network has that.
pub async fn needs_inside(
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<Vec<(String, Target)>> {
    if service.kind == ServiceKind::App {
        let mut needs = host_network::needs_beside(db, &service.id).await?;
        if volumes::has_folders(db, &service.id).await? {
            needs.extend(mount_needed(db).await?);
        }
        return Ok(needs);
    }
    if !is_stack(service.kind) {
        return Ok(Vec::new());
    }
    // What runs now may be older than what was saved last.
    let live = match &service.live_deploy_id {
        Some(id) => deploys::Entity::find_by_id(id).one(db).await?,
        None => None,
    };
    let live = live.map(|deploy| deploy.settings.0);
    for settings in [Some(service.settings.0.clone()), live].into_iter().flatten() {
        if !StackSettings::read(&settings)?.server_folders.is_empty() {
            return mount_needed(db).await;
        }
    }
    Ok(Vec::new())
}

fn is_stack(kind: ServiceKind) -> bool {
    matches!(kind, ServiceKind::Compose | ServiceKind::Template)
}

async fn compose(tx: &WriteTx, id: &str, in_bin: bool) -> Result<Found> {
    let found =
        if in_bin { Found::find(&**tx, id).await } else { Found::find_active(&**tx, id).await }?;
    // One-click services have actions of their own. The words are those for an ID that does not
    // exist, so that a stranger does not learn that this one does.
    if found.service.kind == ServiceKind::Compose {
        Ok(found)
    } else {
        Err(Error::not_found("service"))
    }
}

/// Makes a Compose project. It runs with its first deploy.
#[derive(Serialize, Deserialize)]
pub struct CreateCompose {
    id: String,
    source_id: String,
    pub environment_id: String,
    pub server_id: String,
    pub name: String,
    /// For a file in Git. Otherwise it is in `stack`.
    pub source: Option<SourceSpec>,
    pub stack: Stack,
}

impl CreateCompose {
    pub fn new(environment_id: impl Into<String>, name: impl Into<String>, stack: Stack) -> Self {
        Self {
            id: new_id("svc"),
            source_id: new_id("src"),
            environment_id: environment_id.into(),
            server_id: LOCAL_SERVER.to_owned(),
            name: name.into(),
            source: None,
            stack,
        }
    }

    fn env_vars(&self) -> impl Iterator<Item = CreateEnvVar> {
        self.stack.env.iter().map(|(name, value)| {
            CreateEnvVar::new(ScopeType::Service, &self.id, name, value.clone())
        })
    }
}

register_action!(CreateCompose);

#[async_trait]
impl Action for CreateCompose {
    const NAME: &'static str = "compose.create";
    const PERMISSION: &'static str = "services.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let place = Place::find_active(&**tx, &self.environment_id).await?;
        Ok(place.target("service", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let team_id = Place::find(&**tx, &self.environment_id).await?.project.team_id;
        let source = self.source.iter().flat_map(|source| source.needs(None, &team_id));
        let mut needs: Vec<_> = source.collect();
        if !self.stack.env.is_empty() {
            needs.push(("env_vars.create".to_owned(), self.target(tx).await?));
        }
        if !self.stack.server_folders.is_empty() {
            needs.extend(mount_needed(&**tx).await?);
        }
        needs.extend(self.stack.registries.iter().map(|id| read_connection(&team_id, id)));
        needs.extend(BaseImage::needs(&self.stack.base_images, &[], &team_id));
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let place = Place::find(&**tx, &self.environment_id).await?;
        let team_id = place.project.team_id;
        let server = servers::Entity::find_by_id(&self.server_id).one(&**tx).await?;
        check_place(server, &team_id)?;
        let stack = Stack { web: read_pages(&self.stack.web)?, ..self.stack.clone() };
        let mut checked = check_origin(tx, &team_id, self.source.as_ref(), &stack).await?;
        check_registries(tx, &team_id, &self.stack.registries).await?;
        BaseImage::check_connections(&self.stack.base_images, tx, &team_id).await?;
        let name = clean_name(&self.name)?;
        for var in self.env_vars() {
            var.check()?;
        }
        // Its environment, project and team can have them too.
        let around = [&self.environment_id, &place.project.id, &team_id];
        let vars = env_vars::Entity::find().filter(env_vars::Column::ScopeId.is_in(around));
        for var in vars.all(&**tx).await? {
            checked.missing.remove(&var.name);
        }
        checked.warnings.extend(missing_warning(&checked.missing));
        let after = json!({
            "name": name,
            "slug": free_slug(tx, &name).await?,
            "source": self.source,
            "images": checked.images,
            "env_vars": self.stack.env.keys().collect::<Vec<_>>(),
            "files": self.stack.files.keys().collect::<Vec<_>>(),
            "web": stack.web,
            "open_ports": self.stack.open_ports,
            "server_folders": self.stack.server_folders,
            "registries": self.stack.registries,
            "base_images": self.stack.base_images,
        });
        Ok(Change { after, warnings: checked.warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let name = clean_name(&self.name)?;
        let mut settings = self.stack.seal(cx, &self.id)?;
        settings.web = read_pages(&self.stack.web)?;
        if self.source.is_some() {
            settings.sealed = None;
            settings.seal_own_files(cx, &self.id, &self.stack.files)?;
        }
        services::Entity::insert(services::ActiveModel {
            id: Set(self.id.clone()),
            environment_id: Set(self.environment_id.clone()),
            server_id: Set(self.server_id.clone()),
            kind: Set(ServiceKind::Compose),
            slug: Set(free_slug(tx, &name).await?),
            name: Set(name),
            settings: Set(Json(settings.to_json())),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let source = self.source.clone().unwrap_or_else(|| SourceSpec::of(SourceKind::Inline));
        source.save(tx, &self.source_id, &self.id).await?;
        for var in self.env_vars() {
            var.apply(cx, tx).await?;
        }
        limits::hold(tx, &self.environment_id, Some(&self.id)).await?;
        let undo = Undo::Run {
            action: DeleteCompose::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&Found::find(&**tx, &self.id).await?),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Whoever chooses the images can read every one in the registry, as with code from Git.
pub(super) fn read_connection(team_id: &str, id: &str) -> (String, Target) {
    ("connections.read".to_owned(), target_of(team_id, id))
}

pub(super) async fn check_registries(tx: &WriteTx, team_id: &str, ids: &[String]) -> Result<()> {
    if ids.len() > MOST_REGISTRIES {
        let message = format!("There is room for {MOST_REGISTRIES} registries.");
        return Err(Error::invalid("registries", message));
    }
    for (n, id) in ids.iter().enumerate() {
        if find_in_team(&**tx, team_id, id).await?.kind != ConnectionKind::Registry {
            let message = "One of these connections is not for a registry.";
            return Err(Error::invalid("registries", message));
        }
        if ids[..n].contains(id) {
            return Err(Error::invalid("registries", "The same registry is there twice."));
        }
    }
    Ok(())
}

/// How many projects and one-click services get images through this connection, counting the bin.
pub async fn projects_with_registry(tx: &WriteTx, connection_id: &str) -> Result<u64> {
    let all = services::Entity::find()
        .filter(services::Column::Kind.is_in([ServiceKind::Compose, ServiceKind::Template]))
        .all(&**tx)
        .await?;
    let mut count = 0;
    for service in all {
        let settings = StackSettings::read(&service.settings.0)?;
        let mut used =
            settings.registries.iter().chain(settings.base_images.iter().map(|b| &b.connection_id));
        count += u64::from(used.any(|id| id == connection_id));
    }
    Ok(count)
}

/// The file is either given here or comes from Git, never both.
async fn check_origin(
    tx: &WriteTx,
    team_id: &str,
    source: Option<&SourceSpec>,
    stack: &Stack,
) -> Result<Checked> {
    let Some(source) = source else { return stack.check() };
    if !matches!(source.kind, SourceKind::Git | SourceKind::Github) {
        return Err(Error::invalid("source", "A Compose file comes from Git or is pasted in."));
    }
    if !stack.compose.expose().is_empty() {
        return Err(Error::invalid("compose", "The file comes from Git, so leave this empty."));
    }
    source.check(tx, team_id).await?;
    // The other settings are checked now, the file with each deploy.
    let usual = Stack::new("services: { web: { image: x } }");
    Stack { compose: usual.compose, web: Vec::new(), ..stack.clone() }.check()?;
    let settings = StackSettings { web: stack.web.clone(), ..Default::default() };
    settings.check()?;
    let warnings = folders_warning("project", &stack.server_folders).into_iter().collect();
    Ok(Checked { warnings, ..Default::default() })
}

/// A page that waits for a domain nobody added is often a typing error.
async fn unknown_domains(tx: &WriteTx, service_id: &str, webs: &[Web]) -> Result<Option<String>> {
    let own = domains::Entity::find().filter(domains::Column::ServiceId.eq(service_id));
    let own: Vec<String> = own.all(&**tx).await?.into_iter().map(|domain| domain.host).collect();
    let mut unknown: Vec<&str> = webs.iter().filter_map(|web| web.host.as_deref()).collect();
    unknown.retain(|host| !own.iter().any(|own| own == host));
    Ok((!unknown.is_empty()).then(|| {
        format!(
            "This project has no domain with this name yet: {}. Check how it is written, or add it \
             under Domains.",
            unknown.join(", ")
        )
    }))
}

/// Changes a Compose project. The next deploy uses it.
#[derive(Serialize, Deserialize)]
pub struct ChangeCompose {
    id: String,
    source_id: String,
    pub name: Option<String>,
    pub source: Option<SourceSpec>,
    #[serde(default, with = "maybe_sealed")]
    pub compose: Option<Secret>,
    /// Replaces all of them.
    #[serde(default, with = "maybe_sealed_map")]
    pub files: Option<std::collections::BTreeMap<String, Secret>>,
    pub web: Option<Vec<Web>>,
    pub path: Option<String>,
    pub open_ports: Option<bool>,
    pub server_folders: Option<Vec<String>>,
    /// Replaces all of them.
    pub registries: Option<Vec<String>>,
    /// Replaces all of them.
    #[serde(default)]
    pub base_images: Option<Vec<BaseImage>>,
    #[serde(default)]
    pub build_on: Option<BuildPlace>,
    pub memory_mb: Option<u64>,
    pub timeout_seconds: Option<u32>,
    /// Only for undo: all settings as they were.
    back_to: Option<Value>,
    /// Only for undo: the scheduled jobs that were on.
    #[serde(default)]
    crons_on: Vec<String>,
}

impl ChangeCompose {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            source_id: new_id("src"),
            name: None,
            source: None,
            compose: None,
            files: None,
            web: None,
            path: None,
            open_ports: None,
            server_folders: None,
            registries: None,
            base_images: None,
            build_on: None,
            memory_mb: None,
            timeout_seconds: None,
            back_to: None,
            crons_on: Vec::new(),
        }
    }

    fn only_name(&self) -> bool {
        self.source.is_none()
            && self.compose.is_none()
            && self.files.is_none()
            && self.web.is_none()
            && self.path.is_none()
            && self.open_ports.is_none()
            && self.server_folders.is_none()
            && self.registries.is_none()
            && self.base_images.is_none()
            && self.build_on.is_none()
            && self.memory_mb.is_none()
            && self.timeout_seconds.is_none()
            && self.back_to.is_none()
    }

    /// The new settings, with the sealed part as it was.
    fn settings(&self, service: &services::Model) -> Result<StackSettings> {
        if let Some(back) = &self.back_to {
            // Whether it runs is not part of the change that is taken back.
            let now = StackSettings::read(&service.settings.0)?;
            let StackSettings { swarm, stopped, restarted_at, parts_restarted_at, .. } = now;
            return Ok(StackSettings {
                swarm,
                stopped,
                restarted_at,
                parts_restarted_at,
                ..StackSettings::read(back)?
            });
        }
        let mut settings = StackSettings::read(&service.settings.0)?;
        if let Some(web) = &self.web {
            settings.web = read_pages(web)?;
        }
        if let Some(path) = &self.path {
            settings.path = Some(path.clone()).filter(|path| !path.is_empty());
        }
        settings.open_ports = self.open_ports.unwrap_or(settings.open_ports);
        if let Some(folders) = &self.server_folders {
            settings.server_folders.clone_from(folders);
        }
        if let Some(registries) = &self.registries {
            settings.registries.clone_from(registries);
        }
        if let Some(images) = &self.base_images {
            settings.base_images.clone_from(images);
        }
        settings.build_on = self.build_on.unwrap_or(settings.build_on);
        settings.memory_mb = self.memory_mb.unwrap_or(settings.memory_mb);
        settings.timeout_seconds = self.timeout_seconds.unwrap_or(settings.timeout_seconds);
        Ok(settings)
    }

    /// Whether the project gets folders of the server that it does not have now. What was set up in
    /// it before then sees them too.
    fn adds_folders(&self, service: &services::Model) -> Result<bool> {
        let now = StackSettings::read(&service.settings.0)?.server_folders;
        let new = self.settings(service)?.server_folders;
        Ok(new.iter().any(|folder| !now.contains(folder)))
    }

    async fn state(&self, tx: &WriteTx) -> Result<Value> {
        let found = Found::find(&**tx, &self.id).await?;
        let mut now = describe(&found);
        now["settings"] = StackSettings::read(&found.service.settings.0)?.chosen();
        now["source"] = json!(SourceSpec::find(&**tx, &self.id).await?);
        Ok(now)
    }
}

register_action!(ChangeCompose);

#[async_trait]
impl Action for ChangeCompose {
    const NAME: &'static str = "compose.change";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(compose(tx, &self.id, false).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = compose(tx, &self.id, false).await?;
        let mut needs = Vec::new();
        if let Some(source) = &self.source {
            let now = SourceSpec::find(&**tx, &self.id).await?;
            needs.extend(source.needs(now.as_ref(), &found.place.project.team_id));
            needs.extend(git_polls::needs_for_code(&**tx, &found).await?);
        }
        // Whoever changes what runs with the server's folders has these folders too.
        if !self.only_name() && !self.settings(&found.service)?.server_folders.is_empty() {
            needs.extend(mount_needed(&**tx).await?);
        } else if !self.crons_on.is_empty() {
            // What runs now still has the folders.
            needs.extend(needs_inside(&**tx, &found.service).await?);
        }
        let now = StackSettings::read(&found.service.settings.0)?;
        let new = self.settings(&found.service)?;
        let team_id = &found.place.project.team_id;
        // Other images could come through those it has already.
        let images = self.compose.is_some()
            || self.source.is_some()
            || self.path.is_some()
            || self.back_to.is_some();
        let read = new.registries.iter().filter(|id| images || !now.registries.contains(id));
        needs.extend(read.map(|id| read_connection(team_id, id)));
        // These are named one by one, so another Dockerfile reads no more than somebody allowed.
        needs.extend(BaseImage::needs(&new.base_images, &now.base_images, team_id));
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = compose(tx, &self.id, false).await?;
        let settings = self.settings(&found.service)?;
        settings.check()?;
        if settings.swarm && (settings.open_ports || !settings.server_folders.is_empty()) {
            return Err(Error::conflict(
                "This project is on a Docker Swarm, where it cannot open ports or use folders of a \
                 server. Switch Docker Swarm off first.",
            ));
        }
        if !self.only_name() {
            let team_id = &found.place.project.team_id;
            check_registries(tx, team_id, &settings.registries).await?;
            BaseImage::check_connections(&settings.base_images, tx, team_id).await?;
        }
        let before = self.state(tx).await?;
        let mut after = before.clone();
        after["settings"] = settings.chosen();
        if let Some(name) = &self.name {
            after["name"] = json!(clean_name(name)?);
        }
        let mut warnings = Vec::new();
        if self.web.is_some() {
            warnings.extend(unknown_domains(tx, &self.id, &settings.web).await?);
        }
        if let Some(source) = &self.source {
            if self.compose.is_some() {
                return Err(Error::invalid("compose", "The file comes from Git now."));
            }
            source.check(tx, &found.place.project.team_id).await?;
            let git = matches!(source.kind, SourceKind::Git | SourceKind::Github);
            if !git && self.back_to.is_none() {
                let message = "To paste a file in, send it as compose.";
                return Err(Error::invalid("source", message));
            }
            after["source"] = json!(source);
        }
        if let Some(text) = &self.compose {
            let (web, folders) = (&settings.web, &settings.server_folders);
            let checked =
                check_file(text.expose(), web, folders, settings.open_ports, 0, &|_| None)?;
            after["images"] = json!(checked.images);
            after["source"] = json!(SourceSpec::of(SourceKind::Inline));
            if !settings.swarm {
                warnings.extend(checked.copies);
            }
            // Its env vars are sealed, so it is not known here which are missing.
            warnings.extend(checked.warnings.into_iter().filter(|w| !w.contains("needs a value")));
        } else if self.server_folders.is_some() {
            warnings.extend(folders_warning("project", &settings.server_folders));
        }
        if self.adds_folders(&found.service)? {
            let on = crons::on(tx, &self.id).await?;
            if !on.is_empty() {
                let names: Vec<_> = on.into_iter().map(|cron| cron.name).collect();
                warnings.push(format!(
                    "These scheduled jobs are switched off, because they could then use the \
                     folders too: {}. Look at them before you switch them on again.",
                    names.join(", ")
                ));
            }
        }
        if let Some(files) = &self.files {
            Stack { files: files.clone(), ..Stack::new("services: { web: { image: x } }") }
                .check()?;
            after["files"] = json!(files.keys().collect::<Vec<_>>());
        }
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = compose(tx, &self.id, false).await?;
        let old = SourceSpec::find(&**tx, &self.id).await?;
        let mut args = json!({
            "id": self.id,
            "source_id": new_id("src"),
            "name": found.service.name,
            // Only one from Git is put back this way. A pasted file is in the settings.
            "source": old,
        });
        if !self.only_name() {
            args["back_to"] = found.service.settings.0.clone();
        } else {
            args["source"] = Value::Null;
        }
        let mut settings = self.settings(&found.service)?;
        let is_git = |source: &SourceSpec| source.kind != SourceKind::Inline;
        let was_git = old.as_ref().is_some_and(is_git);
        if self.back_to.is_some() {
            // It has its files again as they were.
        } else if self.compose.is_none() && (self.source.is_some() || was_git) {
            // What is left of a file that was pasted in before counts no more.
            if let Some(files) = &self.files {
                settings.seal_own_files(cx, &self.id, files)?;
            } else if !was_git {
                settings.sealed = None;
            }
        } else if self.compose.is_some() || self.files.is_some() {
            let mut content = settings.open(cx, &self.id)?;
            if let Some(text) = &self.compose {
                content.compose = text.clone();
            }
            if let Some(files) = &self.files {
                content.files.clone_from(files);
            }
            settings.seal(cx, &self.id, &content)?;
        }
        if !self.only_name() {
            // A file from Git is not known here. The next deploy counts it.
            let content = settings.open(cx, &self.id)?;
            let env = current_env(cx, &**tx, &found).await?;
            // What comes from a database or another place is only known in the deploy.
            let known = env.into_iter().filter(|(_, v)| v.store.is_none() && v.database.is_none());
            let known = known.map(|(name, value)| (name, value.value)).collect();
            settings.count_content(&content, &known);
            if let Some(live) = live_settings(tx, &found.service).await? {
                settings.count_at_least(&live);
            }
        }
        let grows = limits::grows(&found.service.settings.0, &settings.to_json());
        let mut row = found.service.clone().into_active_model();
        if let Some(name) = &self.name {
            row.name = Set(clean_name(name)?);
        }
        row.settings = Set(Json(settings.to_json()));
        row.update(&**tx).await?;
        crons::switch_on(cx, tx, &self.id, &self.crons_on).await?;
        if self.adds_folders(&found.service)? {
            args["crons_on"] = json!(crons::switch_all_off(tx, &self.id).await?);
        }
        if let Some(source) = &self.source {
            source.save(tx, &self.source_id, &self.id).await?;
        } else if self.compose.is_some() {
            SourceSpec::of(SourceKind::Inline).save(tx, &self.source_id, &self.id).await?;
        }
        if grows {
            limits::hold(tx, &found.service.environment_id, Some(&self.id)).await?;
        }
        let expects = self.state(tx).await?;
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

/// Shows the pasted file and the files next to it, to whoever may change them. They may hold
/// passwords, so this is written down, and an AI needs a person's approval.
#[derive(Serialize, Deserialize)]
pub struct ShowCompose {
    pub id: String,
}

#[derive(Serialize, ToSchema)]
pub struct Shown {
    /// Empty if the project comes from Git. The files are then its own, next to those from there.
    pub compose: String,
    pub files: std::collections::BTreeMap<String, String>,
}

register_action!(ShowCompose);

#[async_trait]
impl Action for ShowCompose {
    const NAME: &'static str = "compose.show";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Shown;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(compose(tx, &self.id, false).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let now = describe(&compose(tx, &self.id, false).await?);
        let warnings = vec!["The file is shown with everything in it.".to_owned()];
        Ok(Change { before: now.clone(), after: now, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Shown, Undo)> {
        let service = compose(tx, &self.id, false).await?.service;
        let settings = StackSettings::read(&service.settings.0)?;
        let source = SourceSpec::find(&**tx, &self.id).await?;
        let content = if source.is_some_and(|source| source.kind != SourceKind::Inline) {
            Content { files: settings.own_files(cx, &self.id)?, ..Default::default() }
        } else {
            settings.open(cx, &self.id)?
        };
        let files = content.files.iter();
        let shown = Shown {
            compose: content.compose.expose().to_owned(),
            files: files.map(|(path, text)| (path.clone(), text.expose().to_owned())).collect(),
        };
        Ok((shown, Undo::Impossible { reason: "Nothing was changed.".to_owned() }))
    }
}

/// Moves a project with its volumes to the bin. Its containers stop and its data stays.
#[derive(Serialize, Deserialize)]
pub struct DeleteCompose {
    pub id: String,
}

register_action!(DeleteCompose);

#[async_trait]
impl Action for DeleteCompose {
    const NAME: &'static str = "compose.delete";
    const PERMISSION: &'static str = "services.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(compose(tx, &self.id, false).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&compose(tx, &self.id, false).await?);
        let mut after = before.clone();
        after["in_bin"] = json!(true);
        let warnings = vec!["All its containers stop, and its addresses no longer answer.".into()];
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        move_to(cx, tx, &self.id, Some(cx.clock.now_ms()), RestoreCompose::NAME).await
    }
}

/// Takes a project out of the bin, with its data. Its live version starts again.
#[derive(Serialize, Deserialize)]
pub struct RestoreCompose {
    pub id: String,
}

register_action!(RestoreCompose);

#[async_trait]
impl Action for RestoreCompose {
    const NAME: &'static str = "compose.restore";
    const PERMISSION: &'static str = "services.delete";
    // It starts containers again.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(compose(tx, &self.id, true).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = compose(tx, &self.id, true).await?;
        if found.service.deleted_at.is_none() {
            return Err(Error::conflict("This project is not in the bin."));
        }
        if !found.place.is_active() {
            let message = "Its environment or project is in the bin. Restore that first.";
            return Err(Error::conflict(message));
        }
        let before = describe(&found);
        let mut after = before.clone();
        after["in_bin"] = json!(false);
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let done = move_to(cx, tx, &self.id, None, DeleteCompose::NAME).await?;
        let environment_id = Found::find(&**tx, &self.id).await?.service.environment_id;
        limits::hold(tx, &environment_id, Some(&self.id)).await?;
        Ok(done)
    }
}

fn describe(found: &Found) -> Value {
    json!({ "name": found.service.name, "in_bin": found.service.deleted_at.is_some() })
}

async fn live_settings(tx: &WriteTx, service: &services::Model) -> Result<Option<StackSettings>> {
    let Some(id) = &service.live_deploy_id else { return Ok(None) };
    let live = deploys::Entity::find_by_id(id).one(&**tx).await?;
    live.map(|live| StackSettings::read(&live.settings.0)).transpose()
}

/// Writes down what a version may use, before it starts. Fails if a limit of the team, project,
/// environment or service does not allow it. Until it is live, the one that runs counts too.
pub async fn count_version(tx: &WriteTx, service_id: &str, version: &StackSettings) -> Result<()> {
    let service = Found::find_active(&**tx, service_id).await?.service;
    let mut version = version.clone();
    if let Some(live) = live_settings(tx, &service).await? {
        version.count_at_least(&live);
    }
    let old = service.settings.0.clone();
    let environment_id = service.environment_id.clone();
    let new = save_totals(tx, service, &version).await?;
    if limits::grows(&old, &new) {
        limits::hold(tx, &environment_id, Some(service_id)).await?;
    }
    Ok(())
}

/// After a version went live: only this one counts now.
pub async fn count_live(tx: &WriteTx, service_id: &str) -> Result<()> {
    let service = Found::find(&**tx, service_id).await?.service;
    if let Some(live) = live_settings(tx, &service).await? {
        save_totals(tx, service, &live).await?;
    }
    Ok(())
}

async fn save_totals(tx: &WriteTx, service: services::Model, of: &StackSettings) -> Result<Value> {
    let mut settings = service.settings.0.clone();
    settings["total_memory_mb"] = json!(of.total_memory_mb);
    settings["total_cpu_milli"] = json!(of.total_cpu_milli);
    let mut row = service.into_active_model();
    row.settings = Set(Json(settings.clone()));
    row.update(&**tx).await?;
    Ok(settings)
}

/// Checks and saves a version of a one-click service, and returns its ID: a deploy that nobody
/// works on. `podnest_engine::compose::up` starts it.
///
/// The caller checks the permissions, also `servers.mount` if `stack.server_folders`
/// has any.
pub async fn save_version(
    cx: &Cx,
    tx: &WriteTx,
    service_id: &str,
    stack: &Stack,
) -> Result<String> {
    let service = Found::find_active(&**tx, service_id).await?.service;
    if !is_stack(service.kind) {
        return Err(Error::not_found("service"));
    }
    stack.check()?;
    let last = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .order_by_desc(deploys::Column::Number)
        .one(&**tx)
        .await?;
    let env: DeployEnv = stack
        .env
        .iter()
        .map(|(name, value)| {
            // Which of them are secret is not known, so none may show in a log.
            let value = EnvValue {
                value: value.clone(),
                build_time: true,
                secret: true,
                store: None,
                database: None,
                template: None,
            };
            (name.clone(), value)
        })
        .collect();
    let settings = StackSettings { reads_profiles: true, ..stack.seal(cx, service_id)? };
    let id = new_id("dep");
    deploys::Entity::insert(deploys::ActiveModel {
        id: Set(id.clone()),
        service_id: Set(service_id.to_owned()),
        number: Set(last.map_or(0, |last| last.number) + 1),
        // Not one that is waiting: repair ends those that have no job.
        state: Set(DeployState::Canceled),
        reason: Set(Some("It has not been started.".to_owned())),
        url_id: Set(new_url_id()),
        env_sealed: Set(Some(seal_env(cx, &id, &env)?)),
        settings: Set(Json(settings.to_json())),
        trigger: Set(DeployTrigger::Manual),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(id)
}

/// Like `for_sealing`, for a value that may be missing.
mod maybe_sealed {
    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Secret>, to: S) -> Result<S::Ok, S::Error> {
        value.as_ref().map(Secret::expose).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Secret>, D::Error> {
        Option::deserialize(from)
    }
}

mod maybe_sealed_map {
    use std::collections::BTreeMap;

    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    type Values = Option<BTreeMap<String, Secret>>;

    pub fn serialize<S: Serializer>(values: &Values, to: S) -> Result<S::Ok, S::Error> {
        let plain = |values: &BTreeMap<String, Secret>| {
            let plain = values.iter().map(|(name, value)| (name.clone(), value.expose().into()));
            plain.collect::<BTreeMap<String, String>>()
        };
        values.as_ref().map(plain).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Values, D::Error> {
        Option::deserialize(from)
    }
}
