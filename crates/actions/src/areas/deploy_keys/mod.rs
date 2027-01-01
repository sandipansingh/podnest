//! An SSH key of its own for an app or Compose project, to read one private repository at any Git
//! host.
//!
//! Podnest makes the key. A person adds the public half at the host, and the private half never
//! leaves the server. `engine` uses it, see its `build::source`.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    kinds::EnvironmentKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        environments::Place,
        servers::{Credentials, fingerprint},
        services::{Found, SourceSpec},
    },
    register_action,
};

/// Each key has a row in `settings` with this and the ID of its service. `purge` removes it, because
/// it ends in the ID.
const KEY: &str = "deploy_keys:";

/// What is saved of a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployKey {
    /// The only address it is used for. Otherwise whoever may change the address could read
    /// everything else that the host gives out for this key.
    pub repo: String,
    /// The line to add at the Git host.
    pub public_key: String,
    /// The private half, for this service alone.
    sealed: String,
    /// The Git server's own key. Empty until the first connection, and from then on no other server
    /// is accepted at this address.
    pub host_key: Option<String>,
    pub made_at: i64,
}

impl DeployKey {
    /// Only for `engine`, right before it connects.
    pub fn private(&self, cx: &Cx, service_id: &str) -> Result<Secret> {
        let plain = cx.secrets.open(&self.sealed, &place(service_id))?;
        Ok(String::from_utf8(plain).internal()?.into())
    }

    pub fn is_for(&self, source: &SourceSpec) -> bool {
        source.is_over_ssh() && source.repo.as_ref() == Some(&self.repo)
    }
}

fn place(service_id: &str) -> String {
    format!("settings:{KEY}{service_id}")
}

pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<DeployKey>> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{KEY}{service_id}")))
        .one(db)
        .await?;
    row.and_then(|row| row.value)
        .map(|value| serde_json::from_value(value.0))
        .transpose()
        .internal()
}

async fn save(tx: &WriteTx, service_id: &str, key: Option<&DeployKey>) -> Result<()> {
    let name = format!("{KEY}{service_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&name)).exec(&**tx).await?;
    if let Some(key) = key {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(name),
            value: Set(Some(Json(json!(key)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// Only for `engine`, which met the server for the first time. Gives the key that counts, which is
/// an older one if another deploy was faster.
pub async fn remember_host(
    cx: &Cx,
    service_id: &str,
    public_key: &str,
    host_key: &str,
) -> Result<String> {
    let tx = cx.db.begin_write().await?;
    let key = of(&*tx, service_id).await?.filter(|key| key.public_key == public_key);
    let Some(mut key) = key else {
        return Err(Error::conflict("The deploy key was changed just now. Deploy again."));
    };
    if let Some(known) = key.host_key {
        return Ok(known);
    }
    key.host_key = Some(host_key.to_owned());
    save(&tx, service_id, Some(&key)).await?;
    tx.commit().await?;
    Ok(host_key.to_owned())
}

/// Only for actions that make a copy of a service, or bring a preview up to date. The copy has the
/// same code, so it needs the same key.
pub(crate) async fn copy(cx: &Cx, tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let Some(key) = of(&**tx, from).await? else { return save(tx, to, None).await };
    let sealed = cx.secrets.seal(key.private(cx, from)?.expose().as_bytes(), &place(to))?;
    save(tx, to, Some(&DeployKey { sealed, ..key })).await
}

/// Why a service cannot have a key, if it cannot.
pub fn why_not(place: &Place, source: Option<&SourceSpec>) -> Option<&'static str> {
    if place.environment.kind == EnvironmentKind::Preview {
        return Some("A preview uses the deploy key of its app.");
    }
    (!source.is_some_and(SourceSpec::is_over_ssh)).then_some(
        "A deploy key is for a repository with an SSH address, such as \
         git@git.example.com:acme/shop.git. Save that address first.",
    )
}

/// As people see it in the history.
fn shown(key: Option<&DeployKey>) -> Result<Value> {
    Ok(json!({
        "deploy_key": key.map(|key| fingerprint(&key.public_key)).transpose()?,
        "repository": key.map(|key| &key.repo),
    }))
}

async fn existing(tx: &WriteTx, service_id: &str) -> Result<DeployKey> {
    of(&**tx, service_id).await?.ok_or_else(|| Error::not_found("deploy key"))
}

#[derive(Debug, Serialize)]
pub struct PublicKey {
    pub public_key: String,
}

/// Makes a key for the address that a service has now.
#[derive(Debug, Serialize, Deserialize)]
pub struct CreateDeployKey {
    pub service_id: String,
}

register_action!(CreateDeployKey);

impl CreateDeployKey {
    async fn repo(&self, tx: &WriteTx) -> Result<String> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let source = SourceSpec::find(&**tx, &self.service_id).await?;
        if let Some(why) = why_not(&found.place, source.as_ref()) {
            return Err(Error::conflict(why));
        }
        if of(&**tx, &self.service_id).await?.is_some() {
            let message = "There is a deploy key already. Remove it to make a new one.";
            return Err(Error::conflict(message));
        }
        Ok(source.and_then(|source| source.repo).unwrap_or_default())
    }
}

#[async_trait]
impl Action for CreateDeployKey {
    const NAME: &'static str = "deploy_keys.create";
    const PERMISSION: &'static str = "services.update";
    /// It is there to open private code.
    const RISK: Risk = Risk::Risky;
    type Output = PublicKey;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let repo = self.repo(tx).await?;
        let after = json!({ "deploy_key": "a new one", "repository": repo });
        Ok(Change { before: shown(None)?, after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(PublicKey, Undo)> {
        let Credentials { private_key, public_key, .. } = Credentials::generate()?;
        let key = DeployKey {
            repo: self.repo(tx).await?,
            public_key,
            sealed: cx.secrets.seal(private_key.expose().as_bytes(), &place(&self.service_id))?,
            host_key: None,
            made_at: cx.clock.now_ms(),
        };
        save(tx, &self.service_id, Some(&key)).await?;
        let undo = Undo::Run {
            action: DeleteDeployKey::NAME,
            args: json!({ "service_id": self.service_id }),
            expects: shown(Some(&key))?,
        };
        Ok((PublicKey { public_key: key.public_key }, undo))
    }
}

/// Removes a key from Podnest. At the Git host, a person has to do it.
#[derive(Debug, Serialize, Deserialize)]
pub struct DeleteDeployKey {
    pub service_id: String,
}

register_action!(DeleteDeployKey);

#[async_trait]
impl Action for DeleteDeployKey {
    const NAME: &'static str = "deploy_keys.delete";
    const PERMISSION: &'static str = "services.update";
    /// The next deploy cannot get the code.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let key = existing(tx, &self.service_id).await?;
        let mut warnings = Vec::new();
        if SourceSpec::find(&**tx, &self.service_id).await?.is_some_and(|now| key.is_for(&now)) {
            warnings.push("Without it, the next deploy cannot get the code.".to_owned());
        }
        Ok(Change { before: shown(Some(&key))?, after: shown(None)?, warnings })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let key = existing(tx, &self.service_id).await?;
        let team_id = self.target(tx).await?.team_id;
        save(tx, &self.service_id, None).await?;
        let undo = Undo::Run {
            action: RestoreDeployKey::NAME,
            args: json!({ "service_id": self.service_id, "team_id": team_id, "key": key }),
            expects: shown(None)?,
        };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

/// Brings back a key that was removed. Its private half stays sealed on the way.
#[derive(Debug, Serialize, Deserialize)]
pub struct RestoreDeployKey {
    service_id: String,
    /// Whose key it is.
    team_id: String,
    key: DeployKey,
}

register_action!(RestoreDeployKey);

impl RestoreDeployKey {
    /// The project may be with another team by now, which must not read the first one's code.
    async fn same_team(&self, tx: &WriteTx) -> Result<()> {
        if self.target(tx).await?.team_id == self.team_id {
            return Ok(());
        }
        let message = "This key belongs to another team, because the project moved since then. \
                       Make a new one.";
        Err(Error::conflict(message))
    }
}

#[async_trait]
impl Action for RestoreDeployKey {
    const NAME: &'static str = "deploy_keys.restore";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.same_team(tx).await?;
        let before = shown(of(&**tx, &self.service_id).await?.as_ref())?;
        Ok(Change { before, after: shown(Some(&self.key))?, ..Default::default() })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        self.same_team(tx).await?;
        save(tx, &self.service_id, Some(&self.key)).await?;
        let undo = Undo::Run {
            action: DeleteDeployKey::NAME,
            args: json!({ "service_id": self.service_id }),
            expects: shown(Some(&self.key))?,
        };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

/// Lets Podnest accept the Git server's key that it meets next, after a person found out why it
/// changed.
#[derive(Debug, Serialize, Deserialize)]
pub struct ForgetHostKey {
    pub service_id: String,
}

register_action!(ForgetHostKey);

#[async_trait]
impl Action for ForgetHostKey {
    const NAME: &'static str = "deploy_keys.forget_host";
    const PERMISSION: &'static str = "services.update";
    /// Whoever stands between Podnest and the server could send it other code.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let Some(known) = existing(tx, &self.service_id).await?.host_key else {
            return Err(Error::conflict("Podnest remembers no key of the Git server."));
        };
        Ok(Change {
            before: json!({ "git_server": fingerprint(&known)? }),
            after: json!({ "git_server": "the key that it shows next" }),
            ..Default::default()
        })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let key = existing(tx, &self.service_id).await?;
        save(tx, &self.service_id, Some(&DeployKey { host_key: None, ..key })).await?;
        let reason = "The next connection remembers the key of the Git server again.".to_owned();
        Ok((Ref { id: self.service_id.clone() }, Undo::Impossible { reason }))
    }
}

#[cfg(test)]
mod tests;
