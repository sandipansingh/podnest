//! Env vars that an app gets from a database in its environment, such as its whole address.
//!
//! Only the place is saved here. `engine` reads the value when it starts a version, so a changed
//! password arrives without anybody copying it.

use podnest_db::{entities::services, sea_orm::QueryOrder};

use super::*;
use crate::areas::databases::{check_connection, find_name};

#[cfg(test)]
mod tests;

/// A part of what an app needs to connect to a database.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DatabasePart {
    /// The whole address, with the password in it
    Url,
    Host,
    Port,
    Username,
    Password,
    /// The name of the database inside the server
    Name,
}

impl DatabasePart {
    pub const ALL: [Self; 6] =
        [Self::Url, Self::Host, Self::Port, Self::Username, Self::Password, Self::Name];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::Host => "host",
            Self::Port => "port",
            Self::Username => "username",
            Self::Password => "password",
            Self::Name => "name",
        }
    }

    /// The others are words that a log is full of, and must stay readable there.
    pub fn is_secret(self) -> bool {
        matches!(self, Self::Url | Self::Password)
    }
}

/// A part of the address of a database in the app's environment. Podnest reads it there at each
/// deploy
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FromDatabase {
    /// The ID of the database's service
    pub database_id: String,
    pub part: DatabasePart,
}

impl FromDatabase {
    /// Which database has the value of this env var, if one does.
    pub fn of(var: &env_vars::Model) -> Option<Self> {
        let database_id = var.database_id.clone()?;
        let saved = var.database_part.as_deref();
        // An unknown one is from a newer Podnest, which this one refuses to follow anyway.
        let part = DatabasePart::ALL.into_iter().find(|part| Some(part.as_str()) == saved)?;
        Some(Self { database_id, part })
    }

    pub(super) fn check(&self, secret: Option<bool>, has_other: bool) -> Result<()> {
        if has_other {
            let message = "Enter a value or choose a database, not both.";
            return Err(Error::invalid("value", message));
        }
        if self.part.is_secret() && secret == Some(false) {
            let message = "The password of a database is always secret.";
            return Err(Error::invalid("secret", message));
        }
        Ok(())
    }

    /// Whoever may change the database can set its password, so an app of theirs may have it too.
    pub(super) async fn need(&self, tx: &WriteTx) -> Result<(String, Target)> {
        let needs = databases_area::needs_to_connect(tx, [&*self.database_id]).await?;
        needs.into_iter().next().ok_or_else(|| Error::not_found("database"))
    }

    /// For the person who approves it. Fails if this app cannot have it.
    pub(super) async fn shown(
        &self,
        tx: &WriteTx,
        scope_type: ScopeType,
        scope_id: &str,
    ) -> Result<Value> {
        if scope_type != ScopeType::Service {
            let message = "Only a single app or Compose project can be connected to a database.";
            return Err(Error::conflict(message));
        }
        let app = app(tx, scope_id).await?;
        let database =
            check_connection(&**tx, &app.service, &self.database_id, [self.part]).await?;
        Ok(json!({ "database_id": self.database_id, "database": database, "part": self.part }))
    }
}

async fn app(tx: &WriteTx, id: &str) -> Result<Found> {
    let found = Found::find_active(&**tx, id).await?;
    if !matches!(found.service.kind, ServiceKind::App | ServiceKind::Compose) {
        let message = "Only apps and Compose projects can be connected to a database.";
        return Err(Error::conflict(message));
    }
    Ok(found)
}

/// One of the env vars that connect an app.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewVariable {
    id: String,
    pub name: String,
    pub part: DatabasePart,
    pub secret: bool,
    pub build_time: bool,
}

/// Gives an app the address of a database, as one env var or as several.
#[derive(Serialize, Deserialize)]
pub struct ConnectDatabase {
    pub service_id: String,
    pub database_id: String,
    variables: Vec<NewVariable>,
}

impl ConnectDatabase {
    pub fn new<N: Into<String>>(
        service_id: impl Into<String>,
        database_id: impl Into<String>,
        variables: impl IntoIterator<Item = (N, DatabasePart)>,
    ) -> Self {
        let variable = |(name, part): (N, DatabasePart)| NewVariable {
            id: new_id("var"),
            name: name.into(),
            part,
            secret: part.is_secret(),
            build_time: false,
        };
        Self {
            service_id: service_id.into(),
            database_id: database_id.into(),
            variables: variables.into_iter().map(variable).collect(),
        }
    }

    /// Gives them to its builds too.
    #[must_use]
    pub fn build_time(mut self, build_time: bool) -> Self {
        self.variables.iter_mut().for_each(|variable| variable.build_time = build_time);
        self
    }

    fn check(&self) -> Result<()> {
        if self.variables.is_empty() || self.variables.len() > DatabasePart::ALL.len() {
            return Err(Error::invalid(
                "variables",
                "Choose what the app gets, at most 6 env vars.",
            ));
        }
        for (index, NewVariable { name, .. }) in self.variables.iter().enumerate() {
            check_name(name)?;
            if self.variables[..index].iter().any(|other| other.name == *name) {
                return Err(Error::invalid("name", format!("{name} is there twice.")));
            }
        }
        Ok(())
    }
}

register_action!(ConnectDatabase);

#[async_trait]
impl Action for ConnectDatabase {
    const NAME: &'static str = "env_vars.connect_database";
    const PERMISSION: &'static str = "env_vars.create";
    // The app can then read and change everything in the database.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        scope_target(&**tx, ScopeType::Service, &self.service_id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let from = FromDatabase { database_id: self.database_id.clone(), part: DatabasePart::Url };
        Ok(vec![from.need(tx).await?])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.check()?;
        let app = app(tx, &self.service_id).await?;
        let parts = self.variables.iter().map(|variable| variable.part);
        let database = check_connection(&**tx, &app.service, &self.database_id, parts).await?;
        for variable in &self.variables {
            check_free(tx, ScopeType::Service, &self.service_id, &variable.name).await?;
        }
        let mut warnings =
            vec!["The app can then read and change everything in this database.".to_owned()];
        if app.service.live_deploy_id.is_some() {
            warnings.push("It gets them with its next deploy.".to_owned());
        }
        let shown = |variable: &NewVariable| {
            json!({
                "name": variable.name,
                "part": variable.part,
                "build_time": variable.build_time,
            })
        };
        let after = json!({
            "app": app.service.name,
            "database": database,
            "env_vars": self.variables.iter().map(shown).collect::<Vec<_>>(),
        });
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        for variable in &self.variables {
            let new = CreateEnvVar {
                id: variable.id.clone(),
                secret: variable.secret,
                build_time: variable.build_time,
                ..CreateEnvVar::from_database(
                    &self.service_id,
                    &variable.name,
                    FromDatabase { database_id: self.database_id.clone(), part: variable.part },
                )
            };
            new.apply(cx, tx).await?;
        }
        let back = DisconnectDatabase {
            service_id: self.service_id.clone(),
            database_id: self.database_id.clone(),
            only: Some(self.variables.iter().map(|variable| variable.id.clone()).collect()),
        };
        let undo = Undo::Run {
            action: DisconnectDatabase::NAME,
            args: json!(back),
            expects: back.preview(tx).await?.before,
        };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

/// Takes all env vars away that an app has from a database.
#[derive(Serialize, Deserialize)]
pub struct DisconnectDatabase {
    pub service_id: String,
    pub database_id: String,
    /// Only these, to undo what made them.
    only: Option<Vec<String>>,
}

impl DisconnectDatabase {
    pub fn new(service_id: impl Into<String>, database_id: impl Into<String>) -> Self {
        Self { service_id: service_id.into(), database_id: database_id.into(), only: None }
    }

    async fn vars(&self, tx: &WriteTx) -> Result<Vec<env_vars::Model>> {
        let mut found = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(ScopeType::Service))
            .filter(env_vars::Column::ScopeId.eq(&*self.service_id))
            .filter(env_vars::Column::DatabaseId.eq(&*self.database_id));
        if let Some(only) = &self.only {
            found = found.filter(env_vars::Column::Id.is_in(only));
        }
        Ok(found.order_by_asc(env_vars::Column::Id).all(&**tx).await?)
    }
}

register_action!(DisconnectDatabase);

#[async_trait]
impl Action for DisconnectDatabase {
    const NAME: &'static str = "env_vars.disconnect_database";
    const PERMISSION: &'static str = "env_vars.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        scope_target(&**tx, ScopeType::Service, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let vars = self.vars(tx).await?;
        if vars.is_empty() {
            return Err(Error::conflict("This app is not connected to this database."));
        }
        let before = json!({ "env_vars": vars.iter().map(describe).collect::<Vec<_>>() });
        let warnings = vec![
            "The app keeps the connection until its next deploy. If it should lose it for good, \
             change the password of the database too."
                .to_owned(),
        ];
        Ok(Change { before, warnings, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let vars = self.vars(tx).await?;
        let ids = vars.iter().map(|var| &var.id);
        env_vars::Entity::delete_many().filter(env_vars::Column::Id.is_in(ids)).exec(&**tx).await?;
        let again = |var: env_vars::Model| {
            let part = FromDatabase::of(&var)?.part;
            let env_vars::Model { id, name, secret, build_time, .. } = var;
            Some(NewVariable { id, name, part, secret, build_time })
        };
        let back = ConnectDatabase {
            service_id: self.service_id.clone(),
            database_id: self.database_id.clone(),
            variables: vars.into_iter().filter_map(again).collect(),
        };
        let undo =
            Undo::Run { action: ConnectDatabase::NAME, args: json!(back), expects: Value::Null };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

/// Fails if the app is connected to a database, which stays when the app goes to another
/// environment.
pub(crate) async fn refuse_connected(tx: &WriteTx, app: &services::Model) -> Result<()> {
    let var = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeType.eq(ScopeType::Service))
        .filter(env_vars::Column::ScopeId.eq(&*app.id))
        .filter(env_vars::Column::DatabaseId.is_not_null())
        .one(&**tx)
        .await?;
    let Some(var) = var else { return Ok(()) };
    let database = find_name(&**tx, var.database_id.as_deref().unwrap_or_default()).await?;
    Err(Error::conflict(format!(
        "{} comes from the database \"{database}\", which stays in its environment. Disconnect the \
         app from it first.",
        var.name
    )))
}
