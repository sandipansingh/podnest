//! What would be gone if a server is lost today: for each service with data, its newest good copy
//! that is not on the same server. It only reads what `backups` saved.
//!
//! Podnest often cannot know where a place stands. It knows its own folders, and places that lead to
//! one of its servers or domains by name. Of any other it only says its name, and promises nothing.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::IpAddr,
};

use axum::{Json, extract::State};
use podnest_actions::{
    LOCAL_SERVER,
    areas::backups::{settings, store_problems},
};
use podnest_core::{Result, Secret, created_at_ms};
use podnest_db::{
    entities::{backup_plans, backup_stores, backups, domains, servers, services, volumes},
    kinds::{BackupReason, BackupState, ServiceKind, StoreKind, VolumeKind},
    sea_orm::{
        ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        sea_query::SelectStatement,
    },
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Places, Routes};

#[derive(Debug, Serialize, ToSchema)]
pub struct AtRisk {
    /// Services with data of their own. Those that would lose the most come first
    pub services: Vec<AtRiskService>,
    /// How many others have no data of their own. They come back from their code or image
    pub without_data: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AtRiskService {
    pub id: String,
    pub name: String,
    pub kind: ServiceKind,
    pub project_id: String,
    pub project_name: String,
    pub environment_name: String,
    /// The newest good copy in a place that is not known to be on its server. One in a place that works
    /// goes before a newer one in a place that does not. Without one, all its data would be gone
    pub safe: Option<SafeCopy>,
    /// A newer copy that is on the same server, and would be lost together with it
    pub same_server: Option<SafeCopy>,
    /// Whether a plan makes new copies outside its server
    pub planned: bool,
    /// Databases inside a project that have a copy of their own outside its server
    pub parts: Vec<SafePart>,
    /// Folders of the server that it uses. No backup holds them
    pub folders: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct SafeCopy {
    pub backup_id: String,
    /// It holds the data of this moment. What came later would be lost
    pub made_at: i64,
    /// Whether it was restored once, to see that it works
    pub checked: bool,
    /// The place where it is kept
    pub store_name: String,
    /// The place did not work at its last check, so nobody knows whether the copy is still there
    pub store_fails: bool,
    /// What else the database held that is not in this copy, such as `the database reports`
    pub left_out: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SafePart {
    /// Its name in the Compose file
    pub name: String,
    pub copy: SafeCopy,
}

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

/// What would be lost if a server is gone
///
/// The newest good copy of every service with data, if it is not on the same server. To open copies
/// after Podnest's own server is lost, you also need the recovery file: see `/backup-recovery`.
#[utoipa::path(get, path = "/at-risk", operation_id = "read_at_risk",
    responses((status = 200, body = AtRisk)))]
async fn read(State(state): State<AppState>, caller: Caller) -> Answer<AtRisk> {
    let db = state.cx.db.read();
    let places = Places::load(db, &caller.access).await?;
    let readable = places.with(&caller.access, "services.read", "service");
    let mut ids = places.with(&caller.access, "backups.read", "backup");
    ids.retain(|id| readable.contains(id));

    let rows = services::Entity::find()
        .filter(services::Column::EnvironmentId.is_in(ids.clone()))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Name)
        .all(db)
        .await?;
    let found = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.in_subquery(Places::services(ids.clone())))
        .filter(volumes::Column::DeletedAt.is_null())
        .order_by_asc(volumes::Column::MountPath)
        .all(db)
        .await?;
    let copies = newest(db, Places::services(ids.clone())).await?;
    let plans = backup_plans::Entity::find()
        .filter(backup_plans::Column::ServiceId.in_subquery(Places::services(ids)))
        .filter(backup_plans::Column::Enabled.eq(true))
        .filter(backup_plans::Column::Part.is_null())
        .select_only()
        .columns([backup_plans::Column::ServiceId, backup_plans::Column::StoreId])
        .into_tuple::<(Option<String>, String)>()
        .all(db)
        .await?;
    let used: HashSet<_> =
        copies.iter().map(|copy| &copy.store_id).chain(plans.iter().map(|plan| &plan.1)).collect();
    let stores =
        backup_stores::Entity::find().filter(backup_stores::Column::Id.is_in(used)).all(db).await?;
    let stands = where_they_stand(&state, &stores).await?;
    let fails = store_problems(db, &stores).await?;
    let stores: HashMap<_, _> = stores.into_iter().map(|store| (store.id, store.name)).collect();
    let copy_of = |row: &backups::Model| SafeCopy {
        backup_id: row.id.clone(),
        made_at: created_at_ms(&row.id).unwrap_or_default(),
        checked: row.verified_at.is_some(),
        store_name: stores.get(&row.store_id).cloned().unwrap_or_default(),
        store_fails: fails.contains_key(&row.store_id),
        left_out: left_out(row),
    };
    let mut of_copies: HashMap<&str, Vec<&backups::Model>> = HashMap::new();
    for copy in &copies {
        if let Some(id) = &copy.service_id {
            of_copies.entry(id).or_default().push(copy);
        }
    }

    let mut of_volumes: HashMap<String, Vec<volumes::Model>> = HashMap::new();
    for volume in found {
        of_volumes.entry(volume.service_id.clone()).or_default().push(volume);
    }
    let (mut all, mut without_data) = (Vec::new(), 0);
    for row in rows {
        let Some(place) = places.get(&row.environment_id) else { continue };
        let volumes = of_volumes.remove(&row.id).unwrap_or_default();
        let has = |kind| volumes.iter().any(|volume| volume.kind == kind);
        if row.kind != ServiceKind::Database && !has(VolumeKind::Volume) && !has(VolumeKind::Folder)
        {
            without_data += 1;
            continue;
        }
        let outside = |store: &String| match stands.get(store) {
            Some(Stands::On(server_id)) => row.server_id != *server_id,
            Some(Stands::OnOurs) => false,
            Some(Stands::Elsewhere) | None => true,
        };
        // The newest first, one for each place and part.
        let own = of_copies.get(row.id.as_str()).map_or(&[][..], Vec::as_slice);
        let whole = || own.iter().filter(|copy| copy.part.is_none());
        let away = || whole().filter(|copy| outside(&copy.store_id));
        let safe =
            away().find(|copy| !fails.contains_key(&copy.store_id)).or_else(|| away().next());
        let safe = safe.map(|copy| copy_of(copy));
        let same_server =
            whole().next().filter(|copy| !outside(&copy.store_id)).map(|copy| copy_of(copy));
        let mut parts: Vec<SafePart> = Vec::new();
        let works = |copy: &&&backups::Model| {
            outside(&copy.store_id) && !fails.contains_key(&copy.store_id)
        };
        for copy in own.iter().filter(works) {
            let Some(name) = &copy.part else { continue };
            if !parts.iter().any(|part| part.name == *name) {
                parts.push(SafePart { name: name.clone(), copy: copy_of(copy) });
            }
        }
        let folders = volumes.iter().filter(|volume| volume.kind == VolumeKind::Folder);
        all.push(AtRiskService {
            planned: plans.iter().any(|(id, store)| id.as_ref() == Some(&row.id) && outside(store)),
            folders: folders.map(|volume| volume.mount_path.clone()).collect(),
            project_id: place.project.id.clone(),
            project_name: place.project.name.clone(),
            environment_name: place.environment.name.clone(),
            id: row.id,
            name: row.name,
            kind: row.kind,
            safe,
            same_server,
            parts,
        });
    }
    // Those without a copy that is surely there come first, and then those with the oldest one.
    all.sort_by_key(|service| {
        let copy = service.safe.as_ref().filter(|copy| !copy.store_fails);
        copy.map(|copy| copy.made_at)
    });
    Ok(Json(AtRisk { services: all, without_data }))
}

/// The newest good copy of each service, part and place, the newest first.
async fn newest(
    db: &impl ConnectionTrait,
    services: SelectStatement,
) -> Result<Vec<backups::Model>> {
    use backups::Column::{Id, Part, Reason, ServiceId, State, StoreId, VerifyResult};
    let ids: Vec<Option<String>> = backups::Entity::find()
        .select_only()
        .column_as(Id.max(), "newest")
        .filter(ServiceId.in_subquery(services))
        .filter(State.eq(BackupState::Done))
        .filter(VerifyResult.is_null())
        // The data that somebody did not want any more, and a file from elsewhere.
        .filter(Reason.is_not_in([BackupReason::BeforeRestore, BackupReason::Upload]))
        .group_by(ServiceId)
        .group_by(Part)
        .group_by(StoreId)
        .into_tuple()
        .all(db)
        .await?;
    let rows = backups::Entity::find().filter(Id.is_in(ids.into_iter().flatten()));
    Ok(rows.order_by_desc(Id).all(db).await?)
}

#[derive(Debug, PartialEq, Eq)]
enum Stands {
    /// On this server, for certain.
    On(String),
    /// On one of Podnest's servers, but nobody knows which. So it counts for none as outside.
    OnOurs,
    /// Nothing tells that it is on one of Podnest's servers.
    Elsewhere,
}

async fn where_they_stand(
    state: &AppState,
    stores: &[backup_stores::Model],
) -> Result<HashMap<String, Stands>> {
    let db = state.cx.db.read();
    let mut hosts = HashMap::new();
    for store in stores {
        let host = match store.kind {
            StoreKind::Local => Some("localhost".to_owned()),
            _ => host_of(&settings(&state.cx.secrets, store)?),
        };
        hosts.insert(store.id.clone(), host);
    }
    let named: HashSet<_> = hosts.values().flatten().cloned().collect();
    let servers: Vec<(String, Option<String>)> = servers::Entity::find()
        .select_only()
        .columns([servers::Column::Id, servers::Column::Host])
        .into_tuple()
        .all(db)
        .await?;
    let domains: Vec<(String, String)> = domains::Entity::find()
        .filter(domains::Column::Host.is_in(named))
        .select_only()
        .columns([domains::Column::Host, domains::Column::ServiceId])
        .into_tuple()
        .all(db)
        .await?;
    let of: Vec<(String, String)> = services::Entity::find()
        .filter(services::Column::Id.is_in(domains.iter().map(|one| &one.1)))
        .select_only()
        .columns([services::Column::Id, services::Column::ServerId])
        .into_tuple()
        .all(db)
        .await?;
    let of: HashMap<_, _> = of.into_iter().collect();
    let domains: HashMap<_, _> =
        domains.into_iter().filter_map(|(host, id)| Some((host, of.get(&id)?.clone()))).collect();
    let ours = [&state.config.apps_domain, &state.config.dashboard_domain];
    let ours: Vec<_> = ours.into_iter().flatten().map(|name| name.to_lowercase()).collect();
    let stands = hosts.into_iter().map(|(id, host)| {
        (id, host.map_or(Stands::Elsewhere, |host| stands(&host, &servers, &domains, &ours)))
    });
    Ok(stands.collect())
}

/// `servers` and `domains` have a server and its host, and `ours` has the names of this install.
fn stands(
    host: &str,
    servers: &[(String, Option<String>)],
    domains: &HashMap<String, String>,
    ours: &[String],
) -> Stands {
    let is = |other: &str| other.eq_ignore_ascii_case(host);
    // A name without a dot is one of a container, and only works on the same server.
    let inside = match host.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => !host.contains('.') || is("host.docker.internal"),
    };
    if inside {
        return Stands::On(LOCAL_SERVER.to_owned());
    }
    let server = servers.iter().find(|(_, of)| of.as_deref().is_some_and(is)).map(|one| &one.0);
    if let Some(id) = server.or_else(|| domains.get(host)) {
        return Stands::On(id.clone());
    }
    let below =
        |name: &String| host.strip_suffix(name.as_str()).is_some_and(|it| it.ends_with('.'));
    if ours.iter().any(|name| is(name) || below(name)) { Stands::OnOurs } else { Stands::Elsewhere }
}

/// The host in the settings of a place. Without one, it is the provider's own.
fn host_of(settings: &BTreeMap<String, Secret>) -> Option<String> {
    let host = match (settings.get("host"), settings.get("url")) {
        (Some(host), _) => host.expose().trim().to_owned(),
        (_, Some(url)) => url::Url::parse(url.expose().trim()).ok()?.host_str()?.to_owned(),
        _ => return None,
    };
    Some(host.trim_matches(['[', ']']).trim_end_matches('.').to_lowercase())
}

fn left_out(row: &backups::Model) -> Vec<String> {
    let saved = row.left_out.as_ref();
    saved.and_then(|saved| Vec::deserialize(&saved.0).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_on_our_own_servers_is_found_by_its_name() {
        let servers = [
            (LOCAL_SERVER.to_owned(), None),
            ("srv_two".to_owned(), Some("203.0.113.9".to_owned())),
        ];
        let domains = HashMap::from([("minio.shop.test".to_owned(), "srv_two".to_owned())]);
        let ours = ["apps.test".to_owned(), "podnest.test".to_owned()];
        let at = |host: &str| stands(host, &servers, &domains, &ours);
        for host in ["localhost", "127.0.0.1", "::1", "minio", "host.docker.internal"] {
            assert_eq!(at(host), Stands::On(LOCAL_SERVER.into()), "{host}");
        }
        for host in ["203.0.113.9", "minio.shop.test"] {
            assert_eq!(at(host), Stands::On("srv_two".into()), "{host}");
        }
        for host in ["minio-x1.apps.test", "podnest.test"] {
            assert_eq!(at(host), Stands::OnOurs, "{host}");
        }
        for host in ["s3.example.com", "notapps.test", "203.0.113.10"] {
            assert_eq!(at(host), Stands::Elsewhere, "{host}");
        }
    }

    #[test]
    fn the_host_of_a_place_comes_from_its_settings() {
        let host = |name: &str, value: &str| {
            host_of(&[(name.to_owned(), value.to_owned().into())].into_iter().collect())
        };
        assert_eq!(host("host", "Backup.Example.com").unwrap(), "backup.example.com");
        assert_eq!(host("url", "https://[::1]:9000/x").unwrap(), "::1");
        assert_eq!(host("url", "http://minio:9000").unwrap(), "minio");
        assert_eq!(host("bucket", "mine"), None);
    }
}
