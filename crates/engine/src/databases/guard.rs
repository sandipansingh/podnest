//! Keeps the list of addresses that may reach a database from outside. ports.sh says how.

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use podnest_actions::areas::databases::limited_ports;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    entities::{databases, services, settings},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use tokio::time::Instant;

use super::{Databases, PUBLIC_PORT, Rows, SERVICE};
use crate::{server_safety::Shell, servers::quote};

const SCRIPT: &str = include_str!("ports.sh");
/// It may have to install nftables.
const LIMIT: Duration = Duration::from_secs(120);
/// Somebody may have loaded other rules by hand, which takes these away.
const AGAIN_AFTER: Duration = Duration::from_secs(15 * 60);
/// How many lines go to the server at once.
const PART: usize = 1000;
/// Together with the ID of a server, the key of what its rules are.
const KEY: &str = "databases.limited_ports:";

/// A port with the addresses that may reach it.
type Ports = BTreeMap<u16, Vec<String>>;

/// When the rules of each server were put there since `engine` started.
static DONE: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Mutex::default);
/// Only one change at a time on each server.
static TURNS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Mutex::default);
/// Ports that a container is about to open, each with its server.
static CLAIMED: Mutex<Vec<(String, u16)>> = Mutex::new(Vec::new());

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
    // So do answers to a program that connects to the outside from the same number. All else meets
    // the list.
    text.push_str("    iif lo accept\n    ct direction reply accept\n");
    for port in ports.keys() {
        let _ = writeln!(text, "    fib daddr type local tcp dport {port} jump port_{port}");
    }
    text.push_str("  }\n}\n");
    text
}

/// While this is there, the rule of a port stays, because a container is about to open it.
pub(super) struct Claim(Option<(String, u16)>);

impl Drop for Claim {
    fn drop(&mut self) {
        let Some(port) = &self.0 else { return };
        let mut claimed = held(&CLAIMED);
        if let Some(at) = claimed.iter().position(|one| one == port) {
            claimed.swap_remove(at);
        }
    }
}

impl Databases {
    /// Before the container of this database opens its port. If this fails, it must not.
    pub(super) async fn guard(&self, rows: &Rows) -> Result<Claim> {
        let server_id = self.server_id.as_ref().unwrap_or(&rows.service.server_id);
        let own = rows.database.public_port.filter(|_| !rows.settings.allowed.is_empty());
        let own = own
            .map(|port| Ok::<_, Error>((u16::try_from(port).internal()?, &rows.settings.allowed)));
        let own = own.transpose()?;
        let claim = Claim(own.map(|(port, _)| (server_id.clone(), port)));
        held(&CLAIMED).extend(claim.0.clone());
        match (self.guard_server(server_id, own).await, own) {
            // Rules that are too strict are no danger, and the repair tries it again.
            (Err(error), None) => {
                tracing::warn!("the address lists of the databases on {server_id}: {error}");
            }
            (result, _) => result?,
        }
        Ok(claim)
    }

    /// For the repair.
    pub(super) async fn guard_all(&self, server_id: &str) {
        if let Err(error) = self.guard_server(server_id, None).await {
            tracing::error!("the address lists of the databases on {server_id}: {error}");
        }
    }

    async fn guard_server(&self, server_id: &str, own: Option<(u16, &Vec<String>)>) -> Result<()> {
        // A server that does not answer must not hold up the others.
        let turn = held(&TURNS).entry(server_id.to_owned()).or_default().clone();
        let _only_one = turn.lock().await;
        let key = format!("{KEY}{server_id}");
        let saved = settings::Entity::find()
            .filter(settings::Column::Key.eq(&key))
            .one(self.db.read())
            .await?;
        let saved: Ports = match saved.and_then(|row| row.value) {
            Some(value) => serde_json::from_value(value.0).internal()?,
            None => Ports::new(),
        };
        let mut wanted = limited_ports(self.db.read(), server_id).await?;
        wanted.extend(own.map(|(port, allowed)| (port, allowed.clone())));
        wanted.extend(self.still_open(server_id, &saved, own.map(|(port, _)| port)).await?);
        if own.is_some_and(|(port, allowed)| wanted.get(&port) != Some(allowed)) {
            return Err(not_there("Another database still has this port. Try again in a minute."));
        }
        let lately = held(&DONE).get(server_id).is_some_and(|at| at.elapsed() < AGAIN_AFTER);
        // A server where nobody uses this is never asked.
        if wanted == saved && (wanted.is_empty() || lately) {
            return Ok(());
        }
        // What is saved can be from another server, such as after a restore, so it is no proof.
        let Some(shell) = &self.shell else {
            return Err(not_there("It is set within a minute."));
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
        held(&DONE).insert(server_id.to_owned(), Instant::now());
        Ok(())
    }

    /// The rules that must stay although the rows do not ask for them any more. A database that is
    /// closed, deleted or gets another port can keep its old container for a while, such as during a
    /// restore. `own` is the port that is being opened.
    async fn still_open(&self, server_id: &str, saved: &Ports, own: Option<u16>) -> Result<Ports> {
        let mut stay = Ports::new();
        if saved.is_empty() {
            return Ok(stay);
        }
        for (server, port) in held(&CLAIMED).iter() {
            if server == server_id
                && Some(*port) != own
                && let Some(allowed) = saved.get(port)
            {
                stay.insert(*port, allowed.clone());
            }
        }
        // Also one that does not run, because Docker may start it again.
        for state in self.host.list().await? {
            let port = state.labels.get(PUBLIC_PORT).and_then(|port| port.parse().ok());
            let (Some(port), Some(id)) = (port, state.labels.get(SERVICE)) else { continue };
            let Some(allowed) = saved.get(&port) else { continue };
            if !is_open_at(self.db.read(), id, server_id, port).await? {
                stay.insert(port, allowed.clone());
            }
        }
        Ok(stay)
    }
}

/// If a database should have this port open, for everybody or for some.
async fn is_open_at(
    db: &impl ConnectionTrait,
    service_id: &str,
    server_id: &str,
    port: u16,
) -> Result<bool> {
    let service = services::Entity::find_by_id(service_id)
        .filter(services::Column::ServerId.eq(server_id))
        .filter(services::Column::DeletedAt.is_null());
    if service.one(db).await?.is_none() {
        return Ok(false);
    }
    let open = databases::Entity::find()
        .filter(databases::Column::ServiceId.eq(service_id))
        .filter(databases::Column::PublicPort.eq(i32::from(port)));
    Ok(open.one(db).await?.is_some())
}

fn held<T>(one: &Mutex<T>) -> MutexGuard<'_, T> {
    one.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The scripts that put the rules there, in this order. Linux takes at most 128 KB at once.
fn scripts(ports: &Ports) -> Vec<String> {
    let rules = rules(ports);
    let lines: Vec<_> = rules.split_inclusive('\n').collect();
    // A line is never longer than 100 characters.
    let mut parts: Vec<_> = lines.chunks(PART).map(|lines| quote(&lines.concat())).collect();
    let last = parts.pop();
    let number = parts.len();
    let mut scripts: Vec<_> = parts
        .into_iter()
        .enumerate()
        .map(|(at, part)| format!("PART={at} RULES={part}\n{SCRIPT}"))
        .collect();
    let last = last.unwrap_or_else(|| quote(""));
    scripts.push(format!("PART={number} LAST=yes RULES={last}\n{SCRIPT}"));
    scripts
}

async fn put(shell: &Shell, ports: &Ports) -> Result<()> {
    for script in scripts(ports) {
        shell.run(&script, LIMIT).await.map_err(|error| {
            if matches!(error, Error::Conflict { .. }) {
                return error;
            }
            tracing::error!("the address lists of databases: {error:?}");
            not_there("Look whether nftables works on the server, or let everybody in.")
        })?;
    }
    Ok(())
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
            "    iif lo accept\n    ct direction reply accept\n    fib daddr",
            "\n    fib daddr type local tcp dport 20001 jump port_20001\n",
        ] {
            assert!(rules.contains(line), "{rules}");
        }
        assert_eq!(rules.matches("    drop\n  }").count(), 2);
    }

    /// Together they can be longer than what fits into one command.
    #[test]
    fn long_lists_go_in_parts() {
        assert_eq!(scripts(&Ports::new()).len(), 1);
        let long = |n| format!("2001:db8:aaaa:bbbb:cccc:dddd:eeee:{n:x}/128");
        let ports: Ports =
            (20000..20010).map(|port| (port, (1000..1500).map(long).collect())).collect();
        let scripts = scripts(&ports);
        assert_eq!(scripts.len(), 6);
        assert!(scripts.iter().all(|script| script.len() < 100_000));
        assert_eq!(scripts.iter().filter(|script| script.contains("LAST=yes")).count(), 1);
    }
}
