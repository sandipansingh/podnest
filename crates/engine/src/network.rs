//! The private network each environment gets.

use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
    ops::Range,
};

use anyhow::anyhow;
use bollard::{
    Docker,
    models::{Ipam, IpamConfig, NetworkCreateRequest},
    query_parameters::InspectNetworkOptions,
};
use podnest_core::{Error, Result};
use podnest_db::{
    Db, WriteTx,
    entities::{environments, projects},
    kinds::EnvironmentKind,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};

use crate::host::{ContainerState, ENVIRONMENT, Host};

/// All of Podnest's networks are in 10.211.0.0/16. Docker's own ranges run out after about 30
/// networks; this one has room for 1,024 of 64 addresses each.
const FIRST: u32 = u32::from_be_bytes([10, 211, 0, 0]);
const SIZE: u32 = 64;
const COUNT: u32 = 1024;
/// How many containers fit: an address each for the network itself, for messages to all, for the
/// server and for Caddy are taken.
const ROOM: usize = SIZE as usize - 4;
const BRIDGE_NAME: &str = "com.docker.network.bridge.name";
/// The networks from this number on may use the server's private network.
const PRIVATE_TOO: u32 = COUNT / 2;

/// The network of the builder. The last range below `PRIVATE_TOO` is kept for it. All teams share
/// it, so builds never reach the private network.
pub const BUILDS: &str = "podnest-builds";
pub const BUILDS_SUBNET: &str = "10.211.127.192/26";

/// What the containers in a network can reach besides the internet. The script `podnest-firewall`
/// enforces it on the server, by the name of the network's bridge. No network reaches the server's
/// own programs, or the address where a cloud hands out its keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Internet,
    /// Also other machines in the server's private network. Only for the team of the install, and not
    /// for its previews.
    PrivateNetwork,
}

/// How many more containers fit into an environment after `coming` have started and those in `going`
/// have stopped. Fails if they do not all fit.
pub(crate) fn room_after(
    all: &[ContainerState],
    environment_id: &str,
    going: impl Fn(&ContainerState) -> bool,
    coming: usize,
) -> Result<usize> {
    let stay = all.iter().filter(|state| {
        let here = state.labels.get(ENVIRONMENT).is_some_and(|id| id == environment_id);
        here && (state.running || state.restarting) && !going(state)
    });
    ROOM.checked_sub(stay.count() + coming).ok_or_else(|| {
        Error::conflict(format!(
            "This environment has room for {ROOM} containers. Put this project in an environment \
             of its own, or use fewer services."
        ))
    })
}

/// Makes the network of the builder if it is missing.
pub async fn ensure_builds(docker: &Docker) -> Result<()> {
    let labels = HashMap::from([("dev.podnest.part".to_owned(), "buildkit".to_owned())]);
    match docker.create_network(request(BUILDS, BUILDS_SUBNET, labels)?).await {
        Ok(_) => Ok(()),
        Err(error) if error.to_string().contains("overlaps") => Err(Error::conflict(format!(
            "Builds need the address range {BUILDS_SUBNET}, which is already used on this \
                 server."
        ))),
        Err(error) => {
            // It exists already, or somebody else made it in between.
            let found = docker.inspect_network(BUILDS, None::<InspectNetworkOptions>).await;
            let options = found.ok().and_then(|network| network.options).unwrap_or_default();
            if options.get(BRIDGE_NAME) == Some(&bridge_name(BUILDS_SUBNET)?) {
                return Ok(());
            }
            Err(anyhow!(error).context("the network for builds").into())
        }
    }
}

/// What Docker needs to know to make a network that the firewall recognizes.
pub(crate) fn request(
    name: &str,
    subnet: &str,
    labels: HashMap<String, String>,
) -> Result<NetworkCreateRequest> {
    let range = IpamConfig { subnet: Some(subnet.to_owned()), ..Default::default() };
    Ok(NetworkCreateRequest {
        name: name.to_owned(),
        driver: Some("bridge".into()),
        ipam: Some(Ipam { config: Some(vec![range]), ..Default::default() }),
        // The firewall has rules for IPv4 only.
        enable_ipv6: Some(false),
        labels: Some(labels),
        options: Some(HashMap::from([(BRIDGE_NAME.to_owned(), bridge_name(subnet)?)])),
        ..Default::default()
    })
}

/// The name of a network's bridge on the server. Never change it without `podnest-firewall`.
pub fn bridge_name(subnet: &str) -> Result<String> {
    let (first, last) = ends(subnet)?;
    let number = first.checked_sub(FIRST).map(|from| from / SIZE).filter(|n| *n < COUNT);
    let number = number
        .filter(|n| (first, last) == (FIRST + n * SIZE, FIRST + n * SIZE + SIZE - 1))
        .ok_or_else(|| {
            Error::invalid("subnet", format!("\"{subnet}\" is not a range of Podnest."))
        })?;
    // Linux allows 15 characters.
    let reach = if number < PRIVATE_TOO { 'x' } else { 'l' };
    Ok(format!("podnest-{reach}{number}"))
}

/// The Docker network of an environment. It never holds a dot, because Caddy finds an app as
/// `<container>.<network>`.
pub fn network_name(environment_id: &str) -> String {
    format!("podnest-{environment_id}")
}

/// What a person can do when the ranges run out.
pub(crate) const MAKE_ROOM: &str = "Delete projects and environments that nobody needs. What is in \
                                    the bin takes room until it leaves it after 7 days.";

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
    // Most have one, and then nobody has to wait for other changes.
    let before = environments::Entity::find_by_id(id).one(db.read()).await?;
    if let Some(subnet) = before.and_then(|environment| environment.network_subnet) {
        return Ok((subnet, false));
    }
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
    let subnet = next_subnet(&taken, reach(&tx, &environment).await?)?;
    save(&tx, id, Some(subnet.clone())).await?;
    tx.commit().await?;
    Ok((subnet, true))
}

/// A range is chosen once. Before a project may leave the first team, `team_moves` gives it another
/// one.
async fn reach(tx: &WriteTx, environment: &environments::Model) -> Result<Reach> {
    // It may run code from a stranger's pull request.
    if environment.kind == EnvironmentKind::Preview {
        return Ok(Reach::Internet);
    }
    let project = projects::Entity::find_by_id(&environment.project_id).one(&**tx).await?;
    let team = project.ok_or_else(|| Error::not_found("project"))?.team_id;
    // Before setup there is no such team, and nobody gets more than the internet.
    let first = podnest_actions::instance_team(&**tx).await;
    Ok(if first.is_ok_and(|first| first == team) { Reach::PrivateNetwork } else { Reach::Internet })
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

/// Where new environments get their ranges.
fn numbers(reach: Reach) -> Range<u32> {
    match reach {
        // The last one is for builds.
        Reach::Internet => 0..PRIVATE_TOO - 1,
        Reach::PrivateNetwork => PRIVATE_TOO..COUNT,
    }
}

/// How many more environments can get a range, for the kind that has fewer left.
pub(crate) fn ranges_left(taken: &[String]) -> Result<usize> {
    let taken = taken.iter().map(|range| ends(range)).collect::<Result<Vec<_>>>()?;
    let taken: HashSet<u32> =
        taken.iter().filter_map(|(first, _)| Some(first.checked_sub(FIRST)? / SIZE)).collect();
    let left = |reach| numbers(reach).filter(|number| !taken.contains(number)).count();
    Ok(left(Reach::Internet).min(left(Reach::PrivateNetwork)))
}

/// The first free range for a new environment's network. `taken` holds every range in use, such as
/// `10.211.0.0/26`, and may include ranges of other sizes that Podnest did not hand out.
pub fn next_subnet(taken: &[String], reach: Reach) -> Result<String> {
    let taken = taken.iter().map(|range| ends(range)).collect::<Result<Vec<_>>>()?;
    numbers(reach)
        .map(|n| FIRST + n * SIZE)
        .find(|first| !taken.iter().any(|(from, to)| *from < first + SIZE && first <= to))
        .map(|first| format!("{}/26", Ipv4Addr::from(first)))
        .ok_or_else(|| {
            Error::conflict(format!("This server has no room for another environment. {MAKE_ROOM}"))
        })
}

/// The first and last address of a range. IPv6 ranges never overlap ours, so they are empty.
pub(crate) fn ends(range: &str) -> Result<(u32, u32)> {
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
    use podnest_actions::{Cx, testing::Team};
    use podnest_core::new_id;
    use std::time::Duration;
    use tokio::time::timeout;

    use super::*;

    #[test]
    fn an_environment_has_room_for_sixty_containers() {
        let state = |name: usize, environment: &str| ContainerState {
            name: name.to_string(),
            running: true,
            labels: [(ENVIRONMENT.to_owned(), environment.to_owned())].into(),
            ..ContainerState::default()
        };
        let mut all: Vec<_> = (0..20).map(|name| state(name, "one")).collect();
        all.extend((0..50).map(|name| state(name, "two")));
        all.push(ContainerState { running: false, ..state(99, "one") });
        let room = |coming| room_after(&all, "one", |state| state.name == "0", coming);
        assert_eq!(room(41).unwrap(), 0);
        assert_eq!(room(1).unwrap(), 40);
        let error = room(42).unwrap_err().public_message();
        assert!(error.contains("room for 60 containers"), "{error}");
    }

    #[test]
    fn each_environment_has_its_own_network_name() {
        assert_eq!(network_name("env_01abc"), "podnest-env_01abc");
    }

    #[test]
    fn each_range_is_given_once() {
        let mut taken = Vec::new();
        for (reach, count) in [(Reach::Internet, 511), (Reach::PrivateNetwork, 512)] {
            for given in 0..count {
                assert_eq!(
                    ranges_left(&taken).unwrap(),
                    if reach == Reach::Internet { 511 - given } else { 0 }
                );
                taken.push(next_subnet(&taken, reach).unwrap());
            }
            assert_eq!(next_subnet(&taken, reach).unwrap_err().code(), "conflict");
        }
        assert_eq!(taken[..2], ["10.211.0.0/26", "10.211.0.64/26"]);
        assert_eq!(taken[511], "10.211.128.0/26");
        assert_eq!(taken[1022], "10.211.255.192/26");
        assert!(!taken.contains(&BUILDS_SUBNET.to_owned()));
        // A deleted environment's range is used again.
        taken.remove(5);
        assert_eq!(next_subnet(&taken, Reach::Internet).unwrap(), "10.211.1.64/26");
    }

    /// The firewall goes by these names.
    #[test]
    fn a_bridge_name_says_what_its_network_may_reach() {
        for (subnet, name) in [
            ("10.211.0.0/26", "podnest-x0"),
            (BUILDS_SUBNET, "podnest-x511"),
            ("10.211.128.0/26", "podnest-l512"),
            ("10.211.255.192/26", "podnest-l1023"),
        ] {
            assert_eq!(bridge_name(subnet).unwrap(), name);
        }
        for wrong in ["10.210.0.0/26", "10.212.0.0/26", "10.211.0.0/16", "10.211.0.0/27", "::/64"] {
            assert_eq!(bridge_name(wrong).unwrap_err().code(), "invalid", "{wrong}");
        }
    }

    async fn new_range(cx: &Cx, team: &Team, kind: EnvironmentKind) -> String {
        let (project, id) = (new_id("prj"), new_id("env"));
        let tx = cx.db.begin_write().await.unwrap();
        projects::Entity::insert(projects::ActiveModel {
            id: Set(project.clone()),
            team_id: Set(team.id.clone()),
            name: Set("Shop".into()),
            slug: Set(project.clone()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        environments::Entity::insert(environments::ActiveModel {
            id: Set(id.clone()),
            project_id: Set(project),
            name: Set("production".into()),
            kind: Set(kind),
            locked: Set(false),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let (subnet, new) = range(&cx.db, &id, &[]).await.unwrap();
        assert!(new);
        // It keeps the range, and whoever asks does not wait for somebody else's change.
        let _busy = cx.db.begin_write().await.unwrap();
        let again = timeout(Duration::from_secs(2), range(&cx.db, &id, &[])).await;
        assert_eq!(again.expect("it does not wait").unwrap(), (subnet.clone(), false));
        subnet
    }

    #[tokio::test]
    async fn only_the_team_of_the_install_reaches_the_private_network() {
        use EnvironmentKind::{Preview, Production};
        podnest_db::testing::both(|db| async move {
            let (cx, first) = Team::new(db).await;
            let other = Team::add(&cx, "other").await;
            assert_eq!(new_range(&cx, &first, Production).await, "10.211.128.0/26");
            assert_eq!(new_range(&cx, &other, Production).await, "10.211.0.0/26");
            // A preview may run code from a stranger's pull request.
            assert_eq!(new_range(&cx, &first, Preview).await, "10.211.0.64/26");
        })
        .await;
    }

    #[test]
    fn ranges_of_others_are_respected() {
        let next = |taken: &[&str]| {
            let taken: Vec<_> = taken.iter().map(|range| range.to_string()).collect();
            next_subnet(&taken, Reach::Internet)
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
