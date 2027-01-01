//! Which servers of Podnest are in one Docker Swarm.

use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use bollard::{
    Docker,
    models::{LocalNodeState, Node, NodeSpec, NodeSpecAvailabilityEnum, NodeState},
    query_parameters::{ListNodesOptions, UpdateNodeOptions},
};
use futures_util::future::join_all;
use podnest_core::{Error, Result};
use podnest_db::{
    entities::servers,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use tokio::time::timeout;

use super::network::{NO_MAJORITY, explain, node_label, status};
use crate::{
    Engine,
    host::{self, Host},
};

/// A server that is away must not hold up the others.
const LONGEST_LOOK: Duration = Duration::from_secs(15);
/// A server that is in the Swarm and answers.
pub(super) struct Member {
    pub server_id: String,
    pub name: String,
    pub node_id: String,
    pub host: Arc<dyn Host>,
    pub docker: Docker,
    /// Such as `x86_64`. An image runs only on the kind it was made for.
    kind: String,
}

pub(super) struct Cluster {
    pub id: String,
    /// A server that can give orders to the whole Swarm.
    pub manager: Docker,
    pub members: Vec<Member>,
    /// The project's own server in the Swarm. It may be away.
    pub own_node: String,
    /// Servers of the Swarm that must get nothing: the ID, and why, in words for a person.
    pub left_out: Vec<(String, String)>,
    /// The nodes of those where the containers of one app could get rights of another.
    pub not_safe: Vec<String>,
    /// What its servers use between them, also those that are not in Podnest.
    pub addresses: BTreeSet<IpAddr>,
    /// A server of it that answers, but has no address that the others could let in.
    pub no_address: Option<String>,
    /// Every server of Podnest in it that answers, with its node, also those that get nothing.
    pub seen: Vec<(String, String)>,
    /// The servers in Podnest that could be in it, also those that do not answer.
    pub known: Vec<String>,
}

/// Which nodes keep the containers of a project although they are not ready for it.
pub(super) enum Kept<'a> {
    None,
    Down,
    /// Podnest alone may have lost a server for a moment, and then its apps must go on.
    AllBut(&'a [&'a str]),
}

struct Seen {
    member: Member,
    /// Only of a manager.
    cluster: Option<String>,
    runtime: Option<String>,
    /// What it tells the others.
    address: Option<String>,
}

/// The addresses of the servers. The one that a manager has for another server is where its requests
/// come from. The one that a server has for itself can be another one, and Docker uses both.
///
/// Also the name of a ready one without an address. One that is just joining has none yet, and must
/// not hold up the others.
fn addresses<'a>(
    nodes: impl Iterator<Item = &'a Node>,
    own: impl Iterator<Item = (&'a str, &'a str)>,
) -> (BTreeSet<IpAddr>, Option<String>) {
    let own: HashMap<&str, &str> = own.collect();
    let is_real = |ip: &IpAddr| !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast();
    let (mut all, mut without) = (BTreeSet::new(), None);
    for node in nodes {
        let id = node.id.as_deref().unwrap_or_default();
        let seen = node.status.as_ref().and_then(|status| status.addr.as_deref());
        let as_manager = node.manager_status.as_ref().and_then(|status| status.addr.as_deref());
        let as_manager = as_manager.and_then(|addr| addr.parse::<SocketAddr>().ok());
        let texts = seen.into_iter().chain(own.get(id).copied());
        let found = texts.filter_map(|text| text.parse::<IpAddr>().ok());
        let found = found.chain(as_manager.map(|addr| addr.ip()));
        let found: Vec<IpAddr> = found.map(|ip| ip.to_canonical()).filter(is_real).collect();
        let state = node.status.as_ref().and_then(|status| status.state);
        if found.is_empty() && state == Some(NodeState::READY) {
            let name = node.description.as_ref().and_then(|about| about.hostname.as_deref());
            without = Some(name.unwrap_or(id).to_owned());
        }
        all.extend(found);
    }
    (all, without)
}

/// With it, any container could take every graphics card with an env var, and a Swarm cannot be told
/// to use another one.
fn is_nvidia(runtime: Option<&str>) -> bool {
    host::runtime(runtime).is_some()
}

/// Why a server must not get containers, if so.
fn refused(node: &Node, runtime: Option<&str>) -> Option<&'static str> {
    let state = node.status.as_ref().and_then(|status| status.state);
    let open = node.spec.as_ref().and_then(|spec| spec.availability);
    if state != Some(NodeState::READY) {
        Some("does not answer in the Swarm")
    } else if open == Some(NodeSpecAvailabilityEnum::DRAIN) {
        Some("is set to take nothing (drain)")
    } else if is_nvidia(runtime) {
        Some(
            "uses NVIDIA's runtime for all containers. Take \"default-runtime\" out of its Docker \
             settings",
        )
    } else {
        None
    }
}

impl Cluster {
    /// The Swarm of a project. `known` is what was saved about it: its ID and the project's own node.
    /// With it, the project's own server may be away.
    ///
    /// Only servers with the same owner count. Whoever controls a manager controls the Swarm, so a
    /// team's own server must never decide where the projects of others run.
    pub async fn find(
        engine: &Engine,
        server_id: &str,
        known: Option<(&str, &str)>,
    ) -> Result<Self> {
        let db = engine.cx.db.read();
        let own = servers::Entity::find_by_id(server_id).one(db).await?;
        let own = own.ok_or_else(|| Error::not_found("server"))?;
        let same_owner = match &own.team_id {
            Some(team) => servers::Column::TeamId.eq(team),
            None => servers::Column::TeamId.is_null(),
        };
        let rows = servers::Entity::find().filter(same_owner).all(db).await?;
        let looks = join_all(rows.iter().map(async |row| {
            let seen = timeout(LONGEST_LOOK, look(engine, row)).await;
            match seen {
                Ok(Ok(seen)) => seen,
                Ok(Err(error)) => {
                    tracing::debug!("{} is not asked about a Swarm: {error}", row.name);
                    None
                }
                Err(_) => None,
            }
        }));
        let known_servers = rows.iter().map(|row| row.id.clone()).collect();
        let seen: Vec<Seen> = looks.await.into_iter().flatten().collect();

        let own_node = seen.iter().find(|seen| seen.member.server_id == server_id);
        let own_node = match (own_node, known) {
            // Its server left the Swarm and came back, perhaps to another one.
            (Some(seen), _) => seen.member.node_id.clone(),
            (None, Some((_, node))) => node.to_owned(),
            (None, None) => {
                return Err(Error::conflict(format!(
                    "The server {} is not in a Docker Swarm. Podnest does not make one by itself. \
                     Make one with \"docker swarm init\", or switch Docker Swarm off for this \
                     project.",
                    own.name
                )));
            }
        };
        let mut no_majority = false;
        for seen_manager in seen.iter().filter(|seen| seen.cluster.is_some()) {
            let id = seen_manager.cluster.clone().unwrap_or_default();
            let docker = seen_manager.member.docker.clone();
            let nodes = match docker.list_nodes(None::<ListNodesOptions>).await {
                Ok(nodes) => nodes,
                Err(error) => {
                    tracing::warn!(
                        "{} gives no list of the Swarm: {error}",
                        seen_manager.member.name
                    );
                    no_majority = true;
                    continue;
                }
            };
            let nodes: HashMap<String, Node> =
                nodes.into_iter().filter_map(|node| Some((node.id.clone()?, node))).collect();
            let is_it = match known {
                Some((cluster, _)) if nodes.contains_key(&own_node) || cluster == id => true,
                _ => nodes.contains_key(&own_node),
            };
            if is_it {
                return Ok(Self::of(id, docker, own_node, nodes, seen, known_servers));
            }
        }
        Err(Error::conflict(if no_majority {
            NO_MAJORITY
        } else if known.is_some() {
            // Docker may take long to say anything then.
            "No manager of this Docker Swarm answers, so nothing can be changed. What runs keeps \
             running. If it has lost too many of its managers, bring them back first. If its \
             managers are not in Podnest any more, add one of them as a server."
        } else {
            "None of your servers that answer is a manager of this Docker Swarm. Add one of its \
             managers as a server."
        }))
    }

    fn of(
        id: String,
        manager: Docker,
        own_node: String,
        nodes: HashMap<String, Node>,
        seen: Vec<Seen>,
        known: Vec<String>,
    ) -> Self {
        let own = seen
            .iter()
            .filter_map(|seen| Some((seen.member.node_id.as_str(), seen.address.as_deref()?)));
        let (addresses, no_address) = addresses(nodes.values(), own);
        let mut in_it = Vec::new();
        let (mut left_out, mut not_safe) = (Vec::new(), Vec::new());
        let mut members: Vec<Member> = Vec::new();
        for Seen { member, runtime, .. } in seen {
            let Some(node) = nodes.get(&member.node_id) else { continue };
            in_it.push((member.server_id.clone(), member.node_id.clone()));
            if is_nvidia(runtime.as_deref()) {
                not_safe.push(member.node_id.clone());
            }
            match refused(node, runtime.as_deref()) {
                Some(why) => left_out.push((member.server_id, format!("{} {why}", member.name))),
                None => members.push(member),
            }
        }
        // The own server first: images come from there.
        members.sort_by_key(|member| (member.node_id != own_node, member.name.clone()));
        if let Some(kind) = members.first().map(|first| first.kind.clone()) {
            members.retain(|member| {
                let same = member.kind == kind;
                if !same {
                    let (name, other) = (&member.name, &member.kind);
                    let why = format!("{name} has another kind of processor ({other})");
                    left_out.push((member.server_id.clone(), why));
                }
                same
            });
        }
        Self {
            id,
            manager,
            members,
            own_node,
            left_out,
            not_safe,
            addresses,
            no_address,
            seen: in_it,
            known,
        }
    }

    pub fn member(&self, node_id: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.node_id == node_id)
    }

    /// Lets the containers of a project come to the `ready` nodes, and to no other that is not in
    /// `kept`: what runs there stops and moves away. A server that is down keeps what it had, so
    /// that a database is back the moment its server is.
    pub async fn mark(&self, service_id: &str, ready: &[&str], kept: &Kept<'_>) -> Result<()> {
        let label = node_label(service_id);
        let nodes = self.manager.list_nodes(None::<ListNodesOptions>).await.map_err(explain)?;
        for node in nodes {
            let id = node.id.clone().unwrap_or_default();
            let wanted = ready.contains(&&*id);
            let state = node.status.as_ref().and_then(|status| status.state);
            let stays = match kept {
                Kept::None => false,
                Kept::Down => state == Some(NodeState::DOWN),
                Kept::AllBut(wrong) => !wrong.contains(&&*id),
            };
            if !wanted && stays {
                continue;
            }
            self.mark_one(node, &id, &label, wanted).await?;
        }
        Ok(())
    }

    async fn mark_one(&self, node: Node, id: &str, label: &str, wanted: bool) -> Result<()> {
        let mut node = node;
        for _ in 0..5 {
            let mut spec: NodeSpec = node.spec.unwrap_or_default();
            let mut labels = spec.labels.take().unwrap_or_default();
            let has = labels.get(label).is_some_and(|value| value == "1");
            if has == wanted {
                return Ok(());
            }
            if wanted {
                labels.insert(label.to_owned(), "1".to_owned());
            } else {
                labels.remove(label);
            }
            spec.labels = Some(labels);
            let version = node.version.and_then(|version| version.index).unwrap_or_default();
            let options = UpdateNodeOptions { version: version as i64 };
            match self.manager.update_node(id, spec, options).await {
                Ok(()) => return Ok(()),
                // Somebody changed it in between.
                Err(error) if error.to_string().contains("out of sequence") => {}
                Err(error) if status(&error) == Some(404) => return Ok(()),
                Err(error) => return Err(explain(error)),
            }
            node = self.manager.inspect_node(id).await.map_err(explain)?;
        }
        Err(Error::conflict("The Docker Swarm is being changed by somebody else. Try again."))
    }
}

/// `None` if the server is in no Swarm.
async fn look(engine: &Engine, row: &servers::Model) -> Result<Option<Seen>> {
    let docker = engine.caddy(&row.id).await?.docker()?;
    let info = docker.info().await.map_err(explain)?;
    let Some(swarm) = info.swarm else { return Ok(None) };
    if swarm.local_node_state != Some(LocalNodeState::ACTIVE) {
        return Ok(None);
    }
    let address = swarm.node_addr;
    let Some(node_id) = swarm.node_id.filter(|id| !id.is_empty()) else { return Ok(None) };
    // Without a majority of its managers, a Swarm does not even tell its ID.
    let cluster = swarm.cluster.and_then(|cluster| cluster.id).unwrap_or_default();
    let cluster = (swarm.control_available == Some(true)).then_some(cluster);
    let member = Member {
        server_id: row.id.clone(),
        name: row.name.clone(),
        node_id,
        host: engine.host(&row.id).await?,
        docker,
        kind: info.architecture.unwrap_or_default(),
    };
    Ok(Some(Seen { member, cluster, runtime: info.default_runtime, address }))
}

#[cfg(test)]
mod tests {
    use bollard::models::{ManagerStatus, NodeStatus};

    use super::*;

    #[test]
    fn some_servers_get_nothing() {
        let node = |state, availability| Node {
            status: Some(NodeStatus { state: Some(state), ..Default::default() }),
            spec: Some(NodeSpec { availability: Some(availability), ..Default::default() }),
            ..Default::default()
        };
        let good = node(NodeState::READY, NodeSpecAvailabilityEnum::ACTIVE);
        for runtime in [None, Some("runc"), Some("runsc")] {
            assert_eq!(refused(&good, runtime), None);
        }
        for runtime in ["nvidia", "nvidia-cdi", "nvidia-legacy"] {
            assert!(refused(&good, Some(runtime)).unwrap().contains("NVIDIA"));
        }
        let down = node(NodeState::DOWN, NodeSpecAvailabilityEnum::ACTIVE);
        assert!(refused(&down, None).unwrap().contains("not answer"));
        let drained = node(NodeState::READY, NodeSpecAvailabilityEnum::DRAIN);
        assert!(refused(&drained, None).unwrap().contains("drain"));
    }

    #[test]
    fn the_real_addresses_are_found() {
        let node = |id: &str, seen: &str, manager: Option<&str>| Node {
            id: Some(id.into()),
            status: Some(NodeStatus {
                addr: Some(seen.into()),
                state: Some(NodeState::READY),
                ..Default::default()
            }),
            manager_status: manager
                .map(|addr| ManagerStatus { addr: Some(addr.into()), ..Default::default() }),
            ..Default::default()
        };
        let nodes = [
            // A manager does not know its own address here.
            node("a", "0.0.0.0", Some("10.0.0.1:2377")),
            node("b", "10.0.0.2", None),
            // It tells the others a public one, and its requests come from a private one.
            node("c", "10.0.0.3", Some("[2001:db8::3]:2377")),
        ];
        let own = [("b", "203.0.113.2"), ("x", "203.0.113.9")];
        let (found, without) = addresses(nodes.iter(), own.into_iter());
        assert_eq!(without, None);
        let found: Vec<String> = found.iter().map(ToString::to_string).collect();
        assert_eq!(found, ["10.0.0.1", "10.0.0.2", "10.0.0.3", "203.0.113.2", "2001:db8::3"]);

        let nowhere = [node("a", "0.0.0.0", Some("0.0.0.0:2377"))];
        let (found, without) = addresses(nowhere.iter(), [("a", "127.0.0.1")].into_iter());
        assert_eq!((found.len(), without.as_deref()), (0, Some("a")));
        // One that is just joining holds up nobody.
        let [mut joining] = nowhere;
        joining.status = None;
        assert_eq!(addresses([joining].iter(), [].into_iter()), (BTreeSet::new(), None));
    }
}
