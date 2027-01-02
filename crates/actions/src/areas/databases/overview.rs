//! What the dashboard shows about databases: the kinds a person can choose, and how each one is.

use std::collections::HashMap;

use anyhow::Context;
use podnest_db::{
    entities::jobs,
    kinds::JobState,
    sea_orm::{QueryOrder, QuerySelect},
};
use podnest_integrations::{Label, Provider, providers};

use super::*;

pub(super) const EXAMPLE_USER: &str = "SomeUser";
pub(super) const EXAMPLE_DATABASE: &str = "SomeDatabase";
const EXAMPLE_PASSWORD: &str = "PASSWORD";

/// A database that is only used to see what a kind makes of it.
pub(super) fn example(version: &str) -> DbSpec {
    DbSpec {
        name: "db".into(),
        environment_id: "env".into(),
        version: version.into(),
        username: EXAMPLE_USER.into(),
        password: Secret::from(EXAMPLE_PASSWORD),
        database: EXAMPLE_DATABASE.into(),
        volume: "data".into(),
        memory_mb: 1024,
        cpu_milli: None,
        tls: None,
        options: Options::new(),
    }
}

/// False for a kind whose address holds a token instead, which only the server can make.
pub(super) fn shows_password(engine: &dyn DatabaseEngine) -> bool {
    engine.url(&example("")).expose().contains(EXAMPLE_PASSWORD)
}

/// A kind of database that this install offers.
#[derive(Clone, Debug)]
pub struct Kind {
    pub id: &'static str,
    pub name: &'static str,
    /// The default first.
    pub versions: &'static [&'static str],
    /// Whether it is a file that apps get as a folder, and not a server.
    pub is_file: bool,
    pub tls: bool,
    /// Whether a program outside that does not ask for TLS is refused.
    pub tls_only: bool,
    pub least_memory_mb: u64,
    /// Whether a person can change settings of its program.
    pub has_options: bool,
    /// False if a username does nothing.
    pub has_username: bool,
    pub has_database_name: bool,
    pub experimental: bool,
}

/// Sorted by name.
pub fn kinds() -> Result<Vec<Kind>> {
    let mut kinds = providers::<dyn DatabaseEngine>().map(kind).collect::<Result<Vec<_>>>()?;
    kinds.sort_by_key(|kind| kind.name.to_lowercase());
    Ok(kinds)
}

fn kind(provider: &Provider<dyn DatabaseEngine>) -> Result<Kind> {
    let engine = input::engine(provider.id)?;
    let versions = engine.versions();
    let mut spec = example(versions.first().copied().unwrap_or_default());
    // The address holds everything that an app needs.
    let url = engine.url(&spec);
    let least_memory_mb = input::MEMORY_STEPS.into_iter().find(|&memory_mb| {
        spec.memory_mb = memory_mb;
        engine.container(&spec).is_ok()
    });
    Ok(Kind {
        id: provider.id,
        name: provider.name,
        versions,
        is_file: engine.is_file(),
        tls: engine.supports_tls(),
        tls_only: engine.refuses_plain(),
        has_options: engine.rules().is_some(),
        least_memory_mb: least_memory_mb.context("a kind of database never starts")?,
        has_username: url.expose().contains(EXAMPLE_USER),
        has_database_name: url.expose().contains(EXAMPLE_DATABASE),
        experimental: provider.label == Label::Experimental,
    })
}

/// `engine` sets this in the payload of a job while it downloads the database's image.
pub const DOWNLOADING: &str = "downloading";

/// What `engine` did last with a database. It does not say whether the database crashed later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    /// Its image is not on the server yet.
    Downloading,
    /// Its data goes into another version. It runs for most of that time.
    Updating,
    Running,
    Stopped,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Overview {
    pub engine: String,
    /// Apps open a file, and there is no server to connect to.
    pub is_file: bool,
    pub engine_name: String,
    pub version: String,
    pub state: State,
    /// Why it failed, for a person.
    pub problem: Option<String>,
    /// Set if its data would be lost with its container.
    pub misplaced: Option<Misplaced>,
}

/// By the service's ID. Services that are no databases are left out.
pub async fn overviews(
    db: &impl ConnectionTrait,
    services: &[&services::Model],
) -> Result<HashMap<String, Overview>> {
    let services: HashMap<_, _> = services
        .iter()
        .filter(|service| service.kind == ServiceKind::Database)
        .map(|service| (service.id.as_str(), *service))
        .collect();
    if services.is_empty() {
        return Ok(HashMap::new());
    }
    let ids = || services.keys().copied();
    let last = jobs::Entity::find()
        .select_only()
        .column_as(jobs::Column::Id.max(), "id")
        .filter(jobs::Column::GroupKey.is_in(ids()))
        .group_by(jobs::Column::GroupKey)
        .into_tuple::<String>()
        .all(db)
        .await?;
    let jobs = jobs::Entity::find().filter(jobs::Column::Id.is_in(last)).all(db).await?;
    let mut jobs: HashMap<_, _> =
        jobs.into_iter().filter_map(|job| Some((job.group_key.clone()?, job))).collect();
    let rows = databases::Entity::find()
        .filter(databases::Column::ServiceId.is_in(ids()))
        .order_by_asc(databases::Column::Id)
        .all(db)
        .await?;
    let mut misplaced = misplaced(db, ids()).await?;
    let mut found = HashMap::new();
    for row in rows {
        let stopped = Settings::read(services[row.service_id.as_str()])?.stopped;
        let job = jobs.remove(&row.service_id);
        let (state, problem) = match job.map(|job| (job.state, job.error, job.payload.0)) {
            // Then the version from before goes on.
            Some((JobState::Failed, error, payload)) if payload["handler"] == UPGRADE => {
                (if stopped { State::Stopped } else { State::Running }, error)
            }
            Some((JobState::Failed, error, _)) => (State::Failed, error),
            _ if stopped => (State::Stopped, None),
            Some((JobState::Running, _, payload)) if payload[DOWNLOADING] == true => {
                (State::Downloading, None)
            }
            Some((JobState::Waiting | JobState::Running, _, payload))
                if payload["handler"] == UPGRADE =>
            {
                (State::Updating, None)
            }
            Some((JobState::Waiting | JobState::Running, ..)) => (State::Starting, None),
            _ => (State::Running, None),
        };
        let misplaced = misplaced.remove(&row.service_id);
        let name = providers::<dyn DatabaseEngine>().find(|kind| kind.id == row.engine);
        found.insert(
            row.service_id,
            Overview {
                is_file: input::engine(&row.engine).is_ok_and(|engine| engine.is_file()),
                engine_name: name.map_or_else(|| row.engine.clone(), |kind| kind.name.to_owned()),
                engine: row.engine,
                version: row.version,
                state,
                problem,
                misplaced,
            },
        );
    }
    Ok(found)
}
