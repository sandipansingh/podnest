//! Signing in with an account from elsewhere, such as Google or GitHub. A provider is set up once
//! for the whole install, and each person connects their own account to it.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{linked_accounts, settings, sso_connections},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::password::{account, needs_company_login, ways_in};
use crate::{
    Action, Change, Cx, GIVE_ACCESS, Risk, Target, Undo, instance_team, mark, register_action,
};

/// Each provider has a row in `settings` with this and its name.
const KEY: &str = "sign_in:";

/// The one setting that is never shown again. All providers call it this.
pub const SECRET: &str = "client_secret";

pub type Settings = BTreeMap<String, Secret>;

/// A provider that was set up.
#[derive(Clone, Debug)]
pub struct Connection {
    /// Accounts of people belong to this. It is a new one when the provider is another one,
    /// because the same person's ID there would then be somebody else.
    pub id: String,
    /// Such as `google`.
    pub provider: String,
    row: settings::Model,
}

impl Connection {
    fn new(row: settings::Model) -> Option<Self> {
        let provider = row.key.strip_prefix(KEY)?.to_owned();
        let id = row.value.as_ref()?.0["id"].as_str()?.to_owned();
        Some(Self { id, provider, row })
    }

    pub fn open(&self, secrets: &SecretBox) -> Result<Settings> {
        let sealed = self.row.value_sealed.as_ref();
        let sealed = sealed.ok_or_else(|| anyhow::anyhow!("{} has no settings", self.row.key))?;
        unpack(&Secret::from(
            String::from_utf8(secrets.open(sealed.as_str(), &self.row.key)?).internal()?,
        ))
    }

    /// How `linked_accounts` names the accounts of people at this provider.
    pub fn account_name(&self) -> String {
        format!("with:{}:{}", self.provider, self.id)
    }

    fn describe(&self) -> Value {
        json!({ "id": self.id, "settings": self.row.value_sealed.as_ref().map(mark) })
    }
}

pub fn shown(settings: &Settings) -> BTreeMap<&str, &str> {
    let shown = settings.iter().filter(|(name, _)| *name != SECRET);
    shown.map(|(name, value)| (name.as_str(), value.expose())).collect()
}

/// All settings as one secret text, which is what the action takes.
pub fn pack(settings: &Settings) -> Secret {
    let plain: BTreeMap<_, _> = settings.iter().map(|(name, v)| (name, v.expose())).collect();
    Secret::from(json!(plain).to_string())
}

fn unpack(text: &Secret) -> Result<Settings> {
    serde_json::from_str(text.expose()).internal()
}

pub async fn find(db: &impl ConnectionTrait, provider: &str) -> Result<Option<Connection>> {
    let key = format!("{KEY}{provider}");
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key)).one(db).await?;
    Ok(row.and_then(Connection::new))
}

pub async fn all(db: &impl ConnectionTrait) -> Result<Vec<Connection>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let mut all: Vec<_> = rows.all(db).await?.into_iter().filter_map(Connection::new).collect();
    all.sort_by(|a, b| a.provider.cmp(&b.provider));
    Ok(all)
}

/// Whether the person can sign in with this account now: the provider, or the company login behind
/// it, is still on and still the same one.
pub async fn works(db: &impl ConnectionTrait, account: &linked_accounts::Model) -> Result<bool> {
    let mut parts = account.provider.split(':');
    match (parts.next(), parts.next()) {
        (Some("with"), Some(provider)) => {
            let found = find(db, provider).await?;
            Ok(found.is_some_and(|found| found.account_name() == account.provider))
        }
        (Some("sso"), Some(id)) => {
            let found = sso_connections::Entity::find_by_id(id).one(db).await?;
            Ok(found.is_some_and(|found| found.enabled))
        }
        _ => Ok(false),
    }
}

/// What a change to a provider is about. The first team's Owner decides for the whole install.
pub async fn target(db: &impl ConnectionTrait, provider: &str) -> Result<Target> {
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "sign-in provider",
        id: Some(provider.to_owned()),
    })
}

#[derive(Debug, Serialize)]
pub struct ProviderRef {
    pub provider: String,
}

/// Sets up a provider, or changes it.
#[derive(Serialize, Deserialize)]
pub struct SetProvider {
    provider: String,
    #[serde(with = "for_sealing")]
    settings: Secret,
    /// Only for undo, which brings back the accounts of people too.
    id: Option<String>,
}

impl SetProvider {
    /// The caller has checked that the provider takes these settings.
    pub fn new(provider: impl Into<String>, settings: &Settings) -> Self {
        Self { provider: provider.into(), settings: pack(settings), id: None }
    }
}

register_action!(SetProvider);

#[async_trait]
impl Action for SetProvider {
    const NAME: &'static str = "sign_in_providers.set";
    const PERMISSION: &'static str = "settings.update";
    const RISK: Risk = Risk::Risky;
    type Output = ProviderRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.provider).await
    }

    /// Whoever chooses the provider can sign in as everyone who connected an account there.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = self.target(tx).await?;
        Ok(vec![("*".to_owned(), target.clone()), (GIVE_ACCESS.to_owned(), target)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = find(&**tx, &self.provider).await?;
        let settings = unpack(&self.settings)?;
        let mut change = Change {
            before: before.as_ref().map(Connection::describe).unwrap_or_default(),
            after: json!({ "provider": self.provider, "settings": shown(&settings) }),
            ..Default::default()
        };
        if before.is_some() && self.id.is_none() {
            let warning = "If this is another app or address than before, everyone has to connect \
                           their account again.";
            change.warnings.push(warning.to_owned());
        }
        Ok(change)
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ProviderRef, Undo)> {
        let before = find(&**tx, &self.provider).await?;
        let new = unpack(&self.settings)?;
        let old = before.as_ref().map(|before| before.open(&cx.secrets)).transpose()?;
        let same = old.as_ref().is_some_and(|old| shown(old) == shown(&new));
        let id = match (&self.id, &before) {
            (Some(id), _) => id.clone(),
            (None, Some(before)) if same => before.id.clone(),
            _ => new_id("sip"),
        };
        let key = format!("{KEY}{}", self.provider);
        remove(tx, &key).await?;
        let sealed = cx.secrets.seal(self.settings.expose().as_bytes(), &key)?;
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(json!({ "id": id })))),
            value_sealed: Set(Some(sealed.into())),
        })
        .exec_without_returning(&**tx)
        .await?;
        let now = find(&**tx, &self.provider).await?;
        let expects = now.as_ref().map(Connection::describe).unwrap_or_default();
        let undo = match (before, old) {
            (Some(before), Some(old)) => {
                Undo::Run { action: Self::NAME, args: back(&before, &old), expects }
            }
            _ => Undo::Run {
                action: RemoveProvider::NAME,
                args: json!({ "provider": self.provider }),
                expects,
            },
        };
        Ok((ProviderRef { provider: self.provider.clone() }, undo))
    }
}

/// The arguments that bring a provider back. An undo step is sealed when it is saved.
fn back(before: &Connection, settings: &Settings) -> Value {
    json!({
        "provider": before.provider, "settings": pack(settings).expose(), "id": before.id,
    })
}

async fn remove(tx: &WriteTx, key: &str) -> Result<()> {
    let row = settings::Entity::delete_many().filter(settings::Column::Key.eq(key));
    row.exec(&**tx).await?;
    Ok(())
}

/// Stops signing in with a provider. The accounts of people stay, so that undo brings them back.
#[derive(Serialize, Deserialize)]
pub struct RemoveProvider {
    pub provider: String,
}

impl RemoveProvider {
    async fn find(&self, tx: &WriteTx) -> Result<Connection> {
        let found = find(&**tx, &self.provider).await?;
        found.ok_or_else(|| Error::not_found("sign-in provider"))
    }
}

register_action!(RemoveProvider);

#[async_trait]
impl Action for RemoveProvider {
    const NAME: &'static str = "sign_in_providers.remove";
    const PERMISSION: &'static str = "settings.update";
    const RISK: Risk = Risk::Risky;
    type Output = ProviderRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.provider).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = self.find(tx).await?.describe();
        let warnings = vec!["Nobody can sign in with it any more.".to_owned()];
        Ok(Change { before, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ProviderRef, Undo)> {
        let before = self.find(tx).await?;
        let args = back(&before, &before.open(&cx.secrets)?);
        remove(tx, &before.row.key).await?;
        let undo = Undo::Run { action: SetProvider::NAME, args, expects: Value::Null };
        Ok((ProviderRef { provider: self.provider.clone() }, undo))
    }
}

#[derive(Debug, Serialize)]
pub struct LinkedRef {
    pub id: String,
}

/// Disconnects a person's own account.
#[derive(Serialize, Deserialize)]
pub struct UnlinkAccount {
    pub user_id: String,
    pub id: String,
}

impl UnlinkAccount {
    async fn find(&self, tx: &WriteTx) -> Result<linked_accounts::Model> {
        linked_accounts::Entity::find_by_id(&self.id)
            .filter(linked_accounts::Column::UserId.eq(&*self.user_id))
            .one(&**tx)
            .await?
            .ok_or_else(|| Error::not_found("connected account"))
    }
}

register_action!(UnlinkAccount);

#[async_trait]
impl Action for UnlinkAccount {
    const NAME: &'static str = "me.unlink_account";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = LinkedRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let linked = self.find(tx).await?;
        if ways_in(tx, &self.user_id).await? == [&*self.id] {
            let message = if needs_company_login(&**tx, &self.user_id).await? {
                "Your team lets you in only with this account, so it stays connected."
            } else {
                "This account is your only way to sign in. Add a passkey first."
            };
            return Err(Error::conflict(message));
        }
        Ok(Change { before: json!({ "account": linked.provider }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(LinkedRef, Undo)> {
        linked_accounts::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        // It may have been disconnected because somebody else got into it.
        let reason = "Connect the account again instead.".to_owned();
        Ok((LinkedRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
