//! Creating, changing, stopping and deleting databases for apps.
//!
//! Every action only saves what should be, together with a job. `engine` then makes the real
//! database match, in `podnest_engine::databases`.

mod apps;
mod folder;
mod input;
mod misplaced;
mod overview;
pub(crate) mod password;
mod public;
mod state;
#[cfg(test)]
mod tests;
mod tunnel;
mod upgrade;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{databases, environments, projects, servers, services, volumes},
    kinds::{ServiceKind, VolumeKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use podnest_integrations::databases::{DatabaseEngine, DbSpec, Options};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{servers::check_place, services as services_area, teams::limits},
    register_action,
};

pub use apps::{ConnectedApp, Variable, connected, read_part};
pub(in crate::areas) use apps::{check_connection, find_name, needs_to_connect};
pub(in crate::areas) use folder::needs_for;
pub use folder::{ConnectApp, Folder, folders, is_file, volume_of};
pub(crate) use input::engine;
pub use input::version_of;
pub use misplaced::{Misplaced, misplaced, note_misplaced};
use overview::shows_password;
pub use overview::{DOWNLOADING, Kind, Overview, State, kinds, overviews};
pub use password::{SetPassword, in_logs};
pub(in crate::areas) use public::needs_to_move;
pub use public::{
    LIST_PERMISSION, RenewCertificate, SetPublicAccess, certificate, limited_ports, new_tls,
    open_certificate,
};
pub use state::{DeleteDatabase, RestartDatabase, RestoreDatabase, StartDatabase, StopDatabase};
pub use tunnel::OpenTunnel;
pub use upgrade::{
    EmptyDatabase, GoBackToVersion, UPGRADE, Upgrade, UpgradeDatabase, Versions, WayBack, newer,
    versions, volume_in_use, way_back,
};

/// The name of the job's handler in `engine`. The job's payload also holds the `service_id`.
pub const APPLY: &str = "databases.apply";

/// What the passwords of a database are sealed for, the current and the next one. It is the same
/// for both, so that `engine` can move the next one over as it is.
pub fn password_place(database_id: &str) -> String {
    format!("databases.password:{database_id}")
}

/// What a person can change about a running database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Instead of the engine's own image.
    pub image: Option<String>,
    pub memory_mb: u64,
    /// Thousandths of a CPU core. Empty means no limit.
    pub cpu_milli: Option<u64>,
    /// Settings of the database's own program, such as `max_connections`.
    #[serde(skip_serializing_if = "Options::is_empty")]
    pub options: Options,
}

impl Default for Limits {
    fn default() -> Self {
        Self { image: None, memory_mb: 1024, cpu_milli: None, options: Options::new() }
    }
}

impl Limits {
    /// The same with some of them changed. `null` puts one back to its default.
    pub fn with(&self, change: &BTreeMap<String, Value>) -> Result<Self> {
        let (mut all, mut defaults) = (json!(self), json!(Self::default()));
        // It is left out while it is empty.
        defaults["options"] = json!({});
        for (name, value) in change {
            let wrong = || {
                let message = "It does not exist or has the wrong kind of value.";
                Error::invalid(name, format!("The setting {name} cannot be used. {message}"))
            };
            let default = defaults.get(name).ok_or_else(wrong)?;
            all[name] = if value.is_null() { default.clone() } else { value.clone() };
            serde_json::from_value::<Self>(all.clone()).map_err(|_| wrong())?;
        }
        serde_json::from_value(all).internal()
    }
}

/// What `services.settings` holds for a database.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(flatten)]
    pub limits: Limits,
    pub stopped: bool,
    /// Changes with every restart a person asks for.
    pub restarted_at: Option<i64>,
    /// Only these addresses reach it while it is open to the internet. Empty means everybody.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
}

impl Settings {
    pub fn read(service: &services::Model) -> Result<Self> {
        match &service.settings.0 {
            Value::Null => Ok(Self::default()),
            settings => serde_json::from_value(settings.clone()).internal(),
        }
    }

    /// Saves them, and keeps what other parts of Podnest have in there.
    async fn save(&self, tx: &WriteTx, service: services::Model) -> Result<services::Model> {
        let mut all = service.settings.0.as_object().cloned().unwrap_or_default();
        // An empty one is left out below.
        all.remove("options");
        all.remove("allowed");
        if let Value::Object(own) = serde_json::to_value(self).internal()? {
            all.extend(own);
        }
        let mut row = service.into_active_model();
        row.settings = Set(Json(Value::Object(all)));
        Ok(row.update(&**tx).await?)
    }
}

/// What a person fills in. An empty field gets a default.
#[derive(Clone, Debug, Default)]
pub struct NewDatabase {
    pub environment_id: String,
    pub server_id: String,
    pub name: String,
    pub engine: String,
    pub version: Option<String>,
    pub username: Option<String>,
    pub database_name: Option<String>,
    pub password: Option<Secret>,
    pub limits: Limits,
}

#[derive(Serialize, Deserialize)]
pub struct CreateDatabase {
    id: String,
    database_id: String,
    volume_id: String,
    environment_id: String,
    server_id: String,
    name: String,
    engine: String,
    version: Option<String>,
    username: Option<String>,
    database_name: Option<String>,
    #[serde(with = "podnest_core::secret::for_sealing")]
    password: Secret,
    limits: Limits,
}

impl CreateDatabase {
    /// For showing a random one once.
    pub fn password(&self) -> &Secret {
        &self.password
    }

    /// Fails only if the server has no random numbers.
    pub fn new(new: NewDatabase) -> Result<Self> {
        Ok(Self {
            id: new_id("svc"),
            database_id: new_id("db"),
            volume_id: new_id("vol"),
            environment_id: new.environment_id,
            server_id: new.server_id,
            name: new.name,
            engine: new.engine,
            version: new.version,
            username: new.username,
            database_name: new.database_name,
            password: match new.password {
                Some(password) => password,
                None => password::random()?,
            },
            limits: new.limits,
        })
    }

    /// Checks everything a person filled in. The name becomes the database's address.
    async fn check(&self, tx: &WriteTx) -> Result<(Box<dyn DatabaseEngine>, DbSpec)> {
        let engine = input::engine(&self.engine)?;
        let version = match &self.version {
            Some(version) => input::version(version)?,
            None => match input::version_of(&self.engine, self.limits.image.as_deref(), None) {
                Some(version) => version,
                None => engine.versions().first().copied().unwrap_or("latest").to_owned(),
            },
        };
        password::check(&self.password)?;
        input::limits(&self.limits)?;
        let spec = DbSpec {
            name: free_slug(tx, &clean_name(&self.name)?).await?,
            environment_id: self.environment_id.clone(),
            version,
            username: input::login("username", self.username.as_deref())?,
            password: self.password.clone(),
            database: input::login("database_name", self.database_name.as_deref())?,
            volume: self.volume_id.clone(),
            memory_mb: self.limits.memory_mb,
            cpu_milli: self.limits.cpu_milli,
            tls: None,
            options: self.limits.options.clone(),
        };
        input::options(&*engine, &spec.options)?;
        // Some kinds need more memory than others.
        engine.container(&spec)?;
        input::image_fits(&*engine, &spec, self.limits.image.as_deref())?;
        Ok((engine, spec))
    }
}

register_action!(CreateDatabase);

#[async_trait]
impl Action for CreateDatabase {
    const NAME: &'static str = "databases.create";
    const PERMISSION: &'static str = "databases.create";
    // Its image decides what code runs.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let mut target = environment_target(tx, &self.environment_id).await?;
        target.id = Some(self.id.clone());
        Ok(target)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let team_id = self.target(tx).await?.team_id;
        let server = servers::Entity::find_by_id(&self.server_id).one(&**tx).await?;
        match check_place(server, &team_id) {
            Err(Error::NotFound { .. }) => {
                return Err(Error::invalid("server_id", "This server was not found."));
            }
            checked => checked?,
        };
        let (engine, spec) = self.check(tx).await?;
        let after = json!({
            "name": clean_name(&self.name)?,
            "address": spec.name,
            "engine": self.engine,
            "version": spec.version,
            "username": (!engine.is_file()).then_some(spec.username),
            "database_name": spec.database,
            "image": self.limits.image,
            "memory_mb": self.limits.memory_mb,
            "cpu_milli": self.limits.cpu_milli,
            "options": self.limits.options,
        });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (engine, spec) = self.check(tx).await?;
        let mounts = engine.container(&spec)?.mounts;
        let folder = mounts.into_iter().find(|mount| mount.source == spec.volume);
        let settings = Settings { limits: self.limits.clone(), ..Default::default() };
        services::Entity::insert(services::ActiveModel {
            id: Set(self.id.clone()),
            environment_id: Set(self.environment_id.clone()),
            server_id: Set(self.server_id.clone()),
            kind: Set(ServiceKind::Database),
            name: Set(clean_name(&self.name)?),
            slug: Set(spec.name),
            settings: Set(Json(serde_json::to_value(settings).internal()?)),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let place = password_place(&self.database_id);
        let sealed = cx.secrets.seal(self.password.expose().as_bytes(), &place)?;
        databases::Entity::insert(databases::ActiveModel {
            id: Set(self.database_id.clone()),
            service_id: Set(self.id.clone()),
            engine: Set(self.engine.clone()),
            version: Set(spec.version),
            username: Set((!engine.is_file()).then_some(spec.username)),
            password_sealed: Set(Some(sealed.into())),
            database_name: Set(Some(spec.database)),
            tls: Set(false),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        volumes::Entity::insert(volumes::ActiveModel {
            id: Set(self.volume_id.clone()),
            service_id: Set(self.id.clone()),
            name: Set("data".to_owned()),
            mount_path: Set(folder.map(|mount| mount.target).unwrap_or_default()),
            kind: Set(VolumeKind::Volume),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        limits::hold(tx, &self.environment_id, Some(&self.id)).await?;
        let found = find(&**tx, &self.id).await?;
        apply_later(cx, tx, &found.service).await?;
        let undo = Undo::Run {
            action: DeleteDatabase::NAME,
            args: json!({ "id": self.id }),
            expects: found.describe(),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Its name and its limits. Its address stays the same, because apps use it. The database
/// restarts if a limit or the image changes.
#[derive(Serialize, Deserialize)]
pub struct ChangeDatabase {
    pub id: String,
    pub name: String,
    pub limits: Limits,
}

impl ChangeDatabase {
    /// Keeps the name and the limits that are not given.
    pub fn new(
        service: &services::Model,
        name: Option<String>,
        limits: &BTreeMap<String, Value>,
    ) -> Result<Self> {
        Ok(Self {
            id: service.id.clone(),
            name: name.unwrap_or_else(|| service.name.clone()),
            limits: Settings::read(service)?.limits.with(limits)?,
        })
    }
}

register_action!(ChangeDatabase);

#[async_trait]
impl Action for ChangeDatabase {
    const NAME: &'static str = "databases.change";
    const PERMISSION: &'static str = "databases.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let Found { service, database, .. } = find_active(&**tx, &self.id).await?;
        input::limits(&self.limits)?;
        let now = spec(&service, &database, "", Secret::default(), None)?;
        // Some kinds need more memory than others.
        let Limits { image: _, memory_mb, cpu_milli, options } = self.limits.clone();
        let engine = input::engine(&database.engine)?;
        input::options(&*engine, &options)?;
        let next = DbSpec { memory_mb, cpu_milli, options, ..now };
        engine.container(&next)?;
        let settings = Settings::read(&service)?;
        if settings.limits.image != self.limits.image {
            input::image_fits(&*engine, &next, self.limits.image.as_deref())?;
        }
        let restarts = !settings.stopped && settings.limits != self.limits;
        let mut warnings = Vec::new();
        if restarts {
            warnings.push("The database restarts, so apps lose it for a moment.".to_owned());
        }
        if !self.limits.options.is_empty() && settings.limits.options != self.limits.options {
            warnings.push(
                "If the database does not know a setting or its value, it does not start until you \
                 take that back."
                    .to_owned(),
            );
        }
        Ok(Change {
            before: json!({ "name": service.name, "limits": settings.limits }),
            after: json!({ "name": clean_name(&self.name)?, "limits": self.limits }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = find_active(&**tx, &self.id).await?.service;
        let mut settings = Settings::read(&service)?;
        let name = clean_name(&self.name)?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "id": self.id, "name": service.name, "limits": settings.limits }),
            expects: json!({ "name": name, "limits": self.limits }),
        };
        settings.limits = self.limits.clone();
        let before = service.settings.0.clone();
        let mut row = settings.save(tx, service).await?.into_active_model();
        row.name = Set(name);
        let service = row.update(&**tx).await?;
        if limits::grows(&before, &service.settings.0) {
            limits::hold(tx, &service.environment_id, Some(&self.id)).await?;
        }
        apply_later(cx, tx, &service).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// A database with where it belongs.
struct Found {
    service: services::Model,
    database: databases::Model,
    environment: environments::Model,
    project: projects::Model,
}

impl Found {
    fn target(&self) -> Target {
        Target {
            team_id: self.project.team_id.clone(),
            project_id: Some(self.project.id.clone()),
            environment_id: Some(self.environment.id.clone()),
            kind: "database",
            id: Some(self.service.id.clone()),
        }
    }

    /// What a person should know before it is deleted or restored.
    fn describe(&self) -> Value {
        json!({
            "name": self.service.name,
            "engine": self.database.engine,
            "in_bin": self.service.deleted_at.is_some(),
        })
    }
}

async fn find(db: &impl ConnectionTrait, id: &str) -> Result<Found> {
    let missing = || Error::not_found("database");
    let service = services::Entity::find_by_id(id).one(db).await?.ok_or_else(missing)?;
    let database = databases::Entity::find()
        .filter(databases::Column::ServiceId.eq(id))
        .one(db)
        .await?
        .ok_or_else(missing)?;
    let environment = environments::Entity::find_by_id(&service.environment_id).one(db).await?;
    let environment = environment.ok_or_else(missing)?;
    let project = projects::Entity::find_by_id(&environment.project_id).one(db).await?;
    Ok(Found { service, database, environment, project: project.ok_or_else(missing)? })
}

/// Like `find`, but not in the bin.
async fn find_active(db: &impl ConnectionTrait, id: &str) -> Result<Found> {
    let found = find(db, id).await?;
    if found.service.deleted_at.is_some() { Err(Error::not_found("database")) } else { Ok(found) }
}

async fn environment_target(tx: &WriteTx, id: &str) -> Result<Target> {
    let missing = || Error::not_found("environment");
    let environment = environments::Entity::find_by_id(id)
        .filter(environments::Column::DeletedAt.is_null())
        .one(&**tx)
        .await?
        .ok_or_else(missing)?;
    let project = projects::Entity::find_by_id(&environment.project_id).one(&**tx).await?;
    let project = project.filter(|project| project.deleted_at.is_none()).ok_or_else(missing)?;
    Ok(Target {
        team_id: project.team_id,
        project_id: Some(project.id),
        environment_id: Some(environment.id),
        kind: "database",
        id: None,
    })
}

/// How apps in the same environment reach a database.
#[derive(Clone, Debug)]
pub struct Connection {
    pub engine: String,
    pub version: String,
    pub username: Option<String>,
    pub database_name: Option<String>,
    pub host: String,
    pub port: u16,
    pub server_id: String,
    pub public_port: Option<i64>,
    pub tls: bool,
    /// Whether a program outside that does not ask for TLS is refused.
    pub tls_only: bool,
    /// To check that a program outside really talks to this database. Only while it is open with
    /// TLS.
    pub certificate: Option<String>,
    /// Who may connect from outside. Empty means everybody.
    pub allowed: Vec<String>,
    /// The addresses that it is good for.
    pub certificate_names: Vec<String>,
    /// Whether it is a file that apps get as a folder. It then has no address and no port.
    pub is_file: bool,
    /// The apps that have the folder.
    pub folders: Vec<Folder>,
    /// The address of a server other than the one Podnest runs on.
    pub server_host: Option<String>,
    /// With the word `PASSWORD` where the password belongs. Some kinds have a token made from the
    /// password instead. That is left out.
    pub url_without_password: String,
    /// The env vars that apps can get from it.
    pub variables: Vec<Variable>,
    /// The apps that have some of them.
    pub apps: Vec<ConnectedApp>,
}

/// Where the database belongs, to check who may see it, and how to reach it. Not for one in the
/// bin.
pub async fn connection(db: &impl ConnectionTrait, id: &str) -> Result<(Target, Connection)> {
    let found = find_active(db, id).await?;
    let engine = input::engine(&found.database.engine)?;
    let spec = spec(&found.service, &found.database, "", Secret::from("PASSWORD"), None)?;
    let certificate = match found.database.tls {
        true => certificate(db, &found.service.id).await?.map(|row| row.chain),
        false => None,
    };
    let server = servers::Entity::find_by_id(&found.service.server_id).one(db).await?;
    let mut url = engine.url(&spec).expose().to_owned();
    if !shows_password(&*engine) {
        url.truncate(url.find('?').unwrap_or(url.len()));
    }
    let folders = match engine.is_file() {
        true => folders(db, &found.service.id, &url).await?,
        false => Vec::new(),
    };
    let connection = Connection {
        is_file: engine.is_file(),
        folders,
        url_without_password: url,
        variables: apps::variables(&*engine),
        apps: connected(db, &found.service.id).await?,
        port: engine.port(),
        host: spec.name,
        server_id: found.service.server_id.clone(),
        engine: found.database.engine.clone(),
        version: spec.version,
        username: found.database.username.clone(),
        database_name: found.database.database_name.clone(),
        public_port: found.database.public_port,
        tls: found.database.tls,
        tls_only: found.database.tls && engine.refuses_plain(),
        allowed: Settings::read(&found.service)?.allowed,
        certificate_names: certificate.as_deref().map(public::names_in).unwrap_or_default(),
        certificate: certificate.as_deref().map(public::to_trust),
        server_host: server.and_then(|server| server.host),
    };
    Ok((found.target(), connection))
}

/// The whole address for apps, to show once to the person who has just set this password. `None` if
/// they chose the password and can fill it in themselves.
pub async fn url_to_show(
    db: &impl ConnectionTrait,
    id: &str,
    password: &Secret,
    random: bool,
) -> Result<Option<Secret>> {
    let found = find_active(db, id).await?;
    let engine = input::engine(&found.database.engine)?;
    if !random && shows_password(&*engine) {
        return Ok(None);
    }
    let spec = spec(&found.service, &found.database, "", password.clone(), None)?;
    Ok(Some(engine.url(&spec)))
}

/// What the engines need to know about a saved database.
pub fn spec(
    service: &services::Model,
    database: &databases::Model,
    volume_id: &str,
    password: Secret,
    tls: Option<podnest_integrations::databases::Tls>,
) -> Result<DbSpec> {
    let limits = Settings::read(service)?.limits;
    Ok(DbSpec {
        name: service.slug.clone(),
        environment_id: service.environment_id.clone(),
        version: database.version.clone(),
        username: database.username.clone().unwrap_or_default(),
        password,
        database: database.database_name.clone().unwrap_or_default(),
        volume: volume_id.to_owned(),
        memory_mb: limits.memory_mb,
        cpu_milli: limits.cpu_milli,
        tls,
        options: limits.options,
    })
}

/// The start `podnest-` is kept for Podnest's own containers, so such names get something in front.
async fn free_slug(tx: &WriteTx, name: &str) -> Result<String> {
    let slug = services_area::free_slug(tx, name).await?;
    if !slug.starts_with("podnest-") {
        return Ok(slug);
    }
    services_area::free_slug(tx, &format!("db {name}")).await
}

/// Saves a job for `engine`. Jobs of one database run one after the other.
async fn apply_later(cx: &Cx, tx: &WriteTx, service: &services::Model) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({ "handler": APPLY, "service_id": service.id }),
        server_id: service.server_id.clone(),
        group_key: Some(service.id.clone()),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}
