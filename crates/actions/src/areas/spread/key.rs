use std::collections::{BTreeSet, HashMap};

use podnest_core::{OrInternal, Result, Secret, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use rcgen::{CertifiedKey, generate_simple_self_signed};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::all;
use crate::Cx;

/// The name in the certificate. It leads nowhere, so nobody else can get a certificate for it.
pub const NAME: &str = "copies.podnest.internal";

/// Followed by the ID of the server.
const KEY: &str = "spread_key:";

/// How the Caddy of an app's own server and the one of a server with a copy know each other. Each
/// server has its own, so one that was broken into does not open the others.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Key {
    /// Different for each server. It stays while the server has copies.
    pub number: u16,
    pub certificate: String,
    #[serde(with = "for_sealing")]
    pub private_key: Secret,
    /// Whoever knows it may ask for the copies.
    #[serde(with = "for_sealing")]
    pub word: Secret,
}

impl Key {
    /// Makes one. `name` is the name in its certificate.
    pub(in crate::areas) fn new(number: u16, name: &str) -> Result<Self> {
        let CertifiedKey { cert, signing_key } =
            generate_simple_self_signed([name.to_owned()]).internal()?;
        Ok(Self {
            number,
            certificate: cert.pem(),
            private_key: signing_key.serialize_pem().into(),
            word: word()?.into(),
        })
    }

    pub(super) async fn ensure(cx: &Cx, tx: &WriteTx, server_id: &str) -> Result<()> {
        let all = keys(cx, &**tx).await?;
        if all.contains_key(server_id) {
            return Ok(());
        }
        let free = (1..).find(|number| all.values().all(|key| key.number != *number));
        let key = Self::new(free.unwrap_or_default(), NAME)?;
        let sealed = cx.secrets.seal(&serde_json::to_vec(&key).internal()?, &place(server_id))?;
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(place(server_id)),
            value: Set(Some(Json(json!({ "sealed": sealed })))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        Ok(())
    }
}

/// By the ID of the server.
pub async fn keys(cx: &Cx, db: &impl ConnectionTrait) -> Result<HashMap<String, Key>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let mut keys = HashMap::new();
    for row in rows.all(db).await? {
        let (Some(id), Some(value)) = (row.key.strip_prefix(KEY), &row.value) else { continue };
        let sealed = value.0["sealed"].as_str().unwrap_or_default();
        let plain = cx.secrets.open(sealed, &row.key)?;
        keys.insert(id.to_owned(), serde_json::from_slice(&plain).internal()?);
    }
    Ok(keys)
}

/// Deletes the keys of servers without copies, so that the next copy there gets a new one.
pub async fn forget_keys(tx: &WriteTx) -> Result<()> {
    let used = all(&**tx).await?.into_iter().map(|(_, server_id)| place(&server_id));
    let used: BTreeSet<String> = used.collect();
    settings::Entity::delete_many()
        .filter(settings::Column::Key.starts_with(KEY))
        .filter(settings::Column::Key.is_not_in(used))
        .exec(&**tx)
        .await?;
    Ok(())
}

/// 256 random bits.
fn word() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).internal()?;
    Ok(bytes.iter().fold(String::new(), |word, byte| word + &format!("{byte:02x}")))
}

fn place(server_id: &str) -> String {
    format!("{KEY}{server_id}")
}
