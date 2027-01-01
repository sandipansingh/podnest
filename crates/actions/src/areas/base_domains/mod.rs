//! A base domain for a project or an environment, such as `dev.shop.com`. Every app there gets
//! `<its short name>.dev.shop.com`, next to its free address.
//!
//! The base is always a name with a star, `*.dev.shop.com`, that an app of the same team already
//! has. So its proof and its certificate are those of that domain, and nothing is checked twice.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{domains, environments, previews, projects, services, settings},
    kinds::{EnvironmentKind, ServiceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, ExprTrait, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    domains::{ACTIVE, star_of},
    environments::Place,
    gate::apply_routes,
    previews::all_forks,
    services::{Found, Reach},
};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// Each project or environment with a base has a row in `settings` with this and its ID. The value
/// is the ID of the domain with the star. `purge` removes it, because it ends in the ID.
const KEY: &str = "base_domain:";

/// What one environment gives its apps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    /// The domain with the star.
    pub domain_id: String,
    /// The app that has it.
    pub service_id: String,
    /// Without the star, such as `dev.shop.com`.
    pub host: String,
    pub team_id: String,
    /// Visitors of all names below it come here, so apps on other servers get no address.
    pub server_id: String,
}

/// The bases that hold now, by environment. One whose star is gone, not proven or another team's
/// is left out.
#[derive(Default)]
pub struct Bases {
    of_environments: HashMap<String, Base>,
    /// Services with code of strangers. Below the base they would get the cookies that the team's
    /// own sites set for the whole domain, and could set such cookies themselves.
    forks: HashSet<String>,
}

impl Bases {
    pub async fn load(db: &impl ConnectionTrait) -> Result<Self> {
        let chosen = all_chosen(db).await?;
        if chosen.is_empty() {
            return Ok(Self::default());
        }
        let stars = Stars::load(db, chosen.values().map(|id| &**id)).await?;
        let of_project = projects::Entity::find()
            .filter(projects::Column::Id.is_in(chosen.keys()))
            .all(db)
            .await?
            .into_iter()
            .map(|project| project.id)
            .collect::<Vec<_>>();
        let rows = environments::Entity::find().filter(
            (environments::Column::Id.is_in(chosen.keys()))
                .or(environments::Column::ProjectId.is_in(of_project))
                .or(environments::Column::Kind.eq(EnvironmentKind::Preview)),
        );
        let rows = rows.all(db).await?;
        let originals = originals(db, &rows).await?;
        let projects = projects::Entity::find()
            .filter(projects::Column::Id.is_in(rows.iter().map(|row| &*row.project_id)));
        let teams: HashMap<String, String> =
            projects.all(db).await?.into_iter().map(|row| (row.id, row.team_id)).collect();
        let mut bases = HashMap::new();
        for row in rows {
            // A preview follows the environment of its app.
            let from = originals.get(&row.id).unwrap_or(&row.id);
            let choice = chosen.get(from).or_else(|| chosen.get(&row.project_id));
            let base = choice.and_then(|id| stars.0.get(id));
            if let Some(base) =
                base.filter(|base| teams.get(&row.project_id) == Some(&base.team_id))
            {
                bases.insert(row.id, base.clone());
            }
        }
        Ok(Self { of_environments: bases, forks: all_forks(db).await? })
    }

    /// The base of a service, if it can have an address below it.
    pub fn of(&self, service: &services::Model) -> Option<&str> {
        let base = self.of_environments.get(&service.environment_id)?;
        let is_own = !self.forks.contains(&service.id);
        let has_pages =
            service.kind != ServiceKind::Database && Reach::of(service) == Reach::Public;
        (has_pages && is_own && base.server_id == service.server_id).then_some(&*base.host)
    }

    /// The address of an app. A Compose project can have more, see `compose::page_addresses`.
    pub fn address(&self, service: &services::Model) -> Option<String> {
        Some(format!("{}.{}", service.slug, self.of(service)?))
    }

    /// The teams that proved the base of these names, by name. Only of those that a service really
    /// has below its base: any other name there, such as the dashboard's, is not the team's.
    pub async fn teams_of(
        &self,
        db: &impl ConnectionTrait,
        hosts: impl IntoIterator<Item = &str>,
    ) -> Result<HashMap<String, String>> {
        if self.of_environments.is_empty() {
            return Ok(HashMap::new());
        }
        let services = services::Entity::find()
            .filter(services::Column::EnvironmentId.is_in(self.of_environments.keys()))
            .filter(services::Column::DeletedAt.is_null());
        let services = services.all(db).await?;
        let team_of = |host: &str| {
            let (name, above) = host.split_once('.')?;
            // The other pages of a Compose project are at `<its short name>--<page>`.
            let slug = name.split_once("--").map_or(name, |(slug, _)| slug);
            let mut own = services.iter().filter(|service| service.slug == slug);
            let service = own.find(|service| self.of(service) == Some(above))?;
            Some(self.of_environments.get(&service.environment_id)?.team_id.clone())
        };
        Ok(hosts.into_iter().filter_map(|host| Some((host.to_owned(), team_of(host)?))).collect())
    }
}

/// The environment of the app that each of these is a preview of.
async fn originals(
    db: &impl ConnectionTrait,
    rows: &[environments::Model],
) -> Result<HashMap<String, String>> {
    let ids = rows.iter().filter(|row| row.kind == EnvironmentKind::Preview).map(|row| &*row.id);
    let previews = previews::Entity::find().filter(previews::Column::EnvironmentId.is_in(ids));
    let previews = previews.all(db).await?;
    let apps = services::Entity::find()
        .filter(services::Column::Id.is_in(previews.iter().map(|row| &*row.service_id)));
    let apps: HashMap<String, String> =
        apps.all(db).await?.into_iter().map(|app| (app.id, app.environment_id)).collect();
    let of = |row: previews::Model| Some((row.environment_id, apps.get(&row.service_id)?.clone()));
    Ok(previews.into_iter().filter_map(of).collect())
}

/// The domains with a star that are proven and lead here, by ID.
struct Stars(HashMap<String, Base>);

impl Stars {
    async fn load<'a>(
        db: &impl ConnectionTrait,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self> {
        let rows = domains::Entity::find()
            .filter(domains::Column::Id.is_in(ids.into_iter().collect::<HashSet<_>>()))
            .filter(domains::Column::Status.eq(ACTIVE))
            .filter(domains::Column::IsOff.eq(false));
        let mut stars = HashMap::new();
        for row in rows.all(db).await? {
            let Some(host) = star_of(&row.host) else { continue };
            let found = match Found::find_active(db, &row.service_id).await {
                Ok(found) => found,
                Err(Error::NotFound { .. }) => continue,
                Err(error) => return Err(error),
            };
            let base = Base {
                domain_id: row.id.clone(),
                service_id: found.service.id,
                host: host.to_owned(),
                team_id: found.place.project.team_id,
                server_id: found.service.server_id,
            };
            stars.insert(row.id, base);
        }
        Ok(Self(stars))
    }
}

/// The stars that a project of this team can choose, by name.
pub async fn choices(db: &impl ConnectionTrait, team_id: &str) -> Result<Vec<Base>> {
    let rows = domains::Entity::find().filter(domains::Column::Host.starts_with("*."));
    let rows: Vec<String> = rows.all(db).await?.into_iter().map(|row| row.id).collect();
    let stars = Stars::load(db, rows.iter().map(|id| &**id)).await?;
    let mut all: Vec<Base> = stars.0.into_values().filter(|base| base.team_id == team_id).collect();
    all.sort_by(|a, b| a.host.cmp(&b.host));
    Ok(all)
}

/// What people chose, by the ID of the project or environment. The domain may be gone since.
async fn all_chosen(db: &impl ConnectionTrait) -> Result<HashMap<String, String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let read = |row: settings::Model| {
        Some((row.key.strip_prefix(KEY)?.to_owned(), row.value?.0.as_str()?.to_owned()))
    };
    Ok(rows.all(db).await?.into_iter().filter_map(read).collect())
}

/// The ID of the domain that a project or environment chose itself.
pub async fn chosen(db: &impl ConnectionTrait, id: &str) -> Result<Option<String>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{KEY}{id}")));
    let value = row.one(db).await?.and_then(|row| row.value);
    Ok(value.and_then(|value| value.0.as_str().map(str::to_owned)))
}

/// What to say before this domain goes or is switched off, if apps have names below it.
pub async fn warning(db: &impl ConnectionTrait, row: &domains::Model) -> Result<Option<String>> {
    let is_base = all_chosen(db).await?.values().any(|id| *id == row.id);
    Ok(is_base.then(|| {
        format!(
            "It is the base domain of a project or environment. The apps there lose their \
             addresses below {}.",
            star_of(&row.host).unwrap_or(&row.host)
        )
    }))
}

/// Where the base is for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project(String),
    /// Wins over the one of its project.
    Environment(String),
}

impl Scope {
    fn id(&self) -> &str {
        let (Self::Project(id) | Self::Environment(id)) = self;
        id
    }

    pub async fn target(&self, db: &impl ConnectionTrait) -> Result<Target> {
        match self {
            Self::Environment(id) => {
                Ok(Place::find_active(db, id).await?.target("environment", id))
            }
            Self::Project(id) => {
                let project = projects::Entity::find_by_id(id)
                    .filter(projects::Column::DeletedAt.is_null())
                    .one(db)
                    .await?
                    .ok_or_else(|| Error::not_found("project"))?;
                Ok(Target {
                    team_id: project.team_id,
                    project_id: Some(project.id),
                    environment_id: None,
                    kind: "project",
                    id: Some(id.clone()),
                })
            }
        }
    }
}

/// Chooses the base domain of a project or an environment, or takes it away.
#[derive(Serialize, Deserialize)]
pub struct SetBaseDomain {
    pub scope: Scope,
    /// The ID of an active domain with a star, of an app of the same team. `None` takes it away.
    pub domain_id: Option<String>,
}

register_action!(SetBaseDomain);

/// The name for the history. The domain may be gone.
async fn describe(db: &impl ConnectionTrait, id: Option<&str>) -> Result<Value> {
    let Some(id) = id else { return Ok(json!({ "base_domain": null })) };
    let row = domains::Entity::find_by_id(id).one(db).await?;
    Ok(json!({ "base_domain": row.map_or_else(|| id.to_owned(), |row| row.host) }))
}

#[async_trait]
impl Action for SetBaseDomain {
    const NAME: &'static str = "base_domains.set";
    // All its apps get a domain by this.
    const PERMISSION: &'static str = "domains.create";
    // It takes names that people may use for something else.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.scope.target(&**tx).await
    }

    /// The names below a star belong to its app until now. So it takes someone who may change it.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let Some(id) = &self.domain_id else { return Ok(Vec::new()) };
        let Some(row) = domains::Entity::find_by_id(id).one(&**tx).await? else {
            return Err(Error::not_found("domain"));
        };
        let place = Found::find_active(&**tx, &row.service_id).await?.place;
        Ok(vec![("domains.update".to_owned(), place.target("domain", id))])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let team_id = self.scope.target(&**tx).await?.team_id;
        let mut warnings = Vec::new();
        if let Some(id) = &self.domain_id {
            let stars = Stars::load(&**tx, [&**id]).await?;
            let Some(base) = stars.0.get(id).filter(|base| base.team_id == team_id) else {
                return Err(Error::invalid(
                    "domain_id",
                    "Choose a domain with a star, such as *.dev.shop.com, that is active at an app \
                     of this team.",
                ));
            };
            warnings.push(format!(
                "Its apps can also be opened below {}. Names there that no app has still lead to \
                 the app with *.{}.",
                base.host, base.host
            ));
        }
        let before = chosen(&**tx, self.scope.id()).await?;
        if before.is_some() && before != self.domain_id {
            warnings.push("The addresses below the earlier base stop working.".to_owned());
        }
        Ok(Change {
            before: describe(&**tx, before.as_deref()).await?,
            after: describe(&**tx, self.domain_id.as_deref()).await?,
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let id = self.scope.id();
        let before = chosen(&**tx, id).await?;
        let key = format!("{KEY}{id}");
        settings::Entity::delete_many().filter(settings::Column::Key.eq(&*key)).exec(&**tx).await?;
        if let Some(domain_id) = &self.domain_id {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(key),
                value: Set(Some(Json(json!(domain_id)))),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        // The addresses change only where the apps with the stars are.
        let mut told = HashSet::new();
        for star in [&before, &self.domain_id].into_iter().flatten() {
            let row = domains::Entity::find_by_id(star).one(&**tx).await?;
            if let Some(row) = row.filter(|row| told.insert(row.service_id.clone())) {
                apply_routes(cx, tx, &row.service_id).await?;
            }
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "scope": self.scope, "domain_id": before }),
            expects: describe(&**tx, self.domain_id.as_deref()).await?,
        };
        Ok((Ref { id: id.to_owned() }, undo))
    }
}
