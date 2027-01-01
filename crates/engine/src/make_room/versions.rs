//! Earlier versions of apps, and the images that are left of them.

use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};

use podnest_actions::{
    Actor, Outcome,
    areas::{
        make_room::{RemoveVersions, earlier, is_from_git, kept, left_over, remove, spare, whole},
        servers::{OFFLINE, WAITING},
        services::Found,
        spread::copies_of,
        swarm::placed,
    },
    run,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, servers, service_servers, services},
    kinds::{DeployState, ServiceKind},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QuerySelect},
};
use tokio::time::timeout;

use crate::{
    Engine, compose,
    deploy::{copies, image_name},
    host::Host,
    spread,
};

/// Databases take only so many values in one question.
const AT_ONCE: usize = 500;
/// Of one app, when a person chose a smaller number. Its server may be slow, and others wait.
const LONGEST_TRIM: Duration = Duration::from_secs(2 * 60);

/// A version that was given up.
pub(super) struct Gone {
    pub team_id: String,
    /// The app with its project.
    pub app: String,
    pub number: i64,
}

fn is_stack(service: &services::Model) -> bool {
    matches!(service.kind, ServiceKind::Compose | ServiceKind::Template)
}

async fn find(engine: &Engine, id: &str) -> Result<Option<services::Model>> {
    Ok(services::Entity::find_by_id(id).one(engine.cx.db.read()).await?)
}

/// The same for cleaning a full disk. Not a project on a Docker Swarm: other servers run its versions
/// too, and the Swarm starts them by itself.
async fn find_to_clean(engine: &Engine, id: &str) -> Result<Option<services::Model>> {
    if placed(engine.cx.db.read(), id).await?.is_some() {
        return Ok(None);
    }
    find(engine, id).await
}

/// Removes the versions above the number that a person chose. `held` says that the caller has
/// `compose::lock` of the service. `asleep` is the version whose own job for going to sleep calls
/// this.
pub(crate) async fn keep(
    engine: &Engine,
    service_id: &str,
    held: bool,
    asleep: Option<&str>,
) -> Result<()> {
    // While its files are copied, for example. The next deploy looks again.
    let lock = if held { None } else { compose::try_lock(service_id) };
    if !held && lock.is_none() {
        return Ok(());
    }
    let Some(service) = find(engine, service_id).await? else { return Ok(()) };
    // Before anything is given up, because this fails if the server is away.
    leftovers_of(engine, &service, &service.server_id, true).await?;
    let tx = engine.cx.db.begin_write().await?;
    let Some(service) = services::Entity::find_by_id(service_id).one(&*tx).await? else {
        return Ok(());
    };
    let most = kept(&*tx, service_id, service.kind).await?;
    let rows = whole(&*tx, &spare(&*tx, &service, most, asleep).await?).await?;
    if rows.is_empty() {
        return Ok(());
    }
    remove(&tx, &service, &rows).await?;
    tx.commit().await?;
    delete(engine, &service, &rows).await
}

/// The same for one service or for all, after a person chose a smaller number.
#[doc(hidden)]
pub async fn trim(engine: &Engine, service_id: Option<&str>) -> Result<()> {
    let mut all = services::Entity::find()
        .select_only()
        .columns([services::Column::Id, services::Column::ServerId])
        .filter(services::Column::Kind.ne(ServiceKind::Database));
    if let Some(id) = service_id {
        all = all.filter(services::Column::Id.eq(id));
    }
    let all: Vec<(String, String)> = all.into_tuple().all(engine.cx.db.read()).await?;
    let mut slow = HashSet::new();
    for (id, server_id) in all {
        // The next deploy of an app removes its old versions too.
        if slow.contains(&server_id) {
            continue;
        }
        match timeout(LONGEST_TRIM, keep(engine, &id, false, None)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!("old versions of {id} stay for now: {error}"),
            Err(_) => {
                tracing::warn!("old versions on {server_id} stay for now: it is slow");
                slow.insert(server_id);
            }
        }
    }
    Ok(())
}

/// Gives up the versions of a service above `most`, with an entry in the activity list.
pub(super) async fn give_up(
    engine: &Engine,
    service_id: &str,
    most: usize,
    by_person: bool,
) -> Result<Vec<Gone>> {
    let db = engine.cx.db.read();
    let Some(_lock) = compose::try_lock(service_id) else { return Ok(Vec::new()) };
    let Some(service) = find_to_clean(engine, service_id).await? else { return Ok(Vec::new()) };
    let mut rows = Vec::new();
    for row in whole(db, &spare(db, &service, most, None).await?).await? {
        if by_person || is_from_git(db, &service, &row).await? {
            rows.push(row);
        }
    }
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let action = RemoveVersions {
        service_id: service_id.to_owned(),
        deploy_ids: rows.iter().map(|row| row.id.clone()).collect(),
        why: "The disk of the server was almost full.".to_owned(),
    };
    let removed = match run(&engine.cx, &Actor::system("make room"), action).await? {
        Outcome::Done { value, .. } => value,
        _ => return Ok(Vec::new()),
    };
    rows.retain(|row| removed.contains(&row.id));
    // The database gave them up, so people must hear of it in any case.
    if let Err(error) = delete(engine, &service, &rows).await {
        tracing::warn!("old versions of {service_id} stay on the server for now: {error}");
    }
    let place = Found::find(db, service_id).await?.place;
    Ok(rows
        .into_iter()
        .map(|row| Gone {
            team_id: place.project.team_id.clone(),
            app: format!("{} in {}", service.name, place.project.name),
            number: row.number,
        })
        .collect())
}

/// Deletes versions that the database gave up. An image that stays because of an error is found by
/// `leftovers` later.
async fn delete(engine: &Engine, service: &services::Model, rows: &[deploys::Model]) -> Result<()> {
    if is_stack(service) {
        let found = Found::find(engine.cx.db.read(), &service.id).await?;
        for row in rows {
            compose::remove_images(engine, &found, row).await;
        }
        return Ok(());
    }
    let host = engine.host(&service.server_id).await?;
    spread::remove(engine, &service.id, rows).await?;
    for row in rows {
        let one = async {
            copies::remove(&*host, &copies::names(row)).await?;
            host.remove_image(&image_name(row)).await
        };
        if let Err(error) = one.await {
            tracing::warn!("the version {} stays on the server for now: {error}", row.id);
        }
    }
    Ok(())
}

/// The apps and projects of a server, with how many earlier versions each has.
pub(super) async fn with_earlier(engine: &Engine, server_id: &str) -> Result<Vec<(String, usize)>> {
    let db = engine.cx.db.read();
    let mut found = Vec::new();
    for id in on(engine, server_id).await? {
        let Some(service) = find_to_clean(engine, &id).await? else { continue };
        let count = earlier(db, &service).await?.len();
        if count > 1 {
            found.push((id, count));
        }
    }
    Ok(found)
}

/// The IDs of the apps and projects that have something on a server.
async fn on(engine: &Engine, server_id: &str) -> Result<Vec<String>> {
    let db = engine.cx.db.read();
    let copies: Vec<String> = service_servers::Entity::find()
        .filter(service_servers::Column::ServerId.eq(server_id))
        .all(db)
        .await?
        .into_iter()
        .map(|row| row.service_id)
        .collect();
    let there = Condition::any()
        .add(services::Column::ServerId.eq(server_id))
        .add(services::Column::Id.is_in(copies));
    let all = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(there)
        .filter(services::Column::Kind.ne(ServiceKind::Database));
    Ok(all.into_tuple().all(db).await?)
}

/// Deletes the images on a server that failed deploys left behind, and those of versions that were
/// given up while something was in the way.
pub async fn leftovers(engine: &Engine, server_id: &str) -> Result<()> {
    for id in on(engine, server_id).await? {
        let Some(_lock) = compose::try_lock(&id) else { continue };
        // Read after the lock, or another version may be live by now.
        let Some(service) = find_to_clean(engine, &id).await? else { continue };
        leftovers_of(engine, &service, server_id, false).await?;
    }
    Ok(())
}

/// `everywhere` is with the copies of the app on other servers. The caller holds `compose::lock`.
async fn leftovers_of(
    engine: &Engine,
    service: &services::Model,
    server_id: &str,
    everywhere: bool,
) -> Result<()> {
    on_one(engine, service, server_id).await?;
    if !everywhere {
        return Ok(());
    }
    let db = engine.cx.db.read();
    for id in copies_of(db, &service.id).await? {
        let row = servers::Entity::find_by_id(&id).one(db).await?;
        if row.is_some_and(|row| ![OFFLINE, WAITING].contains(&&*row.status))
            && let Err(error) = on_one(engine, service, &id).await
        {
            tracing::warn!("old images of {} stay on {id} for now: {error}", service.id);
        }
    }
    Ok(())
}

async fn on_one(engine: &Engine, service: &services::Model, server_id: &str) -> Result<()> {
    let host = engine.host(server_id).await?;
    let name = format!("podnest-app/{}", service.id);
    // The deploy decides, not the image. One without a deploy stays: the database may be an older
    // copy, or another install may use the same Docker. IDs have no "-", and the images of a project
    // have the name of their part behind it.
    let mut by_deploy = BTreeMap::<String, Vec<String>>::new();
    for image in host.images(&name).await? {
        let Some((_, tag)) = image.rsplit_once(':') else { continue };
        let id = tag.split_once('-').map_or(tag, |(id, _)| id).to_owned();
        by_deploy.entry(id).or_default().push(image);
    }
    let ids: Vec<String> = by_deploy.keys().cloned().collect();
    for ids in ids.chunks(AT_ONCE) {
        for id in left_over(engine.cx.db.read(), service, ids).await? {
            if let Err(error) = remove_stopped(engine, service, &*host, &id).await {
                tracing::warn!("the containers of {id} stay for now: {error}");
            }
            for image in &by_deploy[&id] {
                // Docker refuses if a container still uses it, and the others can go anyway.
                match host.remove_image(image).await {
                    Err(Error::Conflict { message }) => {
                        tracing::warn!("the image {image} stays for now: {message}");
                    }
                    result => result?,
                }
            }
        }
    }
    Ok(())
}

/// Removes the containers of a version that was given up while this server was away. They would keep
/// its image for good.
async fn remove_stopped(
    engine: &Engine,
    service: &services::Model,
    host: &dyn Host,
    deploy_id: &str,
) -> Result<()> {
    let row = deploys::Entity::find_by_id(deploy_id).one(engine.cx.db.read()).await?;
    let Some(row) = row.filter(|row| row.state == DeployState::Ready && !is_stack(service)) else {
        return Ok(());
    };
    let stopped = copies::missing(host, &copies::names(&row)).await?;
    copies::remove(host, &stopped).await
}
