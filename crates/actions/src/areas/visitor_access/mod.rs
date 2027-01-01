//! Who may visit the apps of a whole environment or project: everyone, people who know a password,
//! or people who sign in to Podnest. So ten staging apps are closed with one choice, and a new one
//! is closed from its first moment.
//!
//! The choice of an environment wins over that of its project. An app keeps what it has itself: its
//! own password takes the place of the shared one, and its own login gate stays on. `gate::is_on`,
//! `gate::all_on`, `site_rules::all` and `site_rules::login_of` already count this in.

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use anyhow::Context;
use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{environments, previews, projects, services, settings},
    kinds::{EnvironmentKind, ServiceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, ExprTrait, QueryFilter,
        QuerySelect, Select,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    environments::Place,
    gate,
    services::Found,
    site_rules::{self, Login, ShownLogin},
};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// The choice of a project or environment is a row in `settings` with this and its ID. `purge`
/// removes it, because it ends in the ID.
const KEY: &str = "visitor_access:";

/// What people may read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "access", rename_all = "snake_case")]
pub enum Shared {
    /// Only an environment has this, so that it does not follow its project.
    Open,
    Password {
        login: ShownLogin,
    },
    SignIn,
}

/// The same with the hash of the password.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "access", rename_all = "snake_case")]
pub enum Access {
    Open,
    Password { login: Login },
    SignIn,
}

impl Access {
    fn shown(&self) -> Shared {
        match self {
            Self::Open => Shared::Open,
            Self::SignIn => Shared::SignIn,
            Self::Password { login } => Shared::Password { login: login.shown() },
        }
    }
}

/// Where a choice was made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project(String),
    Environment(String),
}

impl Scope {
    pub fn id(&self) -> &str {
        let (Self::Project(id) | Self::Environment(id)) = self;
        id
    }

    pub async fn target(&self, db: &impl ConnectionTrait) -> Result<Target> {
        match self {
            Self::Environment(id) => {
                Ok(Place::find_active(db, id).await?.target("environment", id))
            }
            Self::Project(id) => {
                let project =
                    projects::Entity::find_by_id(id).filter(projects::Column::DeletedAt.is_null());
                let project = project.one(db).await?.ok_or_else(|| Error::not_found("project"))?;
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

fn key(id: &str) -> String {
    format!("{KEY}{id}")
}

fn place(id: &str) -> String {
    format!("settings.value_sealed:{}", key(id))
}

/// One that cannot be read may have kept somebody out, so then people have to sign in.
fn shown(row: &settings::Model) -> Shared {
    let value = row.value.as_ref().map_or(Value::Null, |value| value.0.clone());
    serde_json::from_value(value).unwrap_or_else(|error| {
        tracing::error!("{} cannot be read, so visitors have to sign in: {error}", row.key);
        Shared::SignIn
    })
}

/// What one project or environment chose itself.
pub async fn chosen(db: &impl ConnectionTrait, id: &str) -> Result<Option<Shared>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(id))).one(db).await?;
    Ok(row.as_ref().map(shown))
}

/// All choices, by the ID of the project or environment.
async fn rows(db: &impl ConnectionTrait) -> Result<HashMap<String, settings::Model>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let named = |row: settings::Model| Some((row.key.strip_prefix(KEY)?.to_owned(), row));
    Ok(rows.all(db).await?.into_iter().filter_map(named).collect())
}

/// What holds for services, by their ID. One that nobody closed is left out.
#[derive(Debug, Default)]
pub struct All {
    of: HashMap<String, (Scope, Shared)>,
    rows: HashMap<String, settings::Model>,
}

impl All {
    /// With `service_id`, only for this one.
    pub async fn load(db: &impl ConnectionTrait, service_id: Option<&str>) -> Result<Self> {
        let rows = rows(db).await?;
        // Nobody uses it, so this is all that it costs.
        if rows.is_empty() {
            return Ok(Self::default());
        }
        // Only what is needed: the settings of a Compose project can be megabytes.
        let wanted = services::Entity::find()
            .select_only()
            .columns([services::Column::Id, services::Column::EnvironmentId]);
        let wanted = match service_id {
            Some(id) => wanted.filter(services::Column::Id.eq(id)),
            None => wanted.filter(services::Column::DeletedAt.is_null()),
        };
        let wanted: Vec<(String, String)> = wanted.into_tuple().all(db).await?;
        let only = service_id.and(wanted.first()).map(|(_, environment_id)| &**environment_id);
        let places = Self::environments(db, &rows, only).await?;
        let of = wanted.into_iter().filter_map(|(id, environment_id)| {
            let scope = places.get(&environment_id)?;
            let shared = shown(rows.get(scope.id())?);
            (shared != Shared::Open).then(|| (id, (scope.clone(), shared)))
        });
        Ok(Self { of: of.collect(), rows })
    }

    /// Which choice holds in each environment, or only in this one.
    async fn environments(
        db: &impl ConnectionTrait,
        rows: &HashMap<String, settings::Model>,
        only: Option<&str>,
    ) -> Result<HashMap<String, Scope>> {
        let all = light_environments();
        let all = match only {
            Some(id) => all.filter(environments::Column::Id.eq(id)),
            None => all.filter(
                (environments::Column::Id.is_in(rows.keys()))
                    .or(environments::Column::ProjectId.is_in(rows.keys()))
                    .or(environments::Column::Kind.eq(EnvironmentKind::Preview)),
            ),
        };
        let all: Vec<Light> = all.into_tuple().all(db).await?;
        let originals = originals(db, &all).await?;
        let scope = |(id, project_id, _): Light| {
            // A preview shows the same app, so it follows the environment of that.
            let from = originals.get(&id).unwrap_or(&id);
            let scope = if rows.contains_key(from) {
                Scope::Environment(from.clone())
            } else if rows.contains_key(&project_id) {
                Scope::Project(project_id)
            } else {
                return None;
            };
            Some((id, scope))
        };
        Ok(all.into_iter().filter_map(scope).collect())
    }

    pub fn of(&self, service_id: &str) -> Option<&(Scope, Shared)> {
        self.of.get(service_id)
    }

    /// The services whose visitors have to sign in.
    pub fn with_sign_in(&self) -> impl Iterator<Item = &String> {
        self.of.iter().filter(|(_, (_, shared))| *shared == Shared::SignIn).map(|(id, _)| id)
    }

    /// The services with a shared password.
    pub fn with_password(&self) -> impl Iterator<Item = (&String, &Scope)> {
        let has = |shared: &Shared| matches!(shared, Shared::Password { .. });
        self.of.iter().filter(move |(_, (_, one))| has(one)).map(|(id, (scope, _))| (id, scope))
    }

    /// The name and the hash of a shared password.
    pub fn login(&self, cx: &Cx, scope: &Scope) -> Result<Login> {
        let row = self.rows.get(scope.id()).context("the choice is gone").internal()?;
        match open(cx, scope.id(), row)? {
            Access::Password { login } => Ok(login),
            _ => Err(anyhow::anyhow!("there is no password")).internal(),
        }
    }
}

/// The ID of an environment, that of its project, and its kind.
type Light = (String, String, EnvironmentKind);

fn light_environments() -> Select<environments::Entity> {
    use environments::Column::{Id, Kind, ProjectId};
    environments::Entity::find().select_only().columns([Id, ProjectId, Kind])
}

/// The environment of the app that each of these shows a change of.
async fn originals(db: &impl ConnectionTrait, rows: &[Light]) -> Result<HashMap<String, String>> {
    let ids = rows.iter().filter(|(_, _, kind)| *kind == EnvironmentKind::Preview);
    let previews: Vec<(String, String)> = previews::Entity::find()
        .select_only()
        .columns([previews::Column::EnvironmentId, previews::Column::ServiceId])
        .filter(previews::Column::EnvironmentId.is_in(ids.map(|(id, ..)| &**id)))
        .into_tuple()
        .all(db)
        .await?;
    let apps: Vec<(String, String)> = services::Entity::find()
        .select_only()
        .columns([services::Column::Id, services::Column::EnvironmentId])
        .filter(services::Column::Id.is_in(previews.iter().map(|(_, app)| &**app)))
        .into_tuple()
        .all(db)
        .await?;
    let apps: HashMap<String, String> = apps.into_iter().collect();
    let of = |(id, app): (String, String)| Some((id, apps.get(&app)?.clone()));
    Ok(previews.into_iter().filter_map(of).collect())
}

fn open(cx: &Cx, id: &str, row: &settings::Model) -> Result<Access> {
    Ok(match shown(row) {
        Shared::Open => Access::Open,
        Shared::SignIn => Access::SignIn,
        Shared::Password { login } => {
            let sealed = row.value_sealed.as_ref().context("the password is missing").internal()?;
            let hash = cx.secrets.open(sealed.as_str(), &place(id))?;
            let hash = String::from_utf8(hash).internal()?.into();
            Access::Password { login: Login { username: login.username, hash } }
        }
    })
}

async fn save(cx: &Cx, tx: &WriteTx, id: &str, access: Option<&Access>) -> Result<()> {
    settings::Entity::delete_many().filter(settings::Column::Key.eq(key(id))).exec(&**tx).await?;
    let Some(access) = access else { return Ok(()) };
    let sealed = match access {
        Access::Password { login } => {
            Some(cx.secrets.seal(login.hash.expose().as_bytes(), &place(id))?)
        }
        _ => None,
    };
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key(id)),
        value: Set(Some(Json(json!(access.shown())))),
        value_sealed: Set(sealed.map(Into::into)),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// For a copy of a project or environment, before the apps in it are copied. Without it, everyone
/// could open them.
pub(super) async fn copy(cx: &Cx, tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(from)));
    let Some(row) = row.one(&**tx).await? else { return Ok(()) };
    let access = open(cx, from, &row)?;
    save(cx, tx, to, Some(&access)).await
}

/// What a copy of an app needs as its own, because the shared choice where it goes is not the same.
#[derive(Clone)]
pub(super) enum Kept {
    Nothing,
    SignIn,
    Login(Login),
}

/// For all apps that are copied from one environment to another, so it is asked only once for them.
pub(super) async fn to_keep(cx: &Cx, tx: &WriteTx, from: &str, to: &str) -> Result<Kept> {
    let Some((scope, shared, row)) = of_environment(tx, from).await? else {
        return Ok(Kept::Nothing);
    };
    if of_environment(tx, to).await?.is_some_and(|(_, there, _)| there == shared) {
        return Ok(Kept::Nothing);
    }
    Ok(match open(cx, scope.id(), &row)? {
        Access::Open => Kept::Nothing,
        Access::SignIn => Kept::SignIn,
        Access::Password { login } => Kept::Login(login),
    })
}

/// What holds in one environment.
async fn of_environment(
    tx: &WriteTx,
    id: &str,
) -> Result<Option<(Scope, Shared, settings::Model)>> {
    let mut rows = rows(&**tx).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let scope = All::environments(&**tx, &rows, Some(id)).await?.remove(id);
    let found = scope.and_then(|scope| Some((rows.remove(scope.id())?, scope)));
    Ok(found.map(|(row, scope)| (scope, shown(&row), row)))
}

/// For a copy of an app, after its own rules.
pub(super) async fn keep_closed(cx: &Cx, tx: &WriteTx, kept: Kept, to: &str) -> Result<()> {
    match kept {
        Kept::Nothing => Ok(()),
        Kept::SignIn => gate::save(tx, to, true).await,
        Kept::Login(login) => site_rules::give_login(cx, tx, to, login).await,
    }
}

/// Chooses who may visit the apps of a project or an environment.
#[derive(Serialize, Deserialize)]
pub struct SetVisitorAccess {
    pub scope: Scope,
    /// `None` takes the choice away. Then an environment follows its project, and a project leaves
    /// it to each app.
    pub access: Option<Access>,
}

register_action!(SetVisitorAccess);

impl SetVisitorAccess {
    /// What is saved. A project that is open is one without a choice.
    fn wanted(&self) -> Result<Option<&Access>> {
        if let Some(Access::Password { login }) = &self.access {
            login.check()?;
        }
        let is_project = matches!(self.scope, Scope::Project(_));
        Ok(self.access.as_ref().filter(|access| !(is_project && **access == Access::Open)))
    }

    /// The IDs and names of the services that this can touch.
    async fn services(&self, db: &impl ConnectionTrait) -> Result<Vec<(String, String)>> {
        let environments = light_environments();
        let of = match &self.scope {
            Scope::Project(id) => environments.filter(environments::Column::ProjectId.eq(id)),
            // Its previews are environments of their own.
            Scope::Environment(id) => {
                let project = Place::find(db, id).await?.project.id;
                environments.filter(environments::Column::ProjectId.eq(project))
            }
        };
        let of: Vec<Light> = of.into_tuple().all(db).await?;
        let originals = originals(db, &of).await?;
        let of = of.into_iter().map(|(id, ..)| id).filter(|id| match &self.scope {
            Scope::Project(_) => true,
            Scope::Environment(own) => originals.get(id).unwrap_or(id) == own,
        });
        let services = services::Entity::find()
            .select_only()
            .columns([services::Column::Id, services::Column::Name])
            .filter(services::Column::EnvironmentId.is_in(of))
            .filter(services::Column::Kind.ne(ServiceKind::Database))
            .filter(services::Column::DeletedAt.is_null());
        Ok(services.into_tuple().all(db).await?)
    }
}

fn describe(shared: Option<&Shared>) -> Value {
    json!({ "visitor_access": shared })
}

#[async_trait]
impl Action for SetVisitorAccess {
    const NAME: &'static str = "visitor_access.set";
    // The same as for the password and the login gate of one app.
    const PERMISSION: &'static str = "services.update";
    // It can open all apps to everyone, or close them to their visitors.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.scope.target(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = chosen(&**tx, self.scope.id()).await?;
        let after = self.wanted()?.map(Access::shown);
        // What holds here without a choice of its own.
        let above = match &self.scope {
            Scope::Project(_) => None,
            Scope::Environment(id) => {
                let place = Place::find_active(&**tx, id).await?;
                // A choice here would do nothing, and its apps would stay open.
                if place.environment.kind == EnvironmentKind::Preview {
                    return Err(Error::conflict(
                        "A preview follows the environment of its app. Choose it there.",
                    ));
                }
                chosen(&**tx, &place.project.id).await?
            }
        };
        let holds = |own: &Option<Shared>| {
            own.clone().or_else(|| above.clone()).filter(|shared| *shared != Shared::Open)
        };
        let (was, will) = (holds(&before), holds(&after));
        let mut warnings = Vec::new();
        if was != will {
            warnings.push(match (&was, &will) {
                (_, None) => "Everyone on the internet can open the apps here that have no password \
                              or login of their own."
                    .to_owned(),
                (_, Some(Shared::SignIn)) => "Visitors of all apps here have to sign in to Podnest. \
                                              Other programs, such as webhooks, do not get in."
                    .to_owned(),
                (Some(Shared::Password { .. }), Some(_)) => {
                    "The name or password changes.".to_owned()
                }
                _ => "Visitors of all apps here need the password, and so do other programs, such as \
                      webhooks. An app with a password of its own keeps that."
                    .to_owned(),
            });
        }
        if will.is_some() && will != was {
            for (id, name) in self.services(&**tx).await? {
                if let Some(open) = super::ports::unguarded(&**tx, &id).await? {
                    warnings.push(format!("{name}: {open}"));
                }
            }
        }
        Ok(Change { before: describe(before.as_ref()), after: describe(after.as_ref()), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let id = self.scope.id();
        let row = settings::Entity::find().filter(settings::Column::Key.eq(key(id)));
        let row = row.one(&**tx).await?;
        let before = row.as_ref().map(|row| open(cx, id, row)).transpose();
        let wanted = self.wanted()?;
        save(cx, tx, id, wanted).await?;
        let undo = match before {
            Ok(access) => Undo::Run {
                action: Self::NAME,
                args: json!(Self { scope: self.scope.clone(), access }),
                expects: describe(wanted.map(Access::shown).as_ref()),
            },
            Err(error) => {
                tracing::error!("the shared password of {id} cannot be read: {error}");
                let reason = "The password before this could not be read.".to_owned();
                Undo::Impossible { reason }
            }
        };
        // One for each, because only the service says which servers its visitors come through: in a
        // cluster or right after a move there are several.
        for (id, _) in self.services(&**tx).await? {
            gate::apply_routes(cx, tx, &id).await?;
        }
        Ok((Ref { id: id.to_owned() }, undo))
    }
}

/// Who may visit this service because of its environment or project, and where that was chosen.
pub async fn of_service(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<Option<(Scope, Shared)>> {
    Ok(All::load(db, Some(service_id)).await?.of.remove(service_id))
}

/// Says that an app leaves a place where visitors need more than where it goes.
pub(super) async fn warning_of_move(
    tx: &WriteTx,
    service: &Found,
    to: &Place,
) -> Result<Option<String>> {
    let Some((_, now)) = of_service(&**tx, &service.service.id).await? else { return Ok(None) };
    let there = match chosen(&**tx, &to.environment.id).await? {
        Some(own) => Some(own),
        None => chosen(&**tx, &to.project.id).await?,
    };
    if there.as_ref() == Some(&now) {
        return Ok(None);
    }
    Ok(Some(
        "Its environment asks visitors for a password or a sign-in, and the other one does not do \
         the same. Set a password or the login gate on the app itself if it should stay closed."
            .to_owned(),
    ))
}
