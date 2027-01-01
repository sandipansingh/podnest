//! Another key with which Podnest signs in to a server.
//!
//! A person orders it here, and the next check in `engine` does it: the new key goes on the server
//! with the old one, signs in once, and only then takes the place of the old one. Each step is saved,
//! so a check that was cut off goes on where it was.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    WriteTx,
    entities::servers,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    CheckServer, Credentials, ServerRef, WAITING, enqueue_check, find_remote, fingerprint,
    is_going, target_of,
};
use crate::{Action, Change, Cx, Risk, Target, Undo, register_action};

/// A key that waits to take the place of the current one.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NextKey {
    #[serde(with = "podnest_core::secret::for_sealing")]
    pub private_key: Secret,
    pub public_key: String,
    /// Whether the key from before is taken off the server.
    pub remove_old: bool,
}

/// A key that has to go from the server. It is forgotten once it no longer opens it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OldKey {
    #[serde(with = "podnest_core::secret::for_sealing")]
    pub private_key: Secret,
    pub public_key: String,
}

/// Orders another key.
#[derive(Serialize, Deserialize)]
pub struct ChangeServerKey {
    pub id: String,
    key: NextKey,
}

impl ChangeServerKey {
    /// Without a private key it makes a new one.
    pub fn new(
        id: impl Into<String>,
        private_key: Option<Secret>,
        remove_old: bool,
    ) -> Result<Self> {
        let Credentials { private_key, public_key, .. } = match private_key {
            Some(key) => Credentials::from_private_key(&key)?,
            None => Credentials::generate()?,
        };
        Ok(Self { id: id.into(), key: NextKey { private_key, public_key, remove_old } })
    }
}

register_action!(ChangeServerKey);

#[async_trait]
impl Action for ChangeServerKey {
    const NAME: &'static str = "servers.change_key";
    const PERMISSION: &'static str = "servers.update";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let server = find_remote(tx, &self.id).await?;
        if server.host.is_none() || server.status == WAITING {
            return Err(Error::conflict(
                "Podnest has not connected to this server yet. Check it first.",
            ));
        }
        if is_going(tx, &self.id).await? {
            return Err(Error::conflict("This server is being given back to its cloud."));
        }
        let after = json!({
            "key": fingerprint(&self.key.public_key)?,
            "remove_old": self.key.remove_old,
        });
        let mut warnings = vec![
            "Podnest puts the new key on the server, signs in with it once, and only then uses it. If \
             that fails, the old key stays. A deploy that runs there right now can fail."
                .to_owned(),
        ];
        warnings.push(
            if self.key.remove_old {
                "Then it takes the old key off the server. Whoever else signs in with that key there \
                 cannot do so any more."
            } else {
                "The old key stays on the server and still opens it. If somebody else may have it, \
                 take it off too."
            }
            .to_owned(),
        );
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        let server = find_remote(tx, &self.id).await?;
        let now = Credentials::open(&cx.secrets, &server)?;
        if now.host_key.is_none() {
            return Err(Error::conflict("Podnest has not connected to this server yet."));
        }
        if now.public_key == self.key.public_key {
            return Err(Error::invalid("private_key", "Podnest already uses this key."));
        }
        save(cx, tx, server, Credentials { next: Some(self.key.clone()), ..now }).await?;
        enqueue_check(cx, tx, &self.id, CheckServer::NAME).await?;
        let reason = "Podnest forgets the old key. To use another one, change it again.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// How far `engine` came.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyStep {
    /// The waiting key signed in, and is the one from now on.
    Use,
    /// The server does not take it.
    Drop,
    /// An old key no longer opens the server.
    Removed,
}

/// Where a key signed in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tried {
    pub host: String,
    pub port: i64,
    pub username: String,
    pub host_key: String,
}

/// Saves a step of a change of the key. Only for `engine`.
#[derive(Serialize, Deserialize)]
pub struct SaveKeyStep {
    pub id: String,
    pub step: KeyStep,
    /// Which key it is about. A person may have chosen another one meanwhile.
    pub public_key: String,
    /// For `Use`. A person may have changed the address meanwhile, and the key is not there.
    pub tried: Option<Tried>,
}

register_action!(SaveKeyStep);

#[async_trait]
impl Action for SaveKeyStep {
    const NAME: &'static str = "servers.save_key_step";
    const PERMISSION: &'static str = "servers.update";
    const RISK: Risk = Risk::Risky;
    type Output = ServerRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        find_remote(tx, &self.id).await?;
        let after = json!({ "key": fingerprint(&self.public_key)?, "step": self.step });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ServerRef, Undo)> {
        let server = find_remote(tx, &self.id).await?;
        let mut now = Credentials::open(&cx.secrets, &server)?;
        let tried = self.tried.as_ref().is_some_and(|tried| {
            server.host.as_ref() == Some(&tried.host)
                && server.port == Some(tried.port)
                && server.username.as_ref() == Some(&tried.username)
                && now.host_key.as_ref() == Some(&tried.host_key)
        });
        if self.step == KeyStep::Use && !tried {
            return Err(Error::conflict("The server was changed meanwhile. Check it again."));
        }
        match self.step {
            KeyStep::Use | KeyStep::Drop => {
                let next = now.next.take().filter(|next| next.public_key == self.public_key);
                let next = next.ok_or_else(|| {
                    Error::conflict("Another key was chosen meanwhile. Check the server again.")
                })?;
                if self.step == KeyStep::Use {
                    if next.remove_old {
                        let (private_key, public_key) = (now.private_key, now.public_key);
                        now.retired.push(OldKey { private_key, public_key });
                    }
                    now.private_key = next.private_key;
                    now.public_key = next.public_key;
                    // It may have been used before.
                    now.retired.retain(|old| old.public_key != now.public_key);
                }
            }
            KeyStep::Removed => now.retired.retain(|old| old.public_key != self.public_key),
        }
        save(cx, tx, server, now).await?;
        let reason = "It only says what already happened on the server.".to_owned();
        Ok((ServerRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

async fn save(cx: &Cx, tx: &WriteTx, server: servers::Model, now: Credentials) -> Result<()> {
    let sealed = now.seal(&cx.secrets, &server.id)?;
    let mut row = server.into_active_model();
    row.key_sealed = Set(Some(sealed));
    row.update(&**tx).await?;
    Ok(())
}
