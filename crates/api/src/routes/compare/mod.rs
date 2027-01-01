//! Two environments of a project side by side, such as staging beside production.
//!
//! It only reads, and it never gives the value of an env var. About two secrets it only says that it
//! did not compare them, because "they are the same" would give one away to whoever knows the other.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Target,
    areas::{
        compose::StackSettings,
        databases::overviews,
        env_vars::{FromDatabase, open},
        environments::Place,
        services::{AppSettings, BaseImage, SourceSpec},
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{env_vars, services},
    kinds::{EnvironmentKind, ScopeType, ServiceKind},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Routes};

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Comparison {
    /// By name. Those that are the same in both have no `differences`
    pub services: Vec<ComparedService>,
    /// Env vars that belong to one of the two environments as a whole
    pub shared: Compared,
    /// Whether env vars were compared. Not if you may not read those of both environments
    pub env_vars: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ComparedService {
    pub name: String,
    pub kind: ServiceKind,
    /// Its ID in the first environment. Empty if it is not there
    pub here_id: Option<String>,
    /// Its ID in the other environment. Empty if it is not there
    pub there_id: Option<String>,
    #[serde(flatten)]
    pub compared: Compared,
}

#[derive(Debug, Default, Serialize, ToSchema)]
pub struct Compared {
    pub differences: Vec<Difference>,
    /// What is in both, but can hold a secret or is in a secret store. This does not say whether it
    /// is the same
    pub not_compared: Vec<NotCompared>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Difference {
    pub kind: DifferenceKind,
    pub name: String,
    pub state: DifferenceState,
    /// The value in the first environment. Never that of an env var
    pub here: Option<Value>,
    /// The value in the other environment. Never that of an env var
    pub there: Option<Value>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NotCompared {
    pub kind: DifferenceKind,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DifferenceKind {
    Setting,
    Source,
    EnvVar,
    /// A pasted Dockerfile, or the files of a Compose project
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DifferenceState {
    OnlyHere,
    OnlyThere,
    Different,
}

/// Compare two environments of a project
///
/// What is only in one of them, and what differs: services by their name, their settings, sources and
/// env vars. Addresses, servers, volumes and scheduled jobs are left out.
#[utoipa::path(get, path = "/environments/{id}/compare/{other}",
    operation_id = "compare_environments",
    params(("id" = String, Path), ("other" = String, Path)),
    responses((status = 200, body = Comparison)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, other)): Path<(String, String)>,
) -> Answer<Comparison> {
    let db = state.cx.db.read();
    let here = Place::find_active(db, &id).await?;
    caller.require("services.read", &any(&here, "service"))?;
    let there = Place::find_active(db, &other).await?;
    caller.require("services.read", &any(&there, "service"))?;
    if here.project.id != there.project.id || id == other {
        return Err(Error::conflict("Choose two environments of the same project.").into());
    }
    // A preview from a fork does not get everything that its environment would give it.
    if [&here, &there].iter().any(|place| place.environment.kind == EnvironmentKind::Preview) {
        return Err(
            Error::conflict("This does not work with the preview of a pull request.").into()
        );
    }
    let may_read = |place| caller.access.allows("env_vars.read", &any(place, "env var"));
    let env_vars = may_read(&here) && may_read(&there);

    let (ours, theirs) = (services_of(db, &id).await?, services_of(db, &other).await?);
    let vars = if env_vars {
        Vars::load(&state, [&here, &there], ours.iter().chain(&theirs)).await?
    } else {
        Vars::default()
    };
    let databases = overviews(db, &ours.iter().chain(&theirs).collect::<Vec<_>>()).await?;
    let mut services = Vec::new();
    for (ours, theirs) in pairs(ours, theirs) {
        let mut compared = Compared::default();
        if let (Some(ours), Some(theirs)) = (&ours, &theirs) {
            compared.settings(ours, theirs);
            let version = |service: &services::Model| {
                let found = databases.get(&service.id)?;
                Some((json!(found.engine_name), json!(found.version)))
            };
            if let (Some(ours), Some(theirs)) = (version(ours), version(theirs)) {
                compared.value(DifferenceKind::Setting, "engine", ours.0, theirs.0);
                compared.value(DifferenceKind::Setting, "version", ours.1, theirs.1);
            }
            let (ours_source, theirs_source) =
                (SourceSpec::find(db, &ours.id).await?, SourceSpec::find(db, &theirs.id).await?);
            compared.sources(ours_source.as_ref(), theirs_source.as_ref());
            if matches!(ours.kind, ServiceKind::App | ServiceKind::Compose) {
                compared.env_vars(&vars, [&here, &there], Some([&ours.id, &theirs.id]));
            }
        }
        let Some(one) = ours.as_ref().or(theirs.as_ref()) else { continue };
        services.push(ComparedService {
            name: one.name.clone(),
            kind: one.kind,
            compared,
            here_id: ours.map(|service| service.id),
            there_id: theirs.map(|service| service.id),
        });
    }
    let mut shared = Compared::default();
    shared.env_vars(&vars, [&here, &there], None);
    Ok(Json(Comparison { services, shared, env_vars }))
}

/// Everything of this kind in an environment.
fn any(place: &Place, kind: &'static str) -> Target {
    Target { id: None, ..place.target(kind, "") }
}

async fn services_of(
    db: &impl ConnectionTrait,
    environment_id: &str,
) -> Result<Vec<services::Model>> {
    let rows = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(environment_id))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Id);
    Ok(rows.all(db).await?)
}

type Pair = (Option<services::Model>, Option<services::Model>);

/// Those with the same name and kind together. If a name is there several times, the oldest ones
/// belong together.
fn pairs(ours: Vec<services::Model>, theirs: Vec<services::Model>) -> Vec<Pair> {
    let mut pairs: Vec<Pair> = ours.into_iter().map(|one| (Some(one), None)).collect();
    for one in theirs {
        let fits = |pair: &&mut Pair| {
            pair.1.is_none()
                && pair
                    .0
                    .as_ref()
                    .is_some_and(|ours| ours.name == one.name && ours.kind == one.kind)
        };
        match pairs.iter_mut().find(fits) {
            Some(pair) => pair.1 = Some(one),
            None => pairs.push((None, Some(one))),
        }
    }
    let name = |pair: &Pair| {
        pair.0.as_ref().or(pair.1.as_ref()).map(|one| one.name.to_lowercase()).unwrap_or_default()
    };
    pairs.sort_by_key(name);
    pairs
}

/// The settings that say something about both, by name. What is sealed, IDs and what Podnest found
/// out itself are left out.
fn settings_of(service: &services::Model) -> BTreeMap<String, Value> {
    let images =
        |all: &[BaseImage]| json!(all.iter().map(|one| &one.image).collect::<BTreeSet<_>>());
    let saved = &service.settings.0;
    let mut all = match service.kind {
        ServiceKind::App => {
            let Ok(read) = AppSettings::read(saved) else { return BTreeMap::new() };
            let mut all = read.shown();
            all["base_images"] = images(&read.base_images);
            all["submodules"] =
                json!(read.submodules.iter().map(|one| &one.repo).collect::<BTreeSet<_>>());
            all
        }
        ServiceKind::Compose => {
            let Ok(read) = StackSettings::read(saved) else { return BTreeMap::new() };
            json!({
                "path": read.path,
                "web": read.web,
                "open_ports": read.open_ports,
                "server_folders": read.server_folders,
                "base_images": images(&read.base_images),
                "memory_mb": read.memory_mb,
                "timeout_seconds": read.timeout_seconds,
                "swarm": read.swarm,
            })
        }
        ServiceKind::Database => json!({
            "image": saved["image"],
            "memory_mb": saved["memory_mb"],
            "cpu_milli": saved["cpu_milli"],
            "options": saved["options"],
        }),
        ServiceKind::Template => json!({
            "template": saved["template"],
            "version": service.version,
            "memory_mb": saved["memory_mb"],
        }),
    };
    let docker = all.as_object_mut().and_then(|all| all.remove("docker"));
    let docker = docker.as_ref().and_then(Value::as_object).into_iter().flatten();
    let docker: Vec<_> =
        docker.map(|(name, value)| (format!("docker.{name}"), value.clone())).collect();
    let all = all.as_object().cloned().unwrap_or_default();
    all.into_iter().chain(docker).collect()
}

impl Compared {
    fn value(&mut self, kind: DifferenceKind, name: &str, here: Value, there: Value) {
        if here == there {
            return;
        }
        let shown = |value: Value| (!value.is_null()).then_some(value);
        self.differences.push(Difference {
            kind,
            name: name.to_owned(),
            state: DifferenceState::Different,
            here: shown(here),
            there: shown(there),
        });
    }

    /// For what has no value to show.
    fn place(&mut self, kind: DifferenceKind, name: &str, here: bool, there: bool) {
        let state = match (here, there) {
            (true, false) => DifferenceState::OnlyHere,
            (false, true) => DifferenceState::OnlyThere,
            _ => return,
        };
        self.differences.push(Difference {
            kind,
            name: name.to_owned(),
            state,
            here: None,
            there: None,
        });
    }

    fn file(&mut self, name: &str, here: bool, there: bool) {
        self.place(DifferenceKind::File, name, here, there);
        if here && there {
            self.not_compared
                .push(NotCompared { kind: DifferenceKind::File, name: name.to_owned() });
        }
    }

    fn settings(&mut self, ours: &services::Model, theirs: &services::Model) {
        let (here, there) = (settings_of(ours), settings_of(theirs));
        let value =
            |all: &BTreeMap<String, Value>, name| all.get(name).cloned().unwrap_or_default();
        for name in here.keys().chain(there.keys()).collect::<BTreeSet<_>>() {
            self.value(DifferenceKind::Setting, name, value(&here, name), value(&there, name));
        }
        let has = |service: &services::Model, name: &str| !service.settings.0[name].is_null();
        match ours.kind {
            ServiceKind::App => {
                self.file("dockerfile", has(ours, "dockerfile"), has(theirs, "dockerfile"));
            }
            ServiceKind::Compose => {
                self.file("compose_file", has(ours, "sealed"), has(theirs, "sealed"));
            }
            ServiceKind::Database | ServiceKind::Template => {}
        }
    }

    fn sources(&mut self, here: Option<&SourceSpec>, there: Option<&SourceSpec>) {
        let all = |source: Option<&SourceSpec>| {
            let mut all = source.map(|source| json!(source)).unwrap_or(json!({}));
            if let Some(all) = all.as_object_mut() {
                all.remove("connection_id");
            }
            all
        };
        let (here, there) = (all(here), all(there));
        for name in ["kind", "repo", "branch", "tag_pattern", "root_dir", "watch_paths"] {
            self.value(DifferenceKind::Source, name, here[name].clone(), there[name].clone());
        }
    }

    /// Those that two services get, or without services those of the environments themselves. What a
    /// service gets from its environment is not said again for each service.
    fn env_vars(&mut self, vars: &Vars, places: [&Place; 2], services: Option<[&String; 2]>) {
        let [here, there] = [0, 1].map(|at| {
            let place = places[at];
            let wider = [&place.project.team_id, &place.project.id, &place.environment.id];
            let all = wider.into_iter().chain(services.map(|ids| ids[at]));
            // The nearest one wins.
            all.flat_map(|id| vars.of(id)).map(|var| (&*var.name, var)).collect::<BTreeMap<_, _>>()
        });
        let own = if services.is_some() { ScopeType::Service } else { ScopeType::Environment };
        for name in here.keys().chain(there.keys()).collect::<BTreeSet<_>>() {
            let (ours, theirs) = (here.get(name), there.get(name));
            if [ours, theirs].into_iter().flatten().all(|var| var.scope != own) {
                continue;
            }
            let kind = DifferenceKind::EnvVar;
            self.place(kind, name, ours.is_some(), theirs.is_some());
            let (Some(ours), Some(theirs)) = (ours, theirs) else { continue };
            match (&ours.value, &theirs.value) {
                (Held::Hidden, _) | (_, Held::Hidden) => {
                    self.not_compared.push(NotCompared { kind, name: (*name).to_owned() });
                }
                (here, there) if here == there && ours.build_time == theirs.build_time => {}
                _ => self.differences.push(Difference {
                    kind,
                    name: (*name).to_owned(),
                    state: DifferenceState::Different,
                    here: None,
                    there: None,
                }),
            }
        }
    }
}

struct Var {
    name: String,
    scope: ScopeType,
    build_time: bool,
    value: Held,
}

/// What may be compared of an env var.
#[derive(PartialEq, Eq)]
enum Held {
    /// A secret, or in a secret store.
    Hidden,
    Plain(String),
    /// The name of a database, and which part of its address. Each environment has its own one.
    Database(String, &'static str),
}

/// By the ID of the team, project, environment or service that they are set for.
#[derive(Default)]
struct Vars(HashMap<String, Vec<Var>>);

impl Vars {
    async fn load(
        state: &AppState,
        places: [&Place; 2],
        services: impl Iterator<Item = &services::Model>,
    ) -> Result<Self> {
        let db = state.cx.db.read();
        let wider = places
            .into_iter()
            .flat_map(|place| [&place.project.team_id, &place.project.id, &place.environment.id]);
        let services: Vec<_> = services.collect();
        let ids: BTreeSet<_> = wider.chain(services.iter().map(|one| &one.id)).collect();
        let rows = env_vars::Entity::find().filter(env_vars::Column::ScopeId.is_in(ids));
        let names: HashMap<_, _> = services.iter().map(|one| (&*one.id, &*one.name)).collect();
        let mut all: HashMap<String, Vec<Var>> = HashMap::new();
        for row in rows.all(db).await? {
            let value = if let Some(from) = FromDatabase::of(&row) {
                // One that is in neither environment any more is told apart by its ID.
                let name = names.get(&*from.database_id).copied().unwrap_or(&from.database_id);
                Held::Database(name.to_owned(), from.part.as_str())
            } else if row.secret {
                Held::Hidden
            } else {
                // Nothing is there if it is in a store.
                let plain = open(&state.cx, &row)?;
                plain.map_or(Held::Hidden, |value| Held::Plain(value.expose().to_owned()))
            };
            all.entry(row.scope_id).or_default().push(Var {
                name: row.name,
                scope: row.scope_type,
                build_time: row.build_time,
                value,
            });
        }
        Ok(Self(all))
    }

    fn of(&self, id: &str) -> impl Iterator<Item = &Var> {
        self.0.get(id).into_iter().flatten()
    }
}
