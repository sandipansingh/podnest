//! A project as a file that another Podnest can import.
//!
//! It names every env var, but holds no secret value: whoever reads a file is not always who may
//! read the secrets, and files get passed on. A person can write the values into it.

use std::collections::BTreeMap;

use podnest_actions::areas::{
    crons::CronSpec,
    databases::{Limits, Settings},
    env_vars::open,
    environments::Place,
    gate,
    imports::{
        Found, FoundEnvironment, FoundMount, FoundProject, FoundRules, FoundService, FoundVar,
        MountKind, What,
    },
    services::{AppSettings, SourceSpec},
    site_rules,
};
use podnest_core::{Error, Result, slug};
use podnest_db::{
    entities::{crons, databases, env_vars, environments, projects, services, volumes},
    kinds::{EnvironmentKind, ScopeType, ServiceKind, SourceKind, VolumeKind},
    sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    AppState, Caller,
    guard::new_token,
    routes::site_rules::{SiteBots, SiteRedirect},
};

/// Goes up when an older Podnest could no longer read the file.
const VERSION: u32 = 1;

// Nothing here has `Debug`, because a person may have written secrets into the file.

/// A project with everything that Podnest can create again somewhere else. Not in it: data,
/// domains, deploys, people, tags, limits and backup plans.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct PodnestFile {
    /// The version of this format.
    pub podnest: u32,
    pub name: String,
    #[serde(default)]
    pub env_vars: Vec<FileVar>,
    pub environments: Vec<FileEnvironment>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct FileEnvironment {
    pub name: String,
    #[serde(default)]
    pub production: bool,
    #[serde(default)]
    pub env_vars: Vec<FileVar>,
    #[serde(default)]
    pub services: Vec<FileService>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct FileVar {
    pub name: String,
    /// Empty for a secret one. An import leaves out the ones without a value, and says so.
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default = "yes")]
    pub secret: bool,
    #[serde(default = "yes")]
    pub build_time: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct FileService {
    pub name: String,
    /// The host name other services reach it by. An import gives the new one to the env vars.
    #[serde(default)]
    pub address: Option<String>,
    #[serde(flatten)]
    pub what: FileKind,
    /// Only people of the team can open it.
    #[serde(default)]
    pub login_gate: bool,
    /// Visitors need a password, which is not in the file. An import switches the login gate on
    /// instead.
    #[serde(default)]
    pub password: bool,
    /// Empty if visitors get what the app sends, from everywhere.
    #[serde(default)]
    pub site_rules: Option<FileRules>,
    #[serde(default)]
    pub env_vars: Vec<FileVar>,
    #[serde(default)]
    pub volumes: Vec<FileVolume>,
    #[serde(default)]
    pub cron_jobs: Vec<FileCron>,
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileKind {
    App {
        /// Without its connection, which belongs to one team.
        source: Option<SourceSpec>,
        /// The source needs a connection, such as for a private repository.
        #[serde(default)]
        private_source: bool,
        #[serde(default)]
        settings: Box<AppSettings>,
        #[serde(default = "yes")]
        auto_deploy: bool,
    },
    /// An import gives it a new password.
    Database {
        engine: String,
        version: Option<String>,
        username: Option<String>,
        database_name: Option<String>,
        #[serde(default)]
        #[schema(value_type = Object)]
        settings: Limits,
    },
    /// Podnest cannot put this into a file yet.
    Other { was: ServiceKind },
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct FileVolume {
    pub name: String,
    pub path: String,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct FileRules {
    /// HTML by the status it is for, such as `404`, or `5xx` or `maintenance`.
    #[serde(default)]
    pub pages: BTreeMap<String, String>,
    #[serde(default)]
    pub allow_ips: Vec<String>,
    #[serde(default)]
    pub block_ips: Vec<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub redirects: Vec<SiteRedirect>,
    #[serde(default)]
    pub compress: bool,
    #[serde(default)]
    pub bots: SiteBots,
    #[serde(default)]
    pub searchable: bool,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct FileCron {
    pub name: String,
    pub schedule: String,
    pub time_zone: String,
    pub command: String,
    /// The user inside the container. Empty means that of the container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Starts the command without a shell, in a fresh copy of the container.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_shell: bool,
    /// Runs the command in a fresh copy of the container.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_copy: bool,
    #[serde(default)]
    pub overlap: bool,
    #[serde(default)]
    pub run_if_missed: bool,
    #[serde(default = "an_hour")]
    pub limit_minutes: i64,
}

fn an_hour() -> i64 {
    60
}

fn yes() -> bool {
    true
}

/// Reads a project. Whoever wants the file must be allowed to see all of it, or it would look
/// complete and not be. Previews are left out, because they may hold a stranger's code.
pub async fn write(
    state: &AppState,
    caller: &Caller,
    project: projects::Model,
) -> Result<PodnestFile> {
    let db = state.cx.db.read();
    let of_project = super::target(&project);
    for permission in ["projects.read", "env_vars.read"] {
        caller.require(permission, &of_project)?;
    }
    let rows = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(&*project.id))
        .filter(environments::Column::DeletedAt.is_null())
        .filter(environments::Column::Kind.ne(EnvironmentKind::Preview))
        .order_by_asc(environments::Column::Id);
    let mut all = Vec::new();
    for environment in rows.all(db).await? {
        let place = Place { environment, project: project.clone() };
        let id = &place.environment.id;
        for (permission, kind) in [
            ("environments.read", "environment"),
            ("services.read", "service"),
            ("env_vars.read", "env var"),
        ] {
            caller.require(permission, &place.target(kind, id))?;
        }
        let rows = services::Entity::find()
            .filter(services::Column::EnvironmentId.eq(id))
            .filter(services::Column::DeletedAt.is_null())
            .order_by_asc(services::Column::Id);
        let mut services = Vec::new();
        for service in rows.all(db).await? {
            if service.kind == ServiceKind::Database {
                caller.require("databases.read", &place.target("database", &service.id))?;
            }
            services.push(write_service(state, db, service).await?);
        }
        all.push(FileEnvironment {
            production: place.environment.kind == EnvironmentKind::Production,
            env_vars: write_vars(state, db, ScopeType::Environment, id).await?,
            services,
            name: place.environment.name,
        });
    }
    let env_vars = write_vars(state, db, ScopeType::Project, &project.id).await?;
    Ok(PodnestFile { podnest: VERSION, name: project.name, env_vars, environments: all })
}

async fn write_service(
    state: &AppState,
    db: &DatabaseConnection,
    service: services::Model,
) -> Result<FileService> {
    let id = &*service.id;
    let volumes = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(id))
        .filter(volumes::Column::DeletedAt.is_null())
        .filter(volumes::Column::Kind.eq(VolumeKind::Volume))
        .order_by_asc(volumes::Column::Id);
    let crons = crons::Entity::find()
        .filter(crons::Column::ServiceId.eq(id))
        .order_by_asc(crons::Column::Id);
    let volume = |row: volumes::Model| FileVolume { name: row.name, path: row.mount_path };
    let cron = |row: crons::Model| FileCron {
        name: row.name,
        schedule: row.schedule,
        time_zone: row.time_zone,
        command: row.command,
        user: row.run_as,
        no_shell: row.no_shell,
        own_copy: row.own_copy,
        overlap: row.overlap,
        run_if_missed: row.run_if_missed,
        limit_minutes: row.limit_minutes,
    };
    let rules = site_rules::read(db, id).await?;
    let site_rules::Shown {
        pages,
        allow_ips,
        block_ips,
        headers,
        redirects,
        compress,
        bots,
        searchable,
        ..
    } = rules.clone();
    let redirects = redirects.into_iter().map(Into::into).collect();
    let without = site_rules::Shown { maintenance: false, login: None, ..rules.clone() };
    let any = without != site_rules::Shown::default();
    Ok(FileService {
        password: site_rules::login_of(db, id).await?.is_some(),
        site_rules: any.then_some(FileRules {
            pages,
            allow_ips,
            block_ips,
            headers,
            redirects,
            compress,
            bots: bots.into(),
            searchable,
        }),
        what: write_kind(db, &service).await?,
        login_gate: gate::is_on(db, id).await?,
        env_vars: write_vars(state, db, ScopeType::Service, id).await?,
        volumes: volumes.all(db).await?.into_iter().map(volume).collect(),
        cron_jobs: crons.all(db).await?.into_iter().map(cron).collect(),
        address: Some(service.slug),
        name: service.name,
    })
}

async fn write_kind(db: &DatabaseConnection, service: &services::Model) -> Result<FileKind> {
    let was = match service.kind {
        ServiceKind::App => {
            let mut source = SourceSpec::find(db, &service.id).await?;
            let connection = source.as_mut().and_then(|source| source.connection_id.take());
            // Other parts of Podnest may keep something of their own in there.
            let own = |(name, value): (&String, &Value)| {
                let one = json!({ name.as_str(): value });
                // Its connections belong to one team.
                // A pasted Dockerfile is secret, and sealed for this app alone.
                let fits = !["base_images", "submodules", "dockerfile"].contains(&&**name)
                    && AppSettings::read(&one).is_ok();
                fits.then(|| (name.clone(), value.clone()))
            };
            let settings: Value =
                service.settings.0.as_object().into_iter().flatten().filter_map(own).collect();
            return Ok(FileKind::App {
                source,
                private_source: connection.is_some(),
                settings: Box::new(AppSettings::read(&settings)?),
                auto_deploy: service.auto_deploy_paused_at.is_none(),
            });
        }
        ServiceKind::Database => {
            let row = databases::Entity::find()
                .filter(databases::Column::ServiceId.eq(&*service.id))
                .one(db)
                .await?;
            if let Some(row) = row {
                return Ok(FileKind::Database {
                    engine: row.engine,
                    version: Some(row.version),
                    username: row.username,
                    database_name: row.database_name,
                    settings: Settings::read(service)?.limits,
                });
            }
            ServiceKind::Database
        }
        other => other,
    };
    Ok(FileKind::Other { was })
}

/// Only what differs from the default, as it is saved.
fn changed(settings: &AppSettings) -> BTreeMap<String, Value> {
    let (all, usual) = (json!(settings), json!(AppSettings::default()));
    let all = all.as_object().into_iter().flatten();
    all.filter(|(name, value)| usual[name.as_str()] != **value)
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

async fn write_vars(
    state: &AppState,
    db: &DatabaseConnection,
    kind: ScopeType,
    id: &str,
) -> Result<Vec<FileVar>> {
    let rows = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeType.eq(kind))
        .filter(env_vars::Column::ScopeId.eq(id))
        .order_by_asc(env_vars::Column::Name);
    let show = |row: env_vars::Model| {
        // One from a database has no value of its own, so the import must ask for it.
        let secret = row.secret || row.database_id.is_some();
        let value =
            if secret { None } else { open(&state.cx, &row)?.map(|it| it.expose().to_owned()) };
        Ok(FileVar { name: row.name, value, secret, build_time: row.build_time })
    };
    rows.all(db).await?.into_iter().map(show).collect()
}

/// What the file holds, for the action that creates it.
pub fn read(file: PodnestFile) -> Result<Found> {
    if file.podnest != VERSION {
        let message = "This file is from another version of Podnest. Update both to the same one.";
        return Err(Error::invalid("export", message));
    }
    let mut project = FoundProject { name: file.name, ..Default::default() };
    project.env = read_vars(file.env_vars, &mut project.notes);
    for environment in file.environments {
        let mut found = FoundEnvironment {
            name: environment.name,
            production: environment.production,
            ..Default::default()
        };
        found.env = read_vars(environment.env_vars, &mut found.notes);
        for service in environment.services {
            found.services.push(read_service(service)?);
        }
        project.environments.push(found);
    }
    let notes = vec![
        "Databases and volumes start empty.".to_owned(),
        "Apps start with their first deploy.".to_owned(),
    ];
    Ok(Found { from: "Podnest".to_owned(), from_podnest: true, projects: vec![project], notes })
}

fn read_service(service: FileService) -> Result<FoundService> {
    // Podnest would not make another one, and env vars are searched for it.
    if service.address.as_ref().is_some_and(|address| slug(address, |_| false) != *address) {
        let message = "An address may only have small letters, digits and dashes, such as \
                       \"shop-db\".";
        return Err(Error::invalid("export", message));
    }
    let mut notes = Vec::new();
    let what = match service.what {
        FileKind::App { source, private_source, settings, auto_deploy } => {
            let connected = source.as_ref().is_some_and(|source| source.connection_id.is_some());
            if private_source && !connected {
                let text = "Its source is private. Choose a connection for it before you deploy.";
                notes.push(text.to_owned());
            }
            if !private_source && source.as_ref().is_some_and(SourceSpec::is_over_ssh) {
                let text = "Its deploy key is not in the file. In its settings, make a deploy key \
                            before you deploy, and add it at the Git host.";
                notes.push(text.to_owned());
            }
            if source.as_ref().is_some_and(|source| source.kind == SourceKind::Inline) {
                let text = "Its pasted Dockerfile is not in the file, because it can hold \
                            passwords. Paste it in its settings before you deploy.";
                notes.push(text.to_owned());
            }
            What::App { source, settings: changed(&settings), dockerfile: None, auto_deploy }
        }
        FileKind::Database { engine, version, username, database_name, settings } => {
            let text = "It has a new password. Env vars that hold the old one need the new one.";
            notes.push(text.to_owned());
            What::Database {
                engine,
                version,
                username,
                database_name,
                password: new_token("")?.into(),
                limits: settings,
            }
        }
        FileKind::Other { was } => {
            let reason = "The file does not hold what is in it. That is planned.".to_owned();
            let kind = match was {
                ServiceKind::App => "app",
                ServiceKind::Database => "database",
                ServiceKind::Compose => "compose",
                ServiceKind::Template => "template",
            };
            What::LeftOut { kind: kind.to_owned(), reason }
        }
    };
    if service.password {
        let text = "The password of its site is not in the file. Set a new one, or keep the login \
                    gate.";
        notes.push(text.to_owned());
    }
    let env = read_vars(service.env_vars, &mut notes);
    // The one of a database is made with it.
    let mounts = if matches!(what, What::App { .. }) { service.volumes } else { Vec::new() };
    let cron = |cron: FileCron| CronSpec {
        time_zone: cron.time_zone,
        user: cron.user,
        no_shell: cron.no_shell,
        own_copy: cron.own_copy,
        overlap: cron.overlap,
        run_if_missed: cron.run_if_missed,
        limit_minutes: cron.limit_minutes,
        ..CronSpec::new(cron.name, cron.schedule, cron.command)
    };
    Ok(FoundService {
        old_address: service.address,
        env,
        mounts: mounts
            .into_iter()
            .map(|one| FoundMount { path: one.path, what: MountKind::Volume { name: one.name } })
            .collect(),
        crons: service.cron_jobs.into_iter().map(cron).collect(),
        protected: service.login_gate || service.password,
        rules: service.site_rules.map_or_else(FoundRules::default, |rules| {
            let FileRules {
                pages,
                allow_ips,
                block_ips,
                headers,
                redirects,
                compress,
                bots,
                searchable,
            } = rules;
            let redirects = redirects.into_iter().map(Into::into).collect();
            FoundRules {
                pages,
                allow_ips,
                block_ips,
                headers,
                redirects,
                compress,
                bots: bots.into(),
                searchable,
            }
        }),
        notes,
        ..FoundService::new(service.name, what)
    })
}

fn read_vars(vars: Vec<FileVar>, notes: &mut Vec<String>) -> Vec<FoundVar> {
    let mut found = Vec::new();
    for var in vars {
        if let Some(value) = var.value {
            found.push(FoundVar {
                secret: var.secret,
                build_time: var.build_time,
                ..FoundVar::new(var.name, value.into())
            });
        } else {
            notes
                .push(format!("The env var {} is secret and has no value here. Add it.", var.name));
        }
    }
    found
}
