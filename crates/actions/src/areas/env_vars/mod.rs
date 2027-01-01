//! Env vars of a team, a project, an environment or a service.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{connections, env_vars, projects, teams},
    kinds::{ConnectionKind, ScopeType, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        connections::{find_in_team, target_of},
        databases as databases_area,
        environments::Place,
        services::Found,
    },
    register_action,
};

mod connect;
pub mod expected;
mod paste;
mod refs;
mod share;
#[cfg(test)]
mod tests;

pub(crate) use connect::refuse_connected;
pub use connect::{ConnectDatabase, DatabasePart, DisconnectDatabase, FromDatabase, NewVariable};
pub use paste::{PasteEnvVars, PutBackEnvVars};
pub use refs::fill as fill_others;
pub(crate) use refs::uses_others;
pub use share::ShareEnvVar;

/// Linux takes at most 128 KB in one variable, name included.
const LONGEST_VALUE: usize = 100 * 1024;
const LONGEST_PATH: usize = 500;

/// A place in a secret store, such as Vault. Podnest reads the value there at each deploy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FromStore {
    /// A connection of the kind `secrets`
    pub connection_id: String,
    /// As the store writes it, such as `shop/production#DATABASE_URL`. The provider's fields say
    /// what a path looks like. It is not a secret
    pub path: String,
}

impl FromStore {
    /// Where the value of this env var is, if it is not in Podnest.
    pub fn of(var: &env_vars::Model) -> Option<Self> {
        let connection_id = var.connection_id.clone()?;
        Some(Self { connection_id, path: var.store_path.clone().unwrap_or_default() })
    }

    fn check(&self) -> Result<()> {
        if self.path.trim().is_empty() || self.path.len() > LONGEST_PATH {
            return Err(Error::invalid("path", "Enter where the value is in the store."));
        }
        if self.path.chars().any(char::is_control) {
            return Err(Error::invalid("path", "A path is one line of text."));
        }
        Ok(())
    }

    /// The connection, if it is a secret store of this team.
    async fn connection(&self, tx: &WriteTx, team_id: &str) -> Result<connections::Model> {
        let row = find_in_team(&**tx, team_id, &self.connection_id).await?;
        if row.kind != ConnectionKind::Secrets {
            return Err(Error::invalid("connection_id", "This connection is not a secret store."));
        }
        Ok(row)
    }

    /// For the person who approves it.
    async fn shown(&self, tx: &WriteTx, team_id: &str) -> Result<Value> {
        let name = self.connection(tx, team_id).await?.name;
        Ok(json!({ "connection_id": self.connection_id, "connection": name, "path": self.path }))
    }
}

/// What it takes to use these stores: a path can lead to everything that the connection may read.
async fn needs_of(
    tx: &WriteTx,
    team_id: &str,
    stores: impl IntoIterator<Item = FromStore>,
) -> Result<Vec<(String, Target)>> {
    let mut needs = Vec::new();
    for store in stores {
        let row = store.connection(tx, team_id).await?;
        needs.push(("connections.read".to_owned(), target_of(&row.team_id, &row.id)));
    }
    Ok(needs)
}

/// What it takes to point to these stores and databases.
async fn needs_for(
    tx: &WriteTx,
    team_id: &str,
    store: Option<&FromStore>,
    database: Option<&FromDatabase>,
) -> Result<Vec<(String, Target)>> {
    let mut needs = needs_of(tx, team_id, store.cloned()).await?;
    if let Some(from) = database {
        needs.push(from.need(tx).await?);
    }
    Ok(needs)
}

/// What it takes to copy the env vars of these projects, environments and services within a team.
pub(crate) async fn needs_to_copy(
    tx: &WriteTx,
    team_id: &str,
    scope_ids: &[String],
) -> Result<Vec<(String, Target)>> {
    let vars = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeId.is_in(scope_ids))
        .filter(
            Condition::any()
                .add(env_vars::Column::ConnectionId.is_not_null())
                .add(env_vars::Column::DatabaseId.is_not_null()),
        )
        .all(&**tx)
        .await?;
    let databases = vars.iter().filter_map(|var| var.database_id.as_deref());
    let mut needs = databases_area::needs_to_connect(tx, databases).await?;
    let mut ids: Vec<_> = vars.into_iter().filter_map(|var| var.connection_id).collect();
    ids.sort();
    ids.dedup();
    // One that is gone gives nothing away, and the next deploy says so.
    let need = |id: String| ("connections.read".to_owned(), target_of(team_id, &id));
    needs.extend(ids.into_iter().map(need));
    Ok(needs)
}

/// Where the value of an env var is sealed.
pub fn place(id: &str) -> String {
    format!("env_vars:{id}")
}

/// The target of what belongs to a team, project, environment or service that is not in the bin.
pub async fn scope_target(
    db: &impl ConnectionTrait,
    scope_type: ScopeType,
    scope_id: &str,
) -> Result<Target> {
    let mut target = Target {
        team_id: String::new(),
        project_id: None,
        environment_id: None,
        kind: "env var",
        id: None,
    };
    match scope_type {
        ScopeType::Team => {
            let team = teams::Entity::find_by_id(scope_id).one(db).await?;
            target.team_id = team.ok_or_else(|| Error::not_found("team"))?.id;
        }
        ScopeType::Project => {
            let project = projects::Entity::find_by_id(scope_id).one(db).await?;
            let project = project.filter(|project| project.deleted_at.is_none());
            let project = project.ok_or_else(|| Error::not_found("project"))?;
            target.team_id = project.team_id;
            target.project_id = Some(project.id);
        }
        ScopeType::Environment => {
            target = Target {
                id: None,
                ..Place::find_active(db, scope_id).await?.target("env var", "")
            };
        }
        ScopeType::Service => {
            let place = Found::find_active(db, scope_id).await?.place;
            target = Target { id: None, ..place.target("env var", "") };
        }
    }
    Ok(target)
}

#[derive(Serialize, Deserialize)]
pub struct CreateEnvVar {
    id: String,
    pub scope_type: ScopeType,
    pub scope_id: String,
    pub name: String,
    #[serde(with = "for_sealing")]
    pub value: Secret,
    pub secret: bool,
    pub build_time: bool,
    /// Where the value is instead. Then `value` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<FromStore>,
    /// The same, for a part of the address of a database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<FromDatabase>,
}

impl CreateEnvVar {
    pub fn new(
        scope_type: ScopeType,
        scope_id: impl Into<String>,
        name: impl Into<String>,
        value: Secret,
    ) -> Self {
        Self {
            id: new_id("var"),
            scope_type,
            scope_id: scope_id.into(),
            name: name.into(),
            value,
            secret: true,
            build_time: true,
            store: None,
            database: None,
        }
    }

    /// One whose value is read from a secret store at each deploy.
    pub fn from_store(
        scope_type: ScopeType,
        scope_id: impl Into<String>,
        name: impl Into<String>,
        store: FromStore,
    ) -> Self {
        Self { store: Some(store), ..Self::new(scope_type, scope_id, name, Secret::from("")) }
    }

    /// One that an app gets from a database at each deploy.
    pub fn from_database(
        service_id: impl Into<String>,
        name: impl Into<String>,
        from: FromDatabase,
    ) -> Self {
        Self {
            secret: from.part.is_secret(),
            build_time: false,
            database: Some(from),
            ..Self::new(ScopeType::Service, service_id, name, Secret::from(""))
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        check_name(&self.name)?;
        let has_value = !self.value.expose().is_empty();
        if let Some(store) = &self.store {
            check_store(store, Some(self.secret), has_value)?;
        }
        if let Some(from) = &self.database {
            from.check(Some(self.secret), has_value || self.store.is_some())?;
        }
        check_value(&self.value)
    }
}

register_action!(CreateEnvVar);

#[async_trait]
impl Action for CreateEnvVar {
    const NAME: &'static str = "env_vars.create";
    const PERMISSION: &'static str = "env_vars.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let target = scope_target(&**tx, self.scope_type, &self.scope_id).await?;
        Ok(Target { id: Some(self.id.clone()), ..target })
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let team_id = self.target(tx).await?.team_id;
        needs_for(tx, &team_id, self.store.as_ref(), self.database.as_ref()).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.check()?;
        check_free(tx, self.scope_type, &self.scope_id, &self.name).await?;
        let mut after = json!({
            "name": self.name,
            "scope_type": self.scope_type,
            "scope_id": self.scope_id,
            "secret": self.secret,
            "build_time": self.build_time,
        });
        if let Some(store) = &self.store {
            can_use_stores(tx, self.scope_type, &self.scope_id).await?;
            after["store"] = store.shown(tx, &self.target(tx).await?.team_id).await?;
        }
        if let Some(from) = &self.database {
            after["database"] = from.shown(tx, self.scope_type, &self.scope_id).await?;
        }
        Ok(Change { after, ..Default::default() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        let elsewhere = self.store.is_some() || self.database.is_some();
        if elsewhere { Vec::new() } else { vec![("value", self.value.clone())] }
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let sealed = cx.secrets.seal(self.value.expose().as_bytes(), &place(&self.id))?;
        let row = env_vars::ActiveModel {
            id: Set(self.id.clone()),
            scope_type: Set(self.scope_type),
            scope_id: Set(self.scope_id.clone()),
            name: Set(self.name.clone()),
            value_sealed: Set(sealed.into()),
            secret: Set(self.secret),
            build_time: Set(self.build_time),
            connection_id: Set(self.store.as_ref().map(|store| store.connection_id.clone())),
            store_path: Set(self.store.as_ref().map(|store| store.path.clone())),
            database_id: Set(self.database.as_ref().map(|from| from.database_id.clone())),
            database_part: Set(self.database.as_ref().map(|from| from.part.as_str().to_owned())),
        };
        env_vars::Entity::insert(row).exec_without_returning(&**tx).await?;
        let undo = Undo::Run {
            action: DeleteEnvVar::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&find(tx, &self.id).await?),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

#[derive(Serialize, Deserialize)]
pub struct ChangeEnvVar {
    id: String,
    #[serde(with = "maybe_sealed")]
    pub value: Option<Secret>,
    /// Where the value is from now on, instead of in Podnest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<FromStore>,
    /// The same, for a part of the address of a database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<FromDatabase>,
    pub secret: Option<bool>,
    pub build_time: Option<bool>,
}

impl ChangeEnvVar {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            value: None,
            store: None,
            database: None,
            secret: None,
            build_time: None,
        }
    }

    /// Whether nobody may see it from now on. What comes from elsewhere never becomes visible.
    fn secret(&self, var: &env_vars::Model) -> bool {
        self.store.is_some()
            || self.secret.unwrap_or(match &self.database {
                Some(from) => from.part.is_secret(),
                None => var.secret,
            })
    }
}

register_action!(ChangeEnvVar);

#[async_trait]
impl Action for ChangeEnvVar {
    const NAME: &'static str = "env_vars.change";
    const PERMISSION: &'static str = "env_vars.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let team_id = self.target(tx).await?.team_id;
        needs_for(tx, &team_id, self.store.as_ref(), self.database.as_ref()).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let var = find(tx, &self.id).await?;
        if let Some(store) = &self.store {
            check_store(store, self.secret, self.value.is_some())?;
            can_use_stores(tx, var.scope_type, &var.scope_id).await?;
        }
        if let Some(from) = &self.database {
            from.check(self.secret, self.value.is_some() || self.store.is_some())?;
        }
        if let Some(value) = &self.value {
            check_value(value)?;
        }
        let secret = self.secret(&var);
        if var.secret && !secret && self.value.is_none() && self.database.is_none() {
            let message = "A secret value is never shown again. Enter a new value to make it \
                           visible.";
            return Err(Error::invalid("value", message));
        }
        let mut after = describe(&var);
        after["secret"] = json!(secret);
        after["build_time"] = json!(self.build_time.unwrap_or(var.build_time));
        if self.value.is_some() {
            after["version"] = json!("new");
        }
        if self.value.is_some() || self.store.is_some() || self.database.is_some() {
            after.as_object_mut().map(|after| (after.remove("store"), after.remove("database")));
        }
        if let Some(store) = &self.store {
            after["version"] = json!("new");
            after["store"] = store.shown(tx, &self.target(tx).await?.team_id).await?;
        }
        if let Some(from) = &self.database {
            after["version"] = json!("new");
            after["database"] = from.shown(tx, var.scope_type, &var.scope_id).await?;
        }
        Ok(Change { before: describe(&var), after, warnings: Vec::new() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        self.value.iter().map(|value| ("value", value.clone())).collect()
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let var = find(tx, &self.id).await?;
        let old = open(cx, &var)?;
        let moves = self.value.is_some() || self.store.is_some() || self.database.is_some();
        let mut args = json!({
            "id": self.id,
            // Making it secret again must not depend on the value, but the value goes back too.
            "value": old.as_ref().filter(|_| moves).map(Secret::expose),
            "secret": var.secret,
            "build_time": var.build_time,
        });
        if let Some(store) = FromStore::of(&var).filter(|_| moves) {
            args["store"] = json!(store);
        }
        if let Some(from) = FromDatabase::of(&var).filter(|_| moves) {
            args["database"] = json!(from);
        }
        let secret = self.secret(&var);
        let build_time = self.build_time.unwrap_or(var.build_time);
        let mut row = var.into_active_model();
        if moves {
            let value = self.value.as_ref().map_or("", Secret::expose);
            row.value_sealed = Set(cx.secrets.seal(value.as_bytes(), &place(&self.id))?.into());
            row.connection_id = Set(self.store.as_ref().map(|store| store.connection_id.clone()));
            row.store_path = Set(self.store.as_ref().map(|store| store.path.clone()));
            let from = self.database.as_ref();
            row.database_id = Set(from.map(|from| from.database_id.clone()));
            row.database_part = Set(from.map(|from| from.part.as_str().to_owned()));
        }
        row.secret = Set(secret);
        row.build_time = Set(build_time);
        let expects = describe(&row.update(&**tx).await?);
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

#[derive(Serialize, Deserialize)]
pub struct DeleteEnvVar {
    pub id: String,
}

register_action!(DeleteEnvVar);

#[async_trait]
impl Action for DeleteEnvVar {
    const NAME: &'static str = "env_vars.delete";
    const PERMISSION: &'static str = "env_vars.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&find(tx, &self.id).await?);
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let var = find(tx, &self.id).await?;
        let value = open(cx, &var)?;
        let mut args = json!({
            "id": var.id,
            "scope_type": var.scope_type,
            "scope_id": var.scope_id,
            "name": var.name,
            "value": value.as_ref().map_or("", Secret::expose),
            "secret": var.secret,
            "build_time": var.build_time,
        });
        if let Some(store) = FromStore::of(&var) {
            args["store"] = json!(store);
        }
        if let Some(from) = FromDatabase::of(&var) {
            args["database"] = json!(from);
        }
        env_vars::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let undo = Undo::Run { action: CreateEnvVar::NAME, args, expects: Value::Null };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// The value of an env var, or nothing if it is in a secret store or a database: see
/// [`FromStore::of`] and [`FromDatabase::of`]. Only for `engine` and for sealing it again.
pub fn open(cx: &Cx, var: &env_vars::Model) -> Result<Option<Secret>> {
    if var.connection_id.is_some() || var.database_id.is_some() {
        return Ok(None);
    }
    let bytes = cx.secrets.open(var.value_sealed.as_str(), &place(&var.id))?;
    let text = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("{} is not text", var.id))?;
    Ok(Some(Secret::from(text)))
}

async fn check_free(tx: &WriteTx, scope_type: ScopeType, scope_id: &str, name: &str) -> Result<()> {
    let there = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeType.eq(scope_type))
        .filter(env_vars::Column::ScopeId.eq(scope_id))
        .filter(env_vars::Column::Name.eq(name))
        .one(&**tx)
        .await?;
    match there {
        Some(_) => Err(Error::conflict(format!("{name} is already set here."))),
        None => Ok(()),
    }
}

async fn find(tx: &WriteTx, id: &str) -> Result<env_vars::Model> {
    let var = env_vars::Entity::find_by_id(id).one(&**tx).await?;
    var.ok_or_else(|| Error::not_found("env var"))
}

async fn target(tx: &WriteTx, id: &str) -> Result<Target> {
    let var = find(tx, id).await?;
    let target = scope_target(&**tx, var.scope_type, &var.scope_id).await?;
    Ok(Target { id: Some(var.id), ..target })
}

/// Holds nothing of the value. `version` changes with every new value, so undo notices one. It is
/// a part of the random start of the sealed text.
fn describe(var: &env_vars::Model) -> Value {
    let version: String = var.value_sealed.as_str().chars().skip(3).take(12).collect();
    let mut all = json!({
        "name": var.name,
        "scope_type": var.scope_type,
        "scope_id": var.scope_id,
        "version": version,
        "secret": var.secret,
        "build_time": var.build_time,
    });
    // Left out otherwise, because the records from before it do not have it.
    if let Some(store) = FromStore::of(var) {
        all["store"] = json!(store);
    }
    if let Some(from) = FromDatabase::of(var) {
        all["database"] = json!(from);
    }
    all
}

fn check_store(store: &FromStore, secret: Option<bool>, has_value: bool) -> Result<()> {
    if has_value {
        return Err(Error::invalid("value", "Enter a value or a place in a store, not both."));
    }
    if secret == Some(false) {
        let message = "A value from a secret store is always secret.";
        return Err(Error::invalid("secret", message));
    }
    store.check()
}

/// Databases and one-click services do not get their values at a deploy.
async fn can_use_stores(tx: &WriteTx, scope_type: ScopeType, scope_id: &str) -> Result<()> {
    if scope_type != ScopeType::Service {
        return Ok(());
    }
    let kind = Found::find_active(&**tx, scope_id).await?.service.kind;
    if !matches!(kind, ServiceKind::App | ServiceKind::Compose) {
        let message = "Only apps and Compose projects can have values from a secret store.";
        return Err(Error::conflict(message));
    }
    Ok(())
}

/// Dots and dashes are allowed, because images such as Elasticsearch ask for `discovery.type`.
fn check_name(name: &str) -> Result<()> {
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    if name.is_empty()
        || name.len() > 200
        || name.starts_with(|c: char| !c.is_ascii_alphabetic() && c != '_')
        || !name.chars().all(fine)
    {
        let message =
            "Use only the letters A to Z, digits, _, . and -, and start with a letter or _.";
        return Err(Error::invalid("name", message));
    }
    Ok(())
}

/// Whether a container can get this value.
pub fn check_value(value: &Secret) -> Result<()> {
    if value.expose().contains('\0') {
        return Err(Error::invalid("value", "The value has a zero byte, which Linux refuses."));
    }
    if value.expose().len() >= LONGEST_VALUE {
        return Err(Error::invalid("value", "The value is longer than 100 KB."));
    }
    Ok(())
}

/// Like `for_sealing`, for a value that may be missing.
pub(crate) mod maybe_sealed {
    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Secret>, to: S) -> Result<S::Ok, S::Error> {
        value.as_ref().map(Secret::expose).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Secret>, D::Error> {
        Option::deserialize(from)
    }
}
