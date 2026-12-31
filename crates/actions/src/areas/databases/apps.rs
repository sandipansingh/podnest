//! What an app gets from a database in its environment, and which apps do.

use podnest_db::{entities::env_vars, kinds::ScopeType, sea_orm::QueryOrder};
use url::Url;

use super::*;
use crate::areas::{
    env_vars::{DatabasePart, FromDatabase, check_value},
    moves::is_moving,
};

/// An env var that apps can get from a database, with the name that most of them look for.
#[derive(Clone, Debug)]
pub struct Variable {
    pub part: DatabasePart,
    pub name: String,
}

/// Everything that this kind of database can give, the whole address first.
pub(super) fn variables(engine: &dyn DatabaseEngine) -> Vec<Variable> {
    if engine.is_file() {
        return Vec::new();
    }
    let url = engine.url(&overview::example(""));
    let scheme = Url::parse(url.expose()).map(|url| url.scheme().to_owned()).unwrap_or_default();
    // Libraries for these look for a name of their own.
    let start = match &*scheme {
        "redis" => "REDIS",
        "mongodb" => "MONGODB",
        _ => "DATABASE",
    };
    let is_there = |part: &DatabasePart| match part {
        DatabasePart::Url | DatabasePart::Host | DatabasePart::Port => true,
        DatabasePart::Username => url.expose().contains(overview::EXAMPLE_USER),
        DatabasePart::Password => shows_password(engine),
        DatabasePart::Name => url.expose().contains(overview::EXAMPLE_DATABASE),
    };
    let named = |part: DatabasePart| Variable {
        part,
        name: format!("{start}_{}", part.as_str().to_uppercase()),
    };
    DatabasePart::ALL.into_iter().filter(is_there).map(named).collect()
}

/// An app that gets env vars from a database.
#[derive(Clone, Debug)]
pub struct ConnectedApp {
    pub service_id: String,
    pub app: String,
    /// Their names.
    pub env_vars: Vec<String>,
}

/// The apps that are connected to this database. Not those in the bin.
pub async fn connected(db: &impl ConnectionTrait, database_id: &str) -> Result<Vec<ConnectedApp>> {
    let vars = env_vars::Entity::find()
        .filter(env_vars::Column::ScopeType.eq(ScopeType::Service))
        .filter(env_vars::Column::DatabaseId.eq(database_id))
        .order_by_asc(env_vars::Column::Name)
        .all(db)
        .await?;
    let apps = services::Entity::find()
        .filter(services::Column::Id.is_in(vars.iter().map(|var| &var.scope_id)))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Name)
        .order_by_asc(services::Column::Id)
        .all(db)
        .await?;
    let connected = |app: services::Model| ConnectedApp {
        env_vars: vars.iter().filter(|v| v.scope_id == app.id).map(|v| v.name.clone()).collect(),
        service_id: app.id,
        app: app.name,
    };
    Ok(apps.into_iter().map(connected).collect())
}

/// The names of the connected apps in one sentence, or nothing. `start` is its beginning.
pub(super) async fn warning(tx: &WriteTx, id: &str, start: &str) -> Result<Option<String>> {
    let apps = connected(&**tx, id).await?;
    let names: Vec<_> = apps.into_iter().map(|app| app.app).collect();
    Ok((!names.is_empty()).then(|| format!("{start} {}.", names.join(", "))))
}

/// What a person needs besides the rights to the app, to give it the addresses of these databases.
/// Nothing for one that is gone, because then no deploy can read it.
pub(in crate::areas) async fn needs_to_connect(
    tx: &WriteTx,
    ids: impl IntoIterator<Item = &str>,
) -> Result<Vec<(String, Target)>> {
    let mut needs = Vec::new();
    for id in ids.into_iter().collect::<std::collections::BTreeSet<_>>() {
        match find_active(&**tx, id).await {
            Ok(found) => needs.push(("databases.update".to_owned(), found.target())),
            Err(Error::NotFound { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(needs)
}

/// The name of a database, also of one in the bin or one that is gone.
pub(in crate::areas) async fn find_name(db: &impl ConnectionTrait, id: &str) -> Result<String> {
    let row = services::Entity::find_by_id(id).one(db).await?;
    Ok(row.map_or_else(|| id.to_owned(), |row| row.name))
}

/// Fails if an app cannot have these parts of a database. Returns the name of the database.
pub(in crate::areas) async fn check_connection(
    db: &impl ConnectionTrait,
    app: &services::Model,
    database_id: &str,
    parts: impl IntoIterator<Item = DatabasePart>,
) -> Result<String> {
    let found = find_active(db, database_id).await?;
    for part in parts {
        check(app, &found, part)?;
    }
    // It still says the old server then.
    for service in [app, &found.service] {
        if is_moving(db, &service.id).await? {
            return Err(Error::conflict(format!(
                "\"{}\" is moving to another server. Try again when it is there.",
                service.name
            )));
        }
    }
    Ok(found.service.name)
}

fn check(app: &services::Model, found: &Found, part: DatabasePart) -> Result<()> {
    if app.environment_id != found.service.environment_id {
        return Err(Error::conflict("The app and the database must be in the same environment."));
    }
    if app.server_id != found.service.server_id {
        return Err(Error::conflict(
            "The app and the database must be on the same server, because only there they reach each \
             other.",
        ));
    }
    let engine = input::engine(&found.database.engine)?;
    if engine.is_file() {
        return Err(Error::conflict(
            "This database is a file, not a server. Give the app its folder instead.",
        ));
    }
    if !variables(&*engine).iter().any(|variable| variable.part == part) {
        let message = format!("This kind of database has no {} for apps.", part.as_str());
        return Err(Error::invalid("part", message));
    }
    Ok(())
}

/// What an app gets now. Only for `engine`. It checks the place again, because the app or the
/// database may have been moved since a person connected them.
pub async fn read_part(cx: &Cx, app: &services::Model, from: &FromDatabase) -> Result<Secret> {
    let gone = |error| match error {
        Error::NotFound { .. } => Error::conflict("The database is not there any more."),
        error => error,
    };
    let found = find_active(cx.db.read(), &from.database_id).await.map_err(gone)?;
    check(app, &found, from.part)?;
    let Found { service, database, .. } = found;
    let sealed = password::newest(&database)?;
    let password = cx.secrets.open(sealed.as_str(), &password_place(&database.id))?;
    let password = Secret::from(String::from_utf8(password).internal()?);
    let engine = input::engine(&database.engine)?;
    let spec = spec(&service, &database, "", password, None)?;
    let value = match from.part {
        DatabasePart::Url => engine.url(&spec),
        DatabasePart::Host => spec.name.into(),
        DatabasePart::Port => engine.port().to_string().into(),
        DatabasePart::Username => spec.username.into(),
        DatabasePart::Password => spec.password,
        DatabasePart::Name => spec.database.into(),
    };
    check_value(&value)?;
    Ok(value)
}
