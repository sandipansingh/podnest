//! A team's accounts at other companies: Git hosts, DNS providers, clouds and others.

mod address;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{connections, domains, env_vars, services, sources},
    kinds::{ConnectionKind, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, ModelTrait, PaginatorTrait, QueryFilter, QueryOrder,
    },
};
use podnest_integrations::{
    Field, Integration, Kind, Provider, ProviderInfo, Settings, ai::AiProvider, all,
    clouds::CloudProvider, dns::DnsProvider, git::GitHost, log_sinks::LogSink, open_with,
    registries::ImageRegistry, secret_stores::SecretStore,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::{
        compose::projects_with_registry,
        domains::{all_records, star_accounts},
        servers::cloud::rented_through,
    },
    instance_team, mark, register_action,
};

/// Nobody has tried it yet. Whoever uses a connection may write something better.
pub const UNCHECKED: &str = "unchecked";

/// How many DNS records a warning names.
const MOST_NAMED: usize = 5;

/// What a person filled in, by the field's id. In a change, empty removes a field.
pub type Fields = BTreeMap<String, Option<Secret>>;

#[derive(Debug, Serialize)]
pub struct ConnectionRef {
    pub id: String,
}

/// Opens a saved connection for use: `open::<dyn DnsProvider>(&cx, &row).await`.
///
/// First make sure that it belongs to the right team, best with `find_in_team`.
///
/// Only a connection of the first team may lead into a private network, now and whenever Podnest
/// connects.
pub async fn open<T>(cx: &Cx, row: &connections::Model) -> Result<Box<T>>
where
    T: ?Sized + Integration,
    Provider<T>: inventory::Collect,
{
    if kind_of(row.kind) != T::KIND {
        return Err(Error::conflict(format!("The connection {} is of another kind.", row.name)));
    }
    let first_team = instance_team(cx.db.read()).await? == row.team_id;
    open_with::<T>(&row.provider, read_settings(&cx.secrets, row)?, first_team)
}

/// A connection of this team. One of another team counts as missing.
pub async fn find_in_team(
    db: &impl ConnectionTrait,
    team_id: &str,
    id: &str,
) -> Result<connections::Model> {
    let row = connections::Entity::find_by_id(id)
        .filter(connections::Column::TeamId.eq(team_id))
        .one(db)
        .await?;
    row.ok_or_else(|| Error::not_found("connection"))
}

/// The opened settings, with the secret ones. Never show them; `provider` tells which are secret.
pub fn read_settings(secrets: &SecretBox, row: &connections::Model) -> Result<Settings> {
    let plain = secrets.open(row.settings_sealed.as_str(), &place(&row.id))?;
    serde_json::from_slice(&plain).internal()
}

/// Whether it is for github.com, and not for a company's own GitHub. A repository of the same name there
/// is another one, so only such a connection says anything about a public repository.
pub fn is_github_com(secrets: &SecretBox, row: &connections::Model) -> bool {
    row.provider == "github"
        && read_settings(secrets, row).is_ok_and(|settings| {
            settings.get("url").is_none_or(|url| url.expose().trim().is_empty())
        })
}

/// Describes a provider. `None` if there is none of this name.
pub fn provider(kind: ConnectionKind, id: &str) -> Option<ProviderInfo> {
    let kind = kind_of(kind);
    all().into_iter().find(|provider| provider.kind == kind && provider.id == id)
}

/// The kind of provider that a connection has.
pub fn kind_of(kind: ConnectionKind) -> Kind {
    match kind {
        ConnectionKind::Git => Kind::Git,
        ConnectionKind::Dns => Kind::Dns,
        ConnectionKind::Registry => Kind::Registries,
        ConnectionKind::Secrets => Kind::SecretStores,
        ConnectionKind::Logs => Kind::LogSinks,
        ConnectionKind::Cloud => Kind::Clouds,
        ConnectionKind::Ai => Kind::Ai,
    }
}

/// Saves an account of the team. It does not connect.
#[derive(Serialize, Deserialize)]
pub struct CreateConnection {
    id: String,
    pub team_id: String,
    pub kind: ConnectionKind,
    pub provider: String,
    pub name: String,
    #[serde(with = "fields")]
    pub settings: Fields,
}

impl CreateConnection {
    pub fn new(
        team_id: String,
        kind: ConnectionKind,
        provider: String,
        name: String,
        settings: Fields,
    ) -> Self {
        Self { id: new_id("con"), team_id, kind, provider, name, settings }
    }
}

register_action!(CreateConnection);

#[async_trait]
impl Action for CreateConnection {
    const NAME: &'static str = "connections.create";
    const PERMISSION: &'static str = "connections.create";
    /// It gives Podnest access to something, and its address may be inside the server's network.
    const RISK: Risk = Risk::Risky;
    type Output = ConnectionRef;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target_of(&self.team_id, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check(self.kind, &self.provider, &filled(&self.settings))?;
        let provider = find_provider(self.kind, &self.provider)?;
        let mut after = shown(tx, &self.team_id, &provider, &self.settings).await?;
        after["name"] = json!(clean_name(&self.name)?);
        after["kind"] = json!(self.kind);
        after["provider"] = json!(self.provider);
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ConnectionRef, Undo)> {
        let row = connections::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            kind: Set(self.kind),
            provider: Set(self.provider.clone()),
            name: Set(clean_name(&self.name)?),
            settings_sealed: Set(seal(&cx.secrets, &self.id, &filled(&self.settings))?.into()),
            status: Set(UNCHECKED.to_owned()),
        };
        let row = row.insert(&**tx).await?;
        let undo = Undo::Run {
            action: DeleteConnection::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&row),
        };
        Ok((ConnectionRef { id: row.id }, undo))
    }
}

/// Brings a deleted connection back as it was. It has a name of its own, so that the bin finds it.
#[derive(Serialize, Deserialize)]
pub struct RestoreConnection(CreateConnection);

register_action!(RestoreConnection);

#[async_trait]
impl Action for RestoreConnection {
    const NAME: &'static str = "connections.restore";
    const PERMISSION: &'static str = "connections.delete";
    const RISK: Risk = Risk::Risky;
    type Output = ConnectionRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.0.target(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.0.preview(tx).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ConnectionRef, Undo)> {
        self.0.apply(cx, tx).await
    }
}

/// Changes a connection. What is empty stays as it is.
#[derive(Serialize, Deserialize)]
pub struct ChangeConnection {
    pub id: String,
    pub name: Option<String>,
    /// Only the fields that change.
    #[serde(with = "fields")]
    pub settings: Fields,
}

register_action!(ChangeConnection);

#[async_trait]
impl Action for ChangeConnection {
    const NAME: &'static str = "connections.change";
    const PERMISSION: &'static str = "connections.update";
    const RISK: Risk = Risk::Risky;
    type Output = ConnectionRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target_of(&row.team_id, &row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let mut after = json!({});
        let mut warnings = Vec::new();
        if !self.settings.is_empty() {
            let provider = find_provider(row.kind, &row.provider)?;
            after = shown(tx, &row.team_id, &provider, &self.settings).await?;
            // The saved settings are sealed, so here nobody knows whether the address is another.
            let missing = |field: &&Field| {
                field.secret && field.required && !self.settings.contains_key(field.id)
            };
            let moves = after["settings"].as_object().is_some_and(|shown| !shown.is_empty());
            if let (true, Some(field)) = (moves, provider.fields.iter().find(missing)) {
                warnings.push(format!(
                    "This only works if the address and the other settings stay the same. To \
                     change them, fill in the field \"{}\" again too.",
                    field.name
                ));
            }
        }
        if let Some(name) = &self.name {
            after["name"] = json!(clean_name(name)?);
        }
        Ok(Change { before: self.before(&row), after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ConnectionRef, Undo)> {
        let old = find(tx, &self.id).await?;
        let mut undo = Self {
            id: self.id.clone(),
            name: self.name.as_ref().map(|_| old.name.clone()),
            settings: Fields::new(),
        };
        let mut row = old.clone().into_active_model();
        if let Some(name) = &self.name {
            row.name = Set(clean_name(name)?);
        }
        if !self.settings.is_empty() {
            let mut settings = read_settings(&cx.secrets, &old)?;
            self.check_secrets(&old, &settings)?;
            for (field, value) in &self.settings {
                let before = match value {
                    Some(value) => settings.insert(field.clone(), value.clone()),
                    None => settings.remove(field),
                };
                undo.settings.insert(field.clone(), before);
            }
            check(old.kind, &old.provider, &settings)?;
            row.settings_sealed = Set(seal(&cx.secrets, &old.id, &settings)?.into());
            row.status = Set(UNCHECKED.to_owned());
        }
        let row = row.update(&**tx).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            expects: undo.before(&row),
            args: serde_json::to_value(undo).internal()?,
        };
        Ok((ConnectionRef { id: row.id }, undo))
    }
}

impl ChangeConnection {
    /// Only what this change touches, so that undo refuses exactly when that was changed since.
    fn before(&self, row: &connections::Model) -> Value {
        let mut before = json!({});
        if self.name.is_some() {
            before["name"] = json!(row.name);
        }
        if !self.settings.is_empty() {
            before["settings_mark"] = json!(mark(&row.settings_sealed));
        }
        before
    }

    /// Whoever changes the address could have the saved token sent to a server of their own, and
    /// read it there. So the secrets must be filled in again together with any other field.
    fn check_secrets(&self, row: &connections::Model, saved: &Settings) -> Result<()> {
        let provider = provider(row.kind, &row.provider);
        let fields = provider.map(|provider| provider.fields).unwrap_or_default();
        let is_secret = |name: &str| fields.iter().any(|field| field.id == name && field.secret);
        let moves = self
            .settings
            .iter()
            .any(|(name, value)| !is_secret(name) && value.as_ref() != saved.get(name));
        let kept = |name: &&String| is_secret(name) && !self.settings.contains_key(*name);
        match saved.keys().find(kept) {
            Some(name) if moves => {
                let message = "Fill in the secret fields again too. Otherwise a changed address \
                               could be used to find out what is saved in them.";
                Err(Error::invalid(name, message))
            }
            _ => Ok(()),
        }
    }
}

/// Forgets a connection. At the other company nothing changes.
#[derive(Serialize, Deserialize)]
pub struct DeleteConnection {
    pub id: String,
}

register_action!(DeleteConnection);

#[async_trait]
impl Action for DeleteConnection {
    const NAME: &'static str = "connections.delete";
    const PERMISSION: &'static str = "connections.delete";
    const RISK: Risk = Risk::Risky;
    type Output = ConnectionRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target_of(&row.team_id, &row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let before = describe(&row);
        // The database would forget which ones they are, so nothing could bring it back.
        let used = sources::Entity::find()
            .filter(sources::Column::ConnectionId.eq(&self.id))
            .count(&**tx)
            .await?
            + projects_with_registry(tx, &self.id).await?
            + used_in_settings(tx, &self.id).await?;
        let values = env_vars::Entity::find()
            .filter(env_vars::Column::ConnectionId.eq(&self.id))
            .count(&**tx)
            .await?;
        if values > 0 {
            return Err(Error::conflict(format!(
                "{} from this store, counting the bin. Change that first.",
                if values == 1 {
                    "1 env var still comes".into()
                } else {
                    format!("{values} env vars still come")
                }
            )));
        }
        let services = match used {
            0 => {
                let left = records_left(tx, &row).await?;
                let warnings = left.into_iter().chain(stars_left(tx, &row).await?).collect();
                return Ok(Change { before, warnings, ..Default::default() });
            }
            1 => "1 service still gets".to_owned(),
            count => format!("{count} services still get"),
        };
        Err(Error::conflict(format!(
            "{services} code or images through this connection, counting the bin. Change that \
             first."
        )))
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ConnectionRef, Undo)> {
        let row = find(tx, &self.id).await?;
        // Without it, Podnest could not give the server back, and it would be paid for on and on.
        if let Some(name) = rented_through(cx, tx, &self.id).await? {
            return Err(Error::conflict(format!(
                "The server {name} was rented through this connection. Give it back first, or \
                 remove it here."
            )));
        }
        let settings = read_settings(&cx.secrets, &row)?;
        let again = RestoreConnection(CreateConnection {
            id: row.id.clone(),
            team_id: row.team_id.clone(),
            kind: row.kind,
            provider: row.provider.clone(),
            name: row.name.clone(),
            settings: settings.into_iter().map(|(name, value)| (name, Some(value))).collect(),
        });
        row.delete(&**tx).await?;
        let undo = Undo::Run {
            action: RestoreConnection::NAME,
            args: serde_json::to_value(again).internal()?,
            expects: Value::Null,
        };
        Ok((ConnectionRef { id: self.id.clone() }, undo))
    }
}

/// How many apps get private base images or submodules through this connection.
async fn used_in_settings(tx: &WriteTx, id: &str) -> Result<u64> {
    let apps = services::Entity::find()
        .filter(services::Column::Kind.eq(ServiceKind::App))
        .all(&**tx)
        .await?;
    let uses = |app: &&services::Model| {
        let named = ["base_images", "submodules"].map(|name| app.settings.0[name].as_array());
        named.into_iter().flatten().flatten().any(|one| one["connection_id"] == id)
    };
    Ok(apps.iter().filter(uses).count() as u64)
}

/// What to know before a DNS account goes through which Podnest made records for domains.
async fn records_left(tx: &WriteTx, row: &connections::Model) -> Result<Option<String>> {
    if row.kind != ConnectionKind::Dns {
        return Ok(None);
    }
    let mut left: Vec<String> = all_records(&**tx)
        .await?
        .into_values()
        .flat_map(|records| records.made)
        .filter(|made| made.sure && made.account.connection_id == row.id)
        .map(|made| made.record)
        .collect();
    left.sort();
    let (count, them) = match left.len() {
        0 => return Ok(None),
        1 => ("1 DNS record".to_owned(), "It stays"),
        count => (format!("{count} DNS records"), "They stay"),
    };
    let mut names = left.iter().take(MOST_NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
    if left.len() > MOST_NAMED {
        names += &format!(" and {} more", left.len() - MOST_NAMED);
    }
    Ok(Some(format!(
        "Podnest made {count} through this connection: {names}. {them} at the provider, and \
         Podnest can no longer remove what it made there. To have that done, remove the records \
         on the pages of their domains first."
    )))
}

/// The domains with a star that get their certificate through this account.
async fn stars_left(tx: &WriteTx, row: &connections::Model) -> Result<Option<String>> {
    let chosen = star_accounts(&**tx).await?;
    let through = chosen.into_iter().filter(|(_, one)| one.account.connection_id == row.id);
    let ids: Vec<String> = through.map(|(id, _)| id).collect();
    let stars = domains::Entity::find()
        .filter(domains::Column::Id.is_in(ids))
        .order_by_asc(domains::Column::Host)
        .all(&**tx)
        .await?;
    if stars.is_empty() {
        return Ok(None);
    }
    let mut names =
        stars.iter().take(MOST_NAMED).map(|star| &*star.host).collect::<Vec<_>>().join(", ");
    if stars.len() > MOST_NAMED {
        names += &format!(" and {} more", stars.len() - MOST_NAMED);
    }
    Ok(Some(format!(
        "Podnest gets the certificate of {names} through this connection. It can no longer renew \
         it, so browsers stop opening these names when it ends."
    )))
}

fn find_provider(kind: ConnectionKind, id: &str) -> Result<ProviderInfo> {
    provider(kind, id).ok_or_else(|| {
        Error::invalid("provider", format!("There is no provider {id} of this kind."))
    })
}

fn field(provider: &ProviderInfo, name: &str) -> Result<&'static Field> {
    let field = provider.fields.iter().find(|field| field.id == name);
    field.ok_or_else(|| Error::invalid(name, format!("{} has no field {name}.", provider.name)))
}

/// What a person who approves the change has to see: the values that are not secret, above all the
/// address, and which secret ones are filled in. Refuses an address that the team may not use.
async fn shown(
    tx: &WriteTx,
    team_id: &str,
    provider: &ProviderInfo,
    fields: &Fields,
) -> Result<Value> {
    let private_allowed = instance_team(&**tx).await? == team_id;
    let mut settings = BTreeMap::new();
    let mut secrets = Vec::new();
    for (name, value) in fields {
        if field(provider, name)?.secret {
            secrets.push(name);
            continue;
        }
        let value = value.as_ref().map(Secret::expose);
        let typed = value.unwrap_or_default().trim();
        // The address of a registry is written as in the name of an image.
        let bare = provider.kind == Kind::Registries && name == "address" && !typed.contains("://");
        let web = if bare { format!("https://{typed}") } else { typed.to_owned() };
        address::check(name, &web, private_allowed)?;
        settings.insert(name, value);
    }
    Ok(json!({ "settings": settings, "secrets": secrets }))
}

/// Whether the provider accepts these settings. It does not connect, and `shown` has checked the
/// addresses, so it takes them all.
fn check(kind: ConnectionKind, id: &str, settings: &Settings) -> Result<()> {
    let provider = find_provider(kind, id)?;
    for name in settings.keys() {
        field(&provider, name)?;
    }
    let settings = settings.clone();
    match kind {
        ConnectionKind::Git => open_with::<dyn GitHost>(id, settings, true).map(drop),
        ConnectionKind::Dns => open_with::<dyn DnsProvider>(id, settings, true).map(drop),
        ConnectionKind::Secrets => open_with::<dyn SecretStore>(id, settings, true).map(drop),
        ConnectionKind::Logs => open_with::<dyn LogSink>(id, settings, true).map(drop),
        ConnectionKind::Cloud => open_with::<dyn CloudProvider>(id, settings, true).map(drop),
        ConnectionKind::Registry => open_with::<dyn ImageRegistry>(id, settings, true).map(drop),
        ConnectionKind::Ai => open_with::<dyn AiProvider>(id, settings, true).map(drop),
    }
}

fn filled(fields: &Fields) -> Settings {
    let filled = |(name, value): (&String, &Option<Secret>)| Some((name.clone(), value.clone()?));
    fields.iter().filter_map(filled).collect()
}

pub(crate) fn seal(secrets: &SecretBox, id: &str, settings: &Settings) -> Result<String> {
    let plain: BTreeMap<_, _> = settings.iter().map(|(name, one)| (name, one.expose())).collect();
    secrets.seal(&serde_json::to_vec(&plain).internal()?, &place(id))
}

fn place(id: &str) -> String {
    format!("connections:{id}")
}

pub(crate) async fn find(tx: &WriteTx, id: &str) -> Result<connections::Model> {
    let row = connections::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found("connection"))
}

pub fn target_of(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "connection",
        id: Some(id.to_owned()),
    }
}

fn describe(row: &connections::Model) -> Value {
    json!({
        "name": row.name,
        "kind": row.kind,
        "provider": row.provider,
        "settings_mark": mark(&row.settings_sealed),
    })
}

/// Keeps the real values. What it writes is always sealed right after.
mod fields {
    use std::collections::BTreeMap;

    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serializer};

    use super::Fields;

    pub fn serialize<S: Serializer>(fields: &Fields, to: S) -> Result<S::Ok, S::Error> {
        to.collect_map(fields.iter().map(|(k, v)| (k, v.as_ref().map(Secret::expose))))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Fields, D::Error> {
        BTreeMap::deserialize(from)
    }
}
