//! Keeps the list of addresses that may reach a database from outside. ports.sh says how.

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use podnest_actions::areas::databases::limited_ports;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    entities::settings,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    values::Json,
};
use tokio::time::Instant;

use super::{Databases, Rows, moving};
use crate::{server_safety::Shell, servers::quote};

const SCRIPT: &str = include_str!("ports.sh");
/// It may have to install nftables.
const LIMIT: Duration = Duration::from_secs(120);
/// Somebody may have loaded other rules by hand, which takes these away.
const AGAIN_AFTER: Duration = Duration::from_secs(15 * 60);
/// Together with the ID of a server, the key of what its rules are.
const KEY: &str = "databases.limited_ports:";

/// A port with the addresses that may reach it.
type Ports = BTreeMap<u16, Vec<String>>;

/// When the rules of each server were put there since `engine` started.
static DONE: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Mutex::default);
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What nft loads. The addresses were read and written by Podnest, so they hold nothing else.
fn rules(ports: &Ports) -> String {
    let mut text = String::new();
    if ports.is_empty() {
        return text;
    }
    // The first line makes the next one work if there is none yet.
    text.push_str("table inet podnest_databases\ndelete table inet podnest_databases\n");
    text.push_str("table inet podnest_databases {\n");
    for (port, addresses) in ports {
        let _ = writeln!(text, "  chain port_{port} {{");
        for address in addresses {
            let family = if address.contains(':') { "ip6" } else { "ip" };
            let _ = writeln!(text, "    {family} saddr {address} accept");
        }
        text.push_str("    drop\n  }\n");
    }
    // Before Docker changes where it goes, which is at -100. The server itself always gets in.
    text.push_str(
        "  chain before {\n    type filter hook prerouting priority -150; policy accept;\n",
    );
    text.push_str("    iif lo accept\n");
    for port in ports.keys() {
        let _ = writeln!(text, "    fib daddr type local tcp dport {port} jump port_{port}");
    }
    text.push_str("  }\n}\n");
    text
}

impl Databases {
    /// Before the container of this database opens its port. If this fails, it must not.
    pub(super) async fn guard(&self, rows: &Rows) -> Result<()> {
        let server_id = self.server_id.as_ref().unwrap_or(&rows.service.server_id);
        let own = rows.database.public_port.filter(|_| !rows.settings.allowed.is_empty());
        let own = own
            .map(|port| Ok::<_, Error>((u16::try_from(port).internal()?, &rows.settings.allowed)));
        let own = own.transpose()?;
        let result = self.guard_server(server_id, own).await;
        match (result, own) {
            // Rules that are too strict are no danger, and the repair tries it again.
            (Err(error), None) => {
                tracing::warn!("the address lists of the databases on {server_id}: {error}");
                Ok(())
            }
            (result, _) => result,
        }
    }

    /// For the repair. During a move, the rows do not say yet where the database will be.
    pub(super) async fn guard_all(&self, server_id: &str) {
        if !moving().is_empty() {
            return;
        }
        if let Err(error) = self.guard_server(server_id, None).await {
            tracing::error!("the address lists of the databases on {server_id}: {error}");
        }
    }

    async fn guard_server(&self, server_id: &str, own: Option<(u16, &Vec<String>)>) -> Result<()> {
        let _only_one = ONE_AT_A_TIME.lock().await;
        let mut wanted = limited_ports(self.db.read(), server_id).await?;
        wanted.extend(own.map(|(port, allowed)| (port, allowed.clone())));
        let key = format!("{KEY}{server_id}");
        let saved = settings::Entity::find()
            .filter(settings::Column::Key.eq(&key))
            .one(self.db.read())
            .await?;
        let saved: Ports = match saved.and_then(|row| row.value) {
            Some(value) => serde_json::from_value(value.0).internal()?,
            None => Ports::new(),
        };
        let lately = {
            let done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
            done.get(server_id).is_some_and(|at| at.elapsed() < AGAIN_AFTER)
        };
        // A server where nobody uses this is never asked.
        if wanted == saved && (wanted.is_empty() || lately) {
            return Ok(());
        }
        let Some(shell) = &self.shell else {
            // Such as after a restore. It has the rules from before.
            return match own.is_none_or(|(port, allowed)| saved.get(&port) == Some(allowed)) {
                true => Ok(()),
                false => Err(not_there("It is set within a minute.")),
            };
        };
        put(shell, &wanted).await?;
        let tx = self.db.begin_write().await?;
        settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&*tx).await?;
        if !wanted.is_empty() {
            let row = settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(key),
                value: Set(Some(Json(serde_json::to_value(&wanted).internal()?))),
                ..Default::default()
            };
            settings::Entity::insert(row).exec_without_returning(&*tx).await?;
        }
        tx.commit().await?;
        let mut done = DONE.lock().unwrap_or_else(PoisonError::into_inner);
        done.insert(server_id.to_owned(), Instant::now());
        Ok(())
    }
}

async fn put(shell: &Shell, ports: &Ports) -> Result<()> {
    let script = format!("RULES={}\n{SCRIPT}", quote(&rules(ports)));
    shell.run(&script, LIMIT).await.map(drop).map_err(|error| {
        if matches!(error, Error::Conflict { .. }) {
            return error;
        }
        tracing::error!("the address lists of databases: {error:?}");
        not_there("Look whether nftables works on the server, or let everybody in.")
    })
}

fn not_there(help: &str) -> Error {
    Error::conflict(format!(
        "The list of addresses that may reach this database is not in the firewall of the server yet, \
         so the database stays as it is. {help}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_port_has_its_own_addresses() {
        assert_eq!(rules(&Ports::new()), "");
        let ports = [
            (20000, vec!["203.0.113.7".to_owned(), "2001:db8::/32".to_owned()]),
            (20001, vec!["10.0.0.0/8".to_owned()]),
        ];
        let rules = rules(&ports.into());
        for line in [
            "ip saddr 203.0.113.7 accept",
            "ip6 saddr 2001:db8::/32 accept",
            "ip saddr 10.0.0.0/8 accept",
            "fib daddr type local tcp dport 20001 jump port_20001",
        ] {
            assert!(rules.contains(line), "{rules}");
        }
        assert_eq!(rules.matches("    drop\n  }").count(), 2);
    }
}
