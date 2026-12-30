//! The network of a database's environment.

use anyhow::anyhow;
use podnest_core::{Error, Result};
use podnest_db::{
    Db,
    entities::environments,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};

use crate::{host::Host, network::next_subnet};

/// More ranges than this are never in use by others.
const MOST_TRIES: usize = 256;

/// Makes the network if it is missing, and gives the environment a range if it has none.
pub async fn ensure(db: &Db, host: &dyn Host, environment_id: &str) -> Result<()> {
    let mut in_use = Vec::new();
    for _ in 0..MOST_TRIES {
        let (subnet, new) = range(db, environment_id, &in_use).await?;
        match host.ensure_network(environment_id, &subnet).await {
            // Something else on this server uses the range, so this environment takes another.
            Err(Error::Conflict { .. }) if new => {
                release(db, environment_id, &subnet).await?;
                in_use.push(subnet);
            }
            result => return result,
        }
    }
    Err(anyhow!("no free range for the network of {environment_id}").into())
}

/// The environment's range, and whether it was given one just now.
async fn range(db: &Db, id: &str, in_use: &[String]) -> Result<(String, bool)> {
    let tx = db.begin_write().await?;
    let environment = environments::Entity::find_by_id(id).one(&*tx).await?;
    let environment = environment.ok_or_else(|| Error::not_found("environment"))?;
    if let Some(subnet) = environment.network_subnet {
        return Ok((subnet, false));
    }
    let others = environments::Entity::find()
        .filter(environments::Column::NetworkSubnet.is_not_null())
        .all(&*tx)
        .await?;
    let mut taken: Vec<String> = others.into_iter().filter_map(|row| row.network_subnet).collect();
    taken.extend_from_slice(in_use);
    let subnet = next_subnet(&taken)?;
    save(&tx, id, Some(subnet.clone())).await?;
    tx.commit().await?;
    Ok((subnet, true))
}

async fn release(db: &Db, id: &str, subnet: &str) -> Result<()> {
    let tx = db.begin_write().await?;
    let environment = environments::Entity::find_by_id(id).one(&*tx).await?;
    if environment.is_some_and(|row| row.network_subnet.as_deref() == Some(subnet)) {
        save(&tx, id, None).await?;
    }
    tx.commit().await
}

async fn save(tx: &podnest_db::WriteTx, id: &str, subnet: Option<String>) -> Result<()> {
    environments::ActiveModel {
        id: Set(id.to_owned()),
        network_subnet: Set(subnet),
        ..Default::default()
    }
    .update(&**tx)
    .await?;
    Ok(())
}
