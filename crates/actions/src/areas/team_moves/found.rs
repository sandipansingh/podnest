//! Everything below a project, and what of the old team is still named there.

use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
};

use podnest_core::Result;
use podnest_db::{
    WriteTx,
    entities::{
        api_keys, backup_plans, backup_stores, backups, certificates, command_runs, connections,
        cron_runs, crons, deploy_hooks, deploys, domains, env_vars, environments, invites, jobs,
        members, previews, projects, servers, service_servers, service_tags, services, settings,
        sources, tags, volumes,
    },
    kinds::{EnvironmentKind, JobState, ServiceKind, SourceKind, VolumeKind},
    queue::JobKind,
    sea_orm::{
        ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    },
};
use serde_json::Value;

use super::{cut::GONE, group};
use crate::{
    areas::{commands, deploy_times, deploys::RUNNING, gpu, host_network, ports, templates},
    instance_team,
};

/// Settings of a service, a volume or a domain that `cut` deletes, because they name connections, or
/// make it deploy by itself. Each is followed by the ID of what it is about, and `asked_with` by the
/// ID of a version before that. It keeps which connections and which repository a version had.
///
/// What `hole_watch` found names the server, also an earlier one. The next check finds it again, and
/// tells the new team.
const CUT_SETTINGS: [&str; 10] = [
    DEPLOY_KEYS,
    "log_export",
    "domain_records",
    IMAGE_UPDATES,
    "image_seen",
    "deploy_waits_now",
    "deploy_plan",
    "git_polls_looked",
    "asked_with",
    "hole_watch_app",
];
const IMAGE_UPDATES: &str = "image_updates";
/// It opens code of the old team.
const DEPLOY_KEYS: &str = "deploy_keys";

/// How the notes of `pending_changes` begin, followed by the ID of a version and of its service.
const NOTES: [&str; 2] = ["asked_with:", "storage_of:"];

/// Sealed settings that hold only what the project has itself. Nobody can look into another one
/// here, so that stops the move. One whose key does not end with an ID of the project is not seen at
/// all: never hide IDs of projects or services in such a one.
const OWN_SEALED: [&str; 6] =
    ["site_rules", "file", "previews_data", "preview_data", "storage_of", "database_before"];

/// The keys in the settings of a service that name connections, which `cut` takes away.
pub(super) const CUT_KEYS: [&str; 3] = ["registries", "base_images", "submodules"];

/// Below are the ports that only the team of the server may open.
const OWN_BELOW: u16 = 1024;

pub(super) struct Found {
    pub new_team: String,
    first_team: Option<String>,
    pub project: projects::Model,
    /// These and the services also when they are in the bin, because they come along.
    pub environments: Vec<environments::Model>,
    pub services: Vec<services::Model>,
    pub domains: Vec<domains::Model>,
    volumes: Vec<volumes::Model>,
    servers: HashMap<String, servers::Model>,
    /// What the new team cannot use, by ID, each with how a person knows it.
    foreign: HashMap<String, String>,
    /// The settings whose key ends with the ID of something here, as `(name, ID, row)`.
    settings: Vec<(String, String, settings::Model)>,
    /// All other settings that name something here, as `(name, ID of what they name)`.
    elsewhere: Vec<(String, String)>,
}

pub(super) struct InUse<'a> {
    pub service: &'a services::Model,
    pub environment: &'a environments::Model,
}

pub(super) async fn environments_of(
    db: &impl ConnectionTrait,
    project_id: &str,
) -> Result<Vec<environments::Model>> {
    let all = environments::Entity::find().filter(environments::Column::ProjectId.eq(project_id));
    Ok(all.order_by_asc(environments::Column::Id).all(db).await?)
}

pub(super) async fn services_of(
    db: &impl ConnectionTrait,
    project_id: &str,
) -> Result<Vec<services::Model>> {
    let ids = environments_of(db, project_id).await?.into_iter().map(|row| row.id);
    let all = services::Entity::find().filter(services::Column::EnvironmentId.is_in(ids));
    Ok(all.order_by_asc(services::Column::Id).all(db).await?)
}

/// Whether containers in this range may reach the private network of the server. `engine` gives the
/// first half of 10.211.0.0/16 to those that may not. Everything else counts as private.
pub fn is_private(subnet: &str) -> bool {
    let address = subnet.strip_suffix("/26").and_then(|one| one.parse::<Ipv4Addr>().ok());
    !address.is_some_and(|one| matches!(one.octets(), [10, 211, 0..=127, _]))
}

/// The name of a setting without another ID in it, such as that of a version.
fn kind_of(name: &str) -> &str {
    name.split(':').next().unwrap_or(name)
}

/// Some keep their sealed text somewhere in the plain value.
fn is_sealed(row: &settings::Model) -> bool {
    row.value_sealed.is_some() || row.value.as_ref().is_some_and(|value| holds_sealed(&value.0))
}

fn holds_sealed(value: &Value) -> bool {
    match value {
        // Such as `v1:…`, see `podnest_core::secret`.
        Value::String(text) => text
            .strip_prefix('v')
            .and_then(|text| text.split_once(':'))
            .is_some_and(|(version, _)| version.parse::<u32>().is_ok()),
        Value::Array(all) => all.iter().any(holds_sealed),
        Value::Object(all) => all.values().any(holds_sealed),
        _ => false,
    }
}

/// Whether this value holds one of the IDs anywhere, also as the name of a field.
fn names<'a>(value: &Value, ids: &'a HashMap<String, String>) -> Option<&'a String> {
    match value {
        Value::String(text) => ids.get(text),
        Value::Array(all) => all.iter().find_map(|one| names(one, ids)),
        Value::Object(all) => {
            all.iter().find_map(|(key, one)| ids.get(key).or_else(|| names(one, ids)))
        }
        _ => None,
    }
}

/// The first of these IDs that a value holds, as [`names`] looks for them.
fn held<'a>(value: &Value, ids: &'a HashSet<String>) -> Option<&'a String> {
    match value {
        Value::String(text) => ids.get(text),
        Value::Array(all) => all.iter().find_map(|one| held(one, ids)),
        Value::Object(all) => {
            all.iter().find_map(|(key, one)| ids.get(key).or_else(|| held(one, ids)))
        }
        _ => None,
    }
}

fn has_folders(settings: &Value) -> bool {
    settings["server_folders"].as_array().is_some_and(|all| !all.is_empty())
}

fn uses_folder(name: &str) -> String {
    format!(
        "\"{name}\" uses a folder of the server, or did in an earlier version. Only the team that \
         runs Podnest may do that."
    )
}

/// What these settings of a service or of a version of it ask for, that only the team of the
/// install may have.
pub(super) fn only_there(name: &str, settings: &Value) -> Vec<String> {
    let folder = has_folders(settings).then(|| uses_folder(name));
    // Also one that only its next deploy takes off.
    let swarm = (settings["swarm"] == true).then(|| {
        format!(
            "\"{name}\" runs on a Docker Swarm, or did in an earlier version. Only the team that \
             runs Podnest may do that."
        )
    });
    folder.into_iter().chain(swarm).collect()
}

impl Found {
    pub async fn all(tx: &WriteTx, project: &projects::Model, new_team: &str) -> Result<Self> {
        let db = &**tx;
        let environments = environments_of(db, &project.id).await?;
        let services = services_of(db, &project.id).await?;
        let ids = || services.iter().map(|one| &one.id);
        let domains =
            domains::Entity::find().filter(domains::Column::ServiceId.is_in(ids())).all(db).await?;
        let volumes =
            volumes::Entity::find().filter(volumes::Column::ServiceId.is_in(ids())).all(db).await?;

        let mut own: HashSet<String> = HashSet::from([project.id.clone()]);
        own.extend(environments.iter().map(|one| one.id.clone()));
        own.extend(services.iter().map(|one| one.id.clone()));
        own.extend(domains.iter().map(|one| one.id.clone()));
        own.extend(volumes.iter().map(|one| one.id.clone()));
        let (mut settings, mut elsewhere) = (Vec::new(), Vec::new());
        // Each app of every team can have many notes about its versions. Those of others stay out.
        let mut notes = Condition::any();
        for start in NOTES {
            notes = notes.add(settings::Column::Key.starts_with(start));
        }
        let rows = settings::Entity::find().filter(notes.clone().not());
        let mut rows = rows.order_by_asc(settings::Column::Key).all(db).await?;
        // SQLite takes no condition with a thousand parts.
        for some in services.chunks(100) {
            let mut own = Condition::any();
            for service in some {
                own = own.add(settings::Column::Key.ends_with(format!(":{}", service.id)));
            }
            let own = settings::Entity::find().filter(notes.clone()).filter(own);
            rows.extend(own.order_by_asc(settings::Column::Key).all(db).await?);
        }
        for row in rows {
            let (name, id) = row.key.rsplit_once(':').unwrap_or((&*row.key, ""));
            if own.contains(id) {
                settings.push((name.to_owned(), id.to_owned(), row.clone()));
            } else if let Some(id) = row.value.as_ref().and_then(|value| held(&value.0, &own)) {
                elsewhere.push((name.to_owned(), id.clone()));
            }
        }

        let servers: HashMap<_, _> = servers::Entity::find()
            .all(db)
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        let mut foreign: HashMap<_, _> = servers
            .values()
            .filter(|row| row.team_id.as_deref().is_some_and(|team| team != new_team))
            .map(|row| (row.id.clone(), format!("the server \"{}\"", row.name)))
            .collect();
        // Whatever is not the new team's, so also what a third team has.
        macro_rules! of_others {
            ($table:ident, $what:literal) => {
                let rows = $table::Entity::find().filter($table::Column::TeamId.ne(new_team));
                foreign.extend(
                    rows.all(db)
                        .await?
                        .into_iter()
                        .map(|row| (row.id, format!(concat!($what, " \"{}\""), row.name))),
                );
            };
        }
        of_others!(connections, "the connection");
        of_others!(backup_stores, "the backup place");
        of_others!(certificates, "the certificate");
        of_others!(tags, "the tag");
        foreign.insert(project.team_id.clone(), "the old team".to_owned());

        Ok(Self {
            new_team: new_team.to_owned(),
            // Before the setup there is none, and then nobody is it.
            first_team: instance_team(db).await.ok(),
            project: project.clone(),
            environments,
            services,
            domains,
            volumes,
            servers,
            foreign,
            settings,
            elsewhere,
        })
    }

    pub fn environments_in_use(&self) -> impl Iterator<Item = &environments::Model> {
        self.environments.iter().filter(|one| one.deleted_at.is_none())
    }

    pub fn services_in_use(&self) -> Vec<InUse<'_>> {
        let place = |service: &services::Model| {
            self.environments_in_use().find(|one| one.id == service.environment_id)
        };
        self.services
            .iter()
            .filter(|service| service.deleted_at.is_none())
            .filter_map(|service| Some(InUse { service, environment: place(service)? }))
            .collect()
    }

    pub fn service_ids(&self) -> Vec<String> {
        self.services.iter().map(|one| one.id.clone()).collect()
    }

    /// The networks of a project that leaves the first team. In the first team they may stay.
    pub async fn networks_to_renew(&self, tx: &WriteTx) -> Result<Vec<environments::Model>> {
        networks_to_renew(&**tx, &self.project.id, &self.new_team).await
    }

    /// How a person knows what has this ID.
    fn name_of(&self, id: &str) -> String {
        let service = |id: &str| {
            let service = self.services.iter().find(|one| one.id == id);
            service.map(|one| format!("\"{}\"", one.name))
        };
        let volume = self.volumes.iter().find(|one| one.id == id).map(|one| &one.service_id);
        let domain = self.domains.iter().find(|one| one.id == id);
        let environment = self.environments.iter().find(|one| one.id == id);
        service(id)
            .or_else(|| volume.and_then(|id| service(id)))
            .or_else(|| domain.map(|one| one.host.clone()))
            .or_else(|| environment.map(|one| format!("the environment \"{}\"", one.name)))
            .unwrap_or_else(|| "the project".to_owned())
    }

    /// Whether the new team is the one that a server belongs to. One for everybody is the first
    /// team's.
    fn owns(&self, server_id: &str) -> bool {
        let Some(server) = self.servers.get(server_id) else { return false };
        server.team_id.as_ref().or(self.first_team.as_ref()) == Some(&self.new_team)
    }

    /// What a person has to change first, as sentences. Without what is only in the versions, which
    /// are read one after another.
    pub async fn blockers(&self, tx: &WriteTx) -> Result<Vec<String>> {
        let mut all = Vec::new();
        self.going_on(tx, &mut all).await?;
        self.stores_and_previews(tx, &mut all).await?;
        self.places(tx, &mut all).await?;
        self.only_for_the_old_team(tx, &mut all).await?;
        self.named_in_settings(&mut all);
        all.dedup();
        Ok(all)
    }

    async fn going_on(&self, tx: &WriteTx, all: &mut Vec<String>) -> Result<()> {
        let db = &**tx;
        let services = || self.services.iter().map(|one| &one.id);
        let mut own: HashSet<String> = HashSet::from([self.project.id.clone()]);
        own.extend(self.environments.iter().map(|one| one.id.clone()));
        own.extend(self.services.iter().map(|one| one.id.clone()));
        own.extend(self.volumes.iter().map(|one| one.id.clone()));
        own.extend(self.domains.iter().map(|one| one.id.clone()));
        macro_rules! ids {
            ($table:ident) => {{
                let ids: Vec<String> = $table::Entity::find()
                    .select_only()
                    .column($table::Column::Id)
                    .filter($table::Column::ServiceId.is_in(services()))
                    .into_tuple()
                    .all(db)
                    .await?;
                ids
            }};
        }
        own.extend(ids!(deploys));
        own.extend(ids!(backups));
        own.extend(ids!(backup_plans));
        own.extend(ids!(previews));
        let crons = ids!(crons);
        let runs: Vec<String> = cron_runs::Entity::find()
            .select_only()
            .column(cron_runs::Column::Id)
            .filter(cron_runs::Column::CronId.is_in(&crons))
            .filter(cron_runs::Column::FinishedAt.is_null())
            .into_tuple()
            .all(db)
            .await?;
        own.extend(crons);
        own.extend(runs);

        // What the bin still has to remove is gone from the project already.
        let open = jobs::Entity::find()
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .filter(jobs::Column::Kind.ne(JobKind::Purge));
        let preparing = group(&self.project.id);
        let busy = open.all(db).await?.iter().any(|job| {
            let group = job.group_key.as_deref().unwrap_or_default();
            group != preparing
                && (group.split(':').any(|part| own.contains(part))
                    || held(&job.payload.0, &own).is_some())
        });
        // These can wait for days, so a person has to know which app it is.
        for one in &self.services {
            let planned = deploy_times::planned(db, &one.id).await?;
            if planned.is_some_and(|plan| plan.error.is_none())
                || deploy_times::held(db, &one.id).await?.is_some()
            {
                all.push(format!(
                    "A deploy of {} waits for its time. Stop it, or start it now.",
                    self.name_of(&one.id)
                ));
            }
        }
        let building = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.is_in(services()))
            .filter(deploys::Column::State.is_in(RUNNING));
        // Its job names only the run.
        let commands = command_runs::Entity::find()
            .filter(command_runs::Column::ServiceId.is_in(services()))
            .filter(command_runs::Column::State.is_in(commands::OPEN));
        if busy || building.one(db).await?.is_some() || commands.one(db).await?.is_some() {
            all.push(
                "Something in the project is still going on, such as a deploy, a backup, a \
                 command or a scheduled job. Wait until it is done. After a deploy that takes half a minute more."
                    .to_owned(),
            );
        }
        Ok(())
    }

    async fn stores_and_previews(&self, tx: &WriteTx, all: &mut Vec<String>) -> Result<()> {
        let db = &**tx;
        let services = self.services.iter().map(|one| &one.id);
        let scopes = [&self.project.id]
            .into_iter()
            .chain(self.environments.iter().map(|one| &one.id))
            .chain(services.clone());
        let vars = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeId.is_in(scopes))
            .filter(env_vars::Column::ConnectionId.is_not_null())
            .order_by_asc(env_vars::Column::Name);
        let vars: Vec<String> = vars.all(db).await?.into_iter().map(|one| one.name).collect();
        if !vars.is_empty() {
            all.push(format!(
                "These env vars are read from a secret store of this team: {}. Give them a value of \
                 their own, or delete them.",
                vars.join(", ")
            ));
        }
        let open = previews::Entity::find()
            .filter(previews::Column::ServiceId.is_in(services))
            .filter(previews::Column::ClosedAt.is_null());
        let left = self.environments_in_use().any(|one| one.kind == EnvironmentKind::Preview);
        if left || open.one(db).await?.is_some() {
            all.push("The project has open previews. Close them first.".to_owned());
        }
        Ok(())
    }

    async fn places(&self, tx: &WriteTx, all: &mut Vec<String>) -> Result<()> {
        let services = self.services.iter().map(|one| &one.id);
        let copies = service_servers::Entity::find()
            .filter(service_servers::Column::ServiceId.is_in(services))
            .all(&**tx)
            .await?;
        for service in &self.services {
            let more = copies.iter().filter(|one| one.service_id == service.id);
            for id in more.map(|one| &one.server_id).chain([&service.server_id]) {
                // One that is not there any more belongs to nobody.
                if let Some(server) = self.foreign.get(id) {
                    let bin = if service.deleted_at.is_some() { " (in the bin)" } else { "" };
                    all.push(format!(
                        "\"{}\"{bin} is on {server}, which the new team cannot use. Move it to \
                         another server first.",
                        service.name
                    ));
                }
            }
        }
        for domain in &self.domains {
            let certificate = domain.certificate_id.as_ref().and_then(|id| self.foreign.get(id));
            if let Some(certificate) = certificate {
                all.push(format!(
                    "The domain {} uses {certificate} of this team. Let Podnest get one for it \
                     first.",
                    domain.host
                ));
            }
        }
        Ok(())
    }

    /// What was only allowed because of the team that the project is in.
    async fn only_for_the_old_team(&self, tx: &WriteTx, all: &mut Vec<String>) -> Result<()> {
        let db = &**tx;
        for service in &self.services {
            let name = &service.name;
            let mut volumes = self.volumes.iter().filter(|one| one.service_id == service.id);
            if volumes.any(|one| one.kind == VolumeKind::Folder) {
                all.push(uses_folder(name));
            }
            all.extend(only_there(name, &service.settings.0));
            if host_network::may_be_there(db, &service.id).await? {
                all.push(format!(
                    "\"{name}\" uses the server's own network, which only the first team may do."
                ));
            }
            if !self.owns(&service.server_id) {
                if gpu::wanted(db, &service.id).await? > 0 {
                    all.push(format!(
                        "\"{name}\" uses graphics cards, which only the team of the server may do."
                    ));
                }
                if ports::of(db, &service.id).await?.iter().any(|port| port.server < OWN_BELOW) {
                    all.push(format!(
                        "\"{name}\" has a port below {OWN_BELOW} open, which only the team of the \
                         server may do."
                    ));
                }
            }
        }
        Ok(())
    }

    /// Whatever else still names something of the old team. New features are found here, also when
    /// nobody thought of this move.
    fn named_in_settings(&self, all: &mut Vec<String>) {
        for (name, id, row) in &self.settings {
            if CUT_SETTINGS.contains(&kind_of(name)) {
                continue;
            }
            let of = self.name_of(id);
            // It also signs with the key that the old team's account got.
            if name == "domain_star" || name == "domain_star_state" {
                all.push(format!(
                    "Podnest gets the certificate of {of} through a DNS account of this team. Stop \
                     that in its settings first, and wait a minute. The new team can turn it on \
                     again with its own account."
                ));
                continue;
            }
            if name == "swarm" {
                all.push(format!("{of} runs on a Docker Swarm. Take it off the Swarm first."));
                continue;
            }
            let value = row.value.as_ref().map_or(&Value::Null, |value| &value.0);
            if let Some(what) = names(value, &self.foreign) {
                all.push(format!("The setting \"{name}\" of {of} still uses {what} of this team."));
            } else if is_sealed(row) && !OWN_SEALED.contains(&kind_of(name)) {
                all.push(format!(
                    "The setting \"{name}\" of {of} is secret, and may belong to this team."
                ));
            }
        }
        for (name, id) in &self.elsewhere {
            let what = match &**name {
                "status_page" => "A status page".to_owned(),
                "notifications.only" => "A place for alerts".to_owned(),
                name => format!("The setting \"{name}\", which is not part of the project,"),
            };
            all.push(format!("{what} still names {}. Take it off there first.", self.name_of(id)));
        }
        for service in &self.services {
            let Some(settings) = service.settings.0.as_object() else { continue };
            let rest = settings.iter().filter(|(key, _)| !CUT_KEYS.contains(&&***key));
            for (key, value) in rest {
                if let Some(what) = names(value, &self.foreign) {
                    all.push(format!(
                        "The setting \"{key}\" of \"{}\" still uses {what} of this team.",
                        service.name
                    ));
                }
            }
        }
    }

    /// The services that were installed from a template that a team made itself.
    pub fn made_from_own_templates(&self) -> impl Iterator<Item = &services::Model> {
        self.services.iter().filter(|one| {
            let template = one.settings.0["template"].as_str();
            one.kind == ServiceKind::Template
                && template.is_some_and(|id| templates::is_own(id) && id != GONE)
        })
    }

    pub fn settings_to_cut(&self) -> impl Iterator<Item = &settings::Model> {
        let all = self.settings.iter();
        all.filter(|(name, _, _)| CUT_SETTINGS.contains(&kind_of(name))).map(|(_, _, row)| row)
    }

    /// What stays with the old team or ends, as sentences.
    pub async fn stays(&self, tx: &WriteTx) -> Result<Vec<String>> {
        let db = &**tx;
        let ids = || self.services.iter().map(|one| &one.id);
        let mut all = Vec::new();

        let mut connections = HashSet::new();
        let mut without_source = Vec::new();
        for source in
            sources::Entity::find().filter(sources::Column::ServiceId.is_in(ids())).all(db).await?
        {
            if source.kind == SourceKind::Git && source.connection_id.is_some() {
                without_source.push(self.name_of(&source.service_id));
            }
            connections.extend(source.connection_id);
        }
        for service in &self.services {
            for value in CUT_KEYS.iter().filter_map(|key| service.settings.0.get(*key)) {
                connections.extend(self.connections_in(value));
            }
        }
        for row in self.settings_to_cut() {
            connections
                .extend(self.connections_in(row.value.as_ref().map_or(&Value::Null, |v| &v.0)));
        }
        let mut names: Vec<_> =
            connections.iter().filter_map(|id| self.foreign.get(id)).map(String::as_str).collect();
        names.sort_unstable();
        if !names.is_empty() {
            all.push(format!(
                "It loses {}. Apps go on running, but private code and images need a connection of \
                 the new team before the next deploy.",
                names.join(", ")
            ));
        }
        if !without_source.is_empty() {
            all.push(format!(
                "The new team has to choose the source again for {}.",
                without_source.join(", ")
            ));
        }

        let made: Vec<_> =
            self.made_from_own_templates().map(|one| self.name_of(&one.id)).collect();
        if !made.is_empty() {
            all.push(format!(
                "{} came from a template of this team, and gets no more updates from it.",
                made.join(", ")
            ));
        }
        let keys = self.settings.iter().filter(|(name, ..)| name == DEPLOY_KEYS);
        let keys: Vec<_> = keys.map(|(_, id, _)| self.name_of(id)).collect();
        if !keys.is_empty() {
            all.push(format!(
                "The deploy keys of {} are deleted. The new team has to make its own before the \
                 next deploy.",
                keys.join(", ")
            ));
        }
        if self.settings.iter().any(|(name, _, _)| name == "old_logs") {
            all.push("The older logs that Podnest saved are deleted for good.".to_owned());
        }

        let backups =
            backups::Entity::find().filter(backups::Column::ServiceId.is_in(ids())).all(db).await?;
        if !backups.is_empty() {
            let mut places: Vec<_> =
                backups.iter().filter_map(|one| self.foreign.get(&one.store_id)).collect();
            places.sort();
            places.dedup();
            let places: Vec<_> = places.into_iter().map(String::as_str).collect();
            all.push(format!(
                "{} backups stay with the old team, in {}. The new team cannot restore them.",
                backups.len(),
                places.join(", ")
            ));
        }
        let count = |number: usize, one: &str| {
            (number > 0)
                .then(|| if number == 1 { format!("1 {one}") } else { format!("{number} {one}s") })
        };
        let plans =
            backup_plans::Entity::find().filter(backup_plans::Column::ServiceId.is_in(ids()));
        if let Some(plans) = count(plans.all(db).await?.len(), "backup plan") {
            all.push(format!(
                "{plans} ends. The new team needs a backup place and plans of its own."
            ));
        }
        let hooks =
            deploy_hooks::Entity::find().filter(deploy_hooks::Column::ServiceId.is_in(ids()));
        if let Some(hooks) = count(hooks.all(db).await?.len(), "deploy hook") {
            all.push(format!("{hooks} ends, because the old team knows the address."));
        }
        let mut tagged = HashSet::new();
        for row in service_tags::Entity::find()
            .filter(service_tags::Column::ServiceId.is_in(ids()))
            .all(db)
            .await?
        {
            tagged.extend(self.foreign.get(&row.tag_id));
        }
        if !tagged.is_empty() {
            let mut tagged: Vec<_> = tagged.into_iter().map(String::as_str).collect();
            tagged.sort_unstable();
            all.push(format!("It loses {}.", tagged.join(", ")));
        }

        let here = |project: podnest_db::sea_orm::sea_query::SimpleExpr, environment| {
            Condition::any().add(project).add(environment)
        };
        let places = || self.environments.iter().map(|one| &one.id);
        let people = members::Entity::find()
            .filter(here(
                members::Column::ProjectId.eq(&self.project.id),
                members::Column::EnvironmentId.is_in(places()),
            ))
            .all(db)
            .await?;
        let invites = invites::Entity::find()
            .filter(here(
                invites::Column::ProjectId.eq(&self.project.id),
                invites::Column::EnvironmentId.is_in(places()),
            ))
            .all(db)
            .await?;
        if people.len() + invites.len() > 0 {
            all.push(
                "The people who were added only to this project lose it, and invites to it end."
                    .to_owned(),
            );
        }
        let keys =
            api_keys::Entity::find().filter(api_keys::Column::ProjectId.eq(&self.project.id));
        if let Some(keys) = count(keys.all(db).await?.len(), "API key") {
            all.push(format!("{keys} that is only for this project is deleted."));
        }
        if self.settings.iter().any(|(name, ..)| name == IMAGE_UPDATES) {
            all.push("Its apps no longer look for newer versions of their images.".to_owned());
        }
        let crons = crons::Entity::find().filter(crons::Column::ServiceId.is_in(ids()));
        if crons.one(db).await?.is_some() {
            all.push("What earlier runs of its scheduled jobs wrote is deleted.".to_owned());
        }
        let commands =
            command_runs::Entity::find().filter(command_runs::Column::ServiceId.is_in(ids()));
        if commands.one(db).await?.is_some() {
            all.push("The list of commands that were run in its apps is deleted.".to_owned());
        }
        Ok(all)
    }

    fn connections_in(&self, value: &Value) -> Vec<String> {
        match value {
            Value::String(id) if self.foreign.contains_key(id) => vec![id.clone()],
            Value::Array(all) => all.iter().flat_map(|one| self.connections_in(one)).collect(),
            Value::Object(all) => {
                let keys = all.keys().filter(|key| self.foreign.contains_key(*key)).cloned();
                keys.chain(all.values().flat_map(|one| self.connections_in(one))).collect()
            }
            _ => Vec::new(),
        }
    }

    pub async fn warnings(&self, tx: &WriteTx) -> Result<Vec<String>> {
        let mut all = vec![
            "People of the old team may still know passwords and env vars of this project. Change \
             them after the move."
                .to_owned(),
            "Nothing deploys by itself after the move. The next deploy uses the shared env vars \
             of the new team."
                .to_owned(),
            "The domains, the request logs and the numbers of visitors go along.".to_owned(),
            "Undo moves the project back, but not what it lost on the way.".to_owned(),
        ];
        if self.settings.iter().any(|(name, ..)| name == "note") {
            all.push(
                "The notes on its apps go along. They can name people of the old team.".into(),
            );
        }
        // Every app got them with its deploys. Nobody can look for them everywhere.
        let services = self.services.iter().filter(|one| one.live_deploy_id.is_some());
        let shared = env_vars::Entity::find()
            .select_only()
            .column(env_vars::Column::Name)
            .filter(env_vars::Column::ScopeId.eq(&self.project.team_id))
            .order_by_asc(env_vars::Column::Name);
        let shared: Vec<String> = shared.into_tuple().all(&**tx).await?;
        if !shared.is_empty() && services.count() > 0 {
            all.push(format!(
                "Its apps may have written shared env vars of the old team into images, volumes or \
                 logs. If the new team must not know them, change them in the old team: {}.",
                shared.join(", ")
            ));
        }
        if self.first_team.as_ref() == Some(&self.new_team) {
            all.push(
                "Its apps cannot reach the private network of the server. Those in a new \
                 environment of the project can, as for other projects of the new team."
                    .to_owned(),
            );
        }
        Ok(all)
    }
}

/// Only for `engine`: the environments that need another network before the project may go to this
/// team.
pub async fn networks_to_renew(
    db: &impl ConnectionTrait,
    project_id: &str,
    new_team: &str,
) -> Result<Vec<environments::Model>> {
    if instance_team(db).await.is_ok_and(|first| first == new_team) {
        return Ok(Vec::new());
    }
    let mut all = environments_of(db, project_id).await?;
    all.retain(|one| one.network_subnet.as_deref().is_some_and(is_private));
    Ok(all)
}
