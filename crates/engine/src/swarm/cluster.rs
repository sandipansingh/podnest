//! Which servers of Podnest are in one Docker Swarm.

use std::{collections::HashMap, sync::Arc, time::Duration};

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

use super::network::{explain, node_label, status};
use crate::{Engine, host::Host};

/// A server that is away must not hold up the others.
const LONGEST_LOOK: Duration = Duration::from_secs(15);
/// Both ways out of a container: to other machines, and to the server itself.
const FIREWALL: &str = "PATH=$PATH:/usr/sbin:/sbin
iptables -w 10 -t mangle -S FORWARD | grep -qF -- '-i podnest-+ -j PODNEST-OUT' || exit 1
iptables -w 10 -t mangle -S INPUT | grep -qF -- '-i podnest-+ -j PODNEST-HOST' || exit 1
iptables -w 10 -t mangle -S PODNEST-OUT | grep -qF -- '-d 169.254.0.0/16 -j DROP' || exit 1
iptables -w 10 -t mangle -S PODNEST-HOST | grep -q -- 'PODNEST-HOST -j DROP$'
";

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
    /// Why a server of the Swarm gets nothing, in words for a person.
    pub left_out: Vec<String>,
}

struct Seen {
    member: Member,
    /// Only of a manager.
    cluster: Option<String>,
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
                    tracing::warn!("{} gives no list of the Swarm: {error}", seen_manager.member.name);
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
                return Self::of(id, docker, own_node, nodes, seen).await;
            }
        }
        Err(Error::conflict(if no_majority {
            "The Docker Swarm has lost too many of its managers, so nothing can be changed. What \
             runs keeps running. Bring the managers back first."
        } else {
            "None of your servers that answer is a manager of this Docker Swarm. Add one of its \
             managers as a server."
        }))
    }

    async fn of(
        id: String,
        manager: Docker,
        own_node: String,
        nodes: HashMap<String, Node>,
        seen: Vec<Seen>,
    ) -> Result<Self> {
        let mut left_out = Vec::new();
        let mut members: Vec<Member> = Vec::new();
        for Seen { member, .. } in seen {
            let Some(node) = nodes.get(&member.node_id) else { continue };
            let ready = node.status.as_ref().and_then(|status| status.state);
            let open = node.spec.as_ref().and_then(|spec| spec.availability);
            if ready != Some(NodeState::READY) {
                left_out.push(format!("{} does not answer in the Swarm", member.name));
            } else if open == Some(NodeSpecAvailabilityEnum::DRAIN) {
                left_out.push(format!("{} is set to take nothing (drain)", member.name));
            } else {
                members.push(member);
            }
        }
        // The own server first: images come from there.
        members.sort_by_key(|member| (member.node_id != own_node, member.name.clone()));
        if let Some(kind) = members.first().map(|first| first.kind.clone()) {
            members.retain(|member| {
                let same = member.kind == kind;
                if !same {
                    let (name, other) = (&member.name, &member.kind);
                    left_out.push(format!("{name} has another kind of processor ({other})"));
                }
                same
            });
        }
        Ok(Self { id, manager, members, own_node, left_out })
    }

    pub fn member(&self, node_id: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.node_id == node_id)
    }

    /// Lets the containers of a project come only to these nodes. On all others, what runs there
    /// stops and moves away. A server that is down keeps what it had, so that a database is back
    /// the moment its server is.
    pub async fn mark(&self, service_id: &str, ready: &[&str]) -> Result<()> {
        let label = node_label(service_id);
        let nodes = self.manager.list_nodes(None::<ListNodesOptions>).await.map_err(explain)?;
        for node in nodes {
            let id = node.id.clone().unwrap_or_default();
            let wanted = ready.contains(&&*id);
            let state = node.status.as_ref().and_then(|status| status.state);
            if !wanted && !ready.is_empty() && state == Some(NodeState::DOWN) {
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
    let Some(node_id) = swarm.node_id.filter(|id| !id.is_empty()) else { return Ok(None) };
    let cluster = swarm.cluster.and_then(|cluster| cluster.id);
    let cluster = cluster.filter(|_| swarm.control_available == Some(true));
    let member = Member {
        server_id: row.id.clone(),
        name: row.name.clone(),
        node_id,
        host: engine.host(&row.id).await?,
        docker,
        kind: info.architecture.unwrap_or_default(),
    };
    Ok(Some(Seen { member, cluster }))
}

/// Whether the firewall for apps is on a server. On Podnest's own server the installer puts it
/// there, and `engine` has no right to look.
pub(super) async fn has_firewall(engine: &Engine, server_id: &str) -> Result<bool> {
    let Some(host) = engine.servers.ssh(server_id).await? else { return Ok(true) };
    let output = host.run_as_admin("exec sh -s", FIREWALL.as_bytes(), LONGEST_LOOK).await?;
    Ok(output.exit_code == 0)
}
