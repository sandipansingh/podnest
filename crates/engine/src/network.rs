//! The private network each environment gets.

use std::net::Ipv4Addr;

use anyhow::anyhow;
use podnest_core::{Error, Result};
use podnest_db::{
    Db, WriteTx,
    entities::environments,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};

use crate::host::Host;

/// All of Podnest's networks are in 10.211.0.0/16. Docker's own ranges run out after about 30
/// networks; this one has room for 1,024 of 64 addresses each.
const FIRST: u32 = u32::from_be_bytes([10, 211, 0, 0]);
const SIZE: u32 = 64;
const COUNT: u32 = 1024;

/// The Docker network of an environment. It never holds a dot, because Caddy finds an app as
/// `<container>.<network>`.
pub fn network_name(environment_id: &str) -> String {
    format!("podnest-{environment_id}")
}

/// More ranges than this are never in use by others.
const MOST_TRIES: usize = 256;

/// Makes the network of an environment if it is missing, and gives the environment a range if it
/// has none.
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

async fn save(tx: &WriteTx, id: &str, subnet: Option<String>) -> Result<()> {
    let id = Set(id.to_owned());
    environments::ActiveModel { id, network_subnet: Set(subnet), ..Default::default() }
        .update(&**tx)
        .await?;
    Ok(())
}

/// The first free range for a new environment's network. `taken` holds every range in use, such as
/// `10.211.0.0/26`, and may include ranges of other sizes that Podnest did not hand out.
pub fn next_subnet(taken: &[String]) -> Result<String> {
    let taken = taken.iter().map(|range| ends(range)).collect::<Result<Vec<_>>>()?;
    (0..COUNT)
        .map(|n| FIRST + n * SIZE)
        .find(|first| !taken.iter().any(|(from, to)| *from < first + SIZE && first <= to))
        .map(|first| format!("{}/26", Ipv4Addr::from(first)))
        .ok_or_else(|| Error::conflict("This server has no room for another environment."))
}

/// The first and last address of a range. IPv6 ranges never overlap ours, so they are empty.
fn ends(range: &str) -> Result<(u32, u32)> {
    let wrong = || Error::invalid("subnet", format!("\"{range}\" is not an address range."));
    let (address, bits) = range.split_once('/').ok_or_else(wrong)?;
    let bits: u32 = bits.parse().map_err(|_| wrong())?;
    match address.parse().map_err(|_| wrong())? {
        std::net::IpAddr::V6(_) => Ok((0, 0)),
        std::net::IpAddr::V4(address) if bits <= 32 => {
            let rest = u32::MAX.checked_shr(bits).unwrap_or(0);
            let first = u32::from(address) & !rest;
            Ok((first, first | rest))
        }
        std::net::IpAddr::V4(_) => Err(wrong()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_environment_has_its_own_network_name() {
        assert_eq!(network_name("env_01abc"), "podnest-env_01abc");
    }

    #[test]
    fn each_range_is_given_once() {
        let mut taken = Vec::new();
        for _ in 0..1024 {
            taken.push(next_subnet(&taken).unwrap());
        }
        assert_eq!(taken[..2], ["10.211.0.0/26", "10.211.0.64/26"]);
        assert_eq!(taken[1023], "10.211.255.192/26");
        assert_eq!(next_subnet(&taken).unwrap_err().code(), "conflict");
        // A deleted environment's range is used again.
        taken.remove(5);
        assert_eq!(next_subnet(&taken).unwrap(), "10.211.1.64/26");
    }

    #[test]
    fn ranges_of_others_are_respected() {
        let next = |taken: &[&str]| {
            next_subnet(&taken.iter().map(|range| range.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(next(&["172.17.0.0/16", "fd00::/64"]).unwrap(), "10.211.0.0/26");
        assert_eq!(next(&["10.211.0.70/32"]).unwrap(), "10.211.0.0/26");
        assert_eq!(next(&["10.211.0.7/32"]).unwrap(), "10.211.0.64/26");
        assert_eq!(next(&["10.211.0.0/20"]).unwrap(), "10.211.16.0/26");
        assert_eq!(next(&["10.0.0.0/8"]).unwrap_err().code(), "conflict");
        assert_eq!(next(&["0.0.0.0/0"]).unwrap_err().code(), "conflict");
        for wrong in ["", "10.211.0.0", "10.211.0.0/33", "x/26"] {
            assert_eq!(next(&[wrong]).unwrap_err().code(), "invalid", "{wrong}");
        }
    }
}
