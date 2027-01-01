//! Moves an app to another server: copies its image there, starts it, checks that it answers, and
//! only then sends visitors to it. Until that moment nothing changes for them. What keeps data has
//! to stop for it, see [`data`].
//!
//! The old server goes on serving the app for a while, because an address needs time to lead
//! somewhere else. That version stays as it is, also when the app is deployed again.

pub mod data;

use std::{io, sync::PoisonError, time::Duration};

use futures_util::StreamExt;
use podnest_actions::areas::{
    app_sleep::set_asleep,
    audit::is_newest,
    deploy_times::{is_deploying, take_along},
    deploys::{is_stopped, open_env},
    moves::{HANDLER, Left, all_left, has_volumes, is_moving, left, needed, save_left},
    servers::OFFLINE,
    services::Found,
};
use podnest_core::{ContainerSpec, Error, Extras, Result, new_id};
use podnest_db::{
    entities::{deploys, servers, service_servers, services, volumes},
    kinds::{DeployState, ServiceKind},
    queue::{self, Job, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use tokio::time::timeout;
use tokio_util::{
    io::{ReaderStream, StreamReader},
    sync::CancellationToken,
};

use crate::{
    Engine,
    deploy::{self, copies},
    host::{BoxRead, ContainerState, HELPER_IMAGE, Host},
    network,
    repair::repair_server,
    servers::processor::check_same,
    work::{Every, Handler},
};

const HOUR_MS: i64 = 60 * 60 * 1000;
/// The clean-up and the repair also hold the lock, but only for a moment.
const TURN: Duration = Duration::from_secs(5);
const AGAIN_MS: i64 = 60 * 1000;
/// What must stay free on the new server.
const SPARE: u64 = 2 * 1024 * 1024 * 1024;
/// The other moves wait for this one.
const COPY_TIMEOUT: Duration = Duration::from_secs(60 * 60);

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: HANDLER,
        run: |engine, job, stop| Box::pin(async move { run(&engine, &job, &stop).await }),
    }
}

inventory::submit! {
    Every { name: "moves.end", seconds: 60, run: |engine| Box::pin(async move { end_old(&engine).await }) }
}

async fn run(engine: &Engine, job: &Job, stop: &CancellationToken) -> Result<()> {
    let text = |name: &str| job.payload[name].as_str().unwrap_or_default().to_owned();
    let (service_id, to) = (text("service_id"), text("server_id"));
    let stays_ms = job.payload["old_server_hours"].as_i64().unwrap_or_default() * HOUR_MS;
    // Another move can take hours. This one must not keep a place in the queue meanwhile.
    let Ok(_moving) = timeout(TURN, engine.moving.write()).await else {
        return if stop.is_cancelled() { Ok(()) } else { put_back(engine, job).await };
    };
    let found = Found::find_active(engine.cx.db.read(), &service_id).await?;
    let from = found.service.server_id.clone();
    // After a crash at the very end.
    if from == to {
        return apply_routes(engine, &[&to]).await;
    }
    // One that was asked for before an update, which has left out moves. What has begun goes on to
    // its end, so that nothing stays half done.
    if job.tries <= 1 {
        let needed = needed(engine.cx.db.read(), &found.service, &to).await?;
        engine.cx.features.check(&needed)?;
    }
    check_processor(engine, &found, &to).await?;
    check_two_machines(engine, &found, &to).await?;
    let has_data = has_volumes(engine.cx.db.read(), &service_id).await?;
    if found.service.kind != ServiceKind::App || has_data {
        return data::run(engine, &found, &to, stays_ms, stop).await;
    }
    let Some(live) = found.service.live_deploy_id.clone() else {
        return save(engine, &found, None, &to, 0).await;
    };
    let row = deploy::find(engine, &live).await?;
    let hidden = deploy::values(&open_env(&engine.cx, &row)?);
    let log = deploy::log::Writer::start(engine, &live, &hidden).await?;
    let name = |id: String| async move {
        let server = servers::Entity::find_by_id(&id).one(engine.cx.db.read()).await;
        server.ok().flatten().map_or(id, |server| server.name)
    };
    let (old, new) = (name(from.clone()).await, name(to.clone()).await);
    log.say(&format!("Moving this version from {old} to {new}")).await;
    let result = deploy::until(stop, copy(engine, &found, &row, &to, &log)).await;
    let result = match result {
        Ok(()) => save(engine, &found, Some(&row), &to, stays_ms).await,
        Err(error) => Err(error),
    };
    let result = match result {
        Ok(()) => {
            log.say(&format!("It is live on {new}")).await;
            Ok(())
        }
        Err(error) => {
            let reason = log.hide_in_reason(&error.public_message());
            log.say_hidden(&format!("It stays on {}: {reason}", log.hide(&old))).await;
            if let Err(error) = clean_up(engine, &row, &to).await {
                tracing::warn!("{live} was not cleaned up on {to}: {error}");
            }
            Err(if matches!(error, Error::Internal(_)) { error } else { Error::conflict(reason) })
        }
    };
    log.finish().await;
    result
}

/// Tries it again in a minute. The group of the service stays the same, so nothing overtakes it.
async fn put_back(engine: &Engine, job: &Job) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let again = NewJob {
        kind: job.kind,
        payload: job.payload.clone(),
        server_id: job.server_id.clone(),
        group_key: job.group_key.clone(),
        run_at_ms: engine.cx.clock.now_ms() + AGAIN_MS,
    };
    queue::enqueue(&tx, again).await?;
    tx.commit().await
}

/// Before anything stops or is copied. The files of a database are not made for another kind of
/// processor either: the order of its indexes can differ.
async fn check_processor(engine: &Engine, found: &Found, to: &str) -> Result<()> {
    let what = match found.service.kind {
        ServiceKind::Database => {
            "Make a new database there instead, and restore a backup of this one into it."
        }
        // Nothing that is made for a processor comes along.
        _ if found.service.live_deploy_id.is_none() => return Ok(()),
        _ => "What runs here would not start there.",
    };
    let (here, there) = (engine.host(&found.service.server_id).await?, engine.host(to).await?);
    check_same(&*here, &*there, what).await
}

/// One machine can be added twice, under two addresses. Then both have the same containers and
/// volumes, and cleaning up on one would remove what runs on the other. Its ID in Docker does not
/// tell, because copied machines share it.
async fn check_two_machines(engine: &Engine, found: &Found, to: &str) -> Result<()> {
    let here = engine.host(&found.service.server_id).await?;
    let there = engine.host(to).await?;
    let mark = ContainerSpec {
        name: new_id("which").replace('_', "-").to_lowercase(),
        image: HELPER_IMAGE.into(),
        command: Some(["sleep", "600"].map(String::from).into()),
        environment_id: found.service.environment_id.clone(),
        memory_mb: 32,
        // So that it goes with the service, if engine stops before it is removed.
        labels: [(deploy::SERVICE.to_owned(), found.service.id.clone())].into(),
        extras: Extras { init: true, ..Extras::default() },
        ..ContainerSpec::default()
    };
    here.pull_image(HELPER_IMAGE).await?;
    network::ensure(&engine.cx.db, &*here, &mark.environment_id).await?;
    for old in here.list().await? {
        let mine = old.labels.get(deploy::SERVICE) == Some(&found.service.id);
        if mine && old.name.starts_with("which-") {
            here.remove(&old.id).await?;
        }
    }
    let seen = match here.start(&mark).await {
        Ok(_) => there.state(&mark.name).await,
        Err(error) => Err(error),
    };
    here.remove(&mark.name).await?;
    if seen?.is_some() {
        return Err(Error::conflict("Both servers are the same machine, added twice."));
    }
    Ok(())
}

/// Whether the service is on that server now. After an error while saving, it can be, although
/// nobody was told. Asked in line with other changes, so that one that is just ending is seen.
async fn is_on(engine: &Engine, service_id: &str, server_id: &str) -> Result<bool> {
    let tx = engine.cx.db.begin_write().await?;
    let service = services::Entity::find_by_id(service_id).one(&*tx).await?;
    Ok(service.is_some_and(|service| service.server_id == server_id))
}

/// Makes the live version run and answer on the other server.
async fn copy(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    to: &str,
    log: &deploy::log::Writer,
) -> Result<()> {
    let there = engine.host(to).await?;
    if !knows(engine, row, to).await? {
        let gone = || Error::conflict("This version has no image any more. Deploy it again first.");
        let image = row.image.as_deref().ok_or_else(gone)?;
        log.say("Copying the image").await;
        let disk = there.disk().await?;
        disk.check_room_for_build()?;
        let here = engine.host(&found.service.server_id).await?;
        let copy = async {
            let room = disk.free_bytes.saturating_sub(SPARE);
            there.load_image(at_most(room, here.save_image(image).await?)).await
        };
        let slow = |_| Error::conflict("Copying the image took more than an hour.");
        timeout(COPY_TIMEOUT, copy).await.map_err(slow)??;
    }
    if is_stopped(engine.cx.db.read(), &found.service.id).await? {
        log.say("The app is stopped, so it is not tried there").await;
        return Ok(());
    }
    // After a move back, it may still run there and have visitors.
    let missing = copies::missing(&*there, &copies::wanted(engine, row).await?).await?;
    if !missing.is_empty() {
        log.say("Starting it there").await;
        let mut found = found.clone();
        found.service.server_id = to.to_owned();
        let held = crate::compose::lock_soon(&row.service_id).await?;
        deploy::start_these(engine, &found, row, &missing, &held).await?;
    }
    log.say("Waiting for its first answer").await;
    deploy::check::check_wanted(engine, &*there, row).await
}

/// Fails while the data of this app is copied away from its server.
pub(crate) fn check_not_taken(engine: &Engine, service: &services::Model) -> Result<()> {
    let taken = engine.taken.lock().unwrap_or_else(PoisonError::into_inner);
    match &*taken {
        Some((id, server)) if *id == service.id && *server == service.server_id => {
            Err(Error::conflict("It is moving to another server. Try it again after that."))
        }
        _ => Ok(()),
    }
}

/// Fails after so many bytes. The other server may belong to a team, and could send without an end.
fn at_most(bytes: u64, from: BoxRead) -> BoxRead {
    let mut left = bytes;
    let parts = ReaderStream::new(from).map(move |part| {
        let part = part?;
        left = left
            .checked_sub(part.len() as u64)
            .ok_or_else(|| io::Error::other("the other server sent more than there is room for"))?;
        Ok::<_, io::Error>(part)
    });
    Box::pin(StreamReader::new(Box::pin(parts)))
}

/// Whether the app was on that server a short while ago, with this version.
async fn knows(engine: &Engine, row: &deploys::Model, server_id: &str) -> Result<bool> {
    let left = left(engine.cx.db.read(), &row.service_id).await?;
    Ok(left.iter().any(|left| {
        left.server_id == server_id && (left.deploy_id == row.id || left.earlier.contains(&row.id))
    }))
}

/// Changes the server, if nothing else happened to the app meanwhile.
async fn save(
    engine: &Engine,
    before: &Found,
    live: Option<&deploys::Model>,
    to: &str,
    stays_ms: i64,
) -> Result<()> {
    let from = before.service.server_id.clone();
    let tx = engine.cx.db.begin_write().await?;
    let service = Found::find_active(&*tx, &before.service.id).await?.service;
    let of_service = || deploys::Entity::find().filter(deploys::Column::ServiceId.eq(&service.id));
    if is_deploying(&*tx, &service.id).await?
        || service.live_deploy_id != before.service.live_deploy_id
        || service.server_id != from
    {
        return Err(Error::conflict("It was deployed again meanwhile. Move it again."));
    }
    let volumes = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(&service.id));
    if volumes.one(&*tx).await?.is_some() {
        return Err(Error::conflict("It got a volume meanwhile. Move it again."));
    }

    let mut all = left(&*tx, &service.id).await?;
    // Their images are on a server that the app left before.
    let elsewhere: Vec<String> = all.iter().flat_map(|left| left.earlier.clone()).collect();
    let earlier = of_service()
        .filter(deploys::Column::State.eq(DeployState::Ready))
        .filter(deploys::Column::Image.is_not_null())
        .all(&*tx)
        .await?
        .into_iter()
        .map(|row| row.id)
        .filter(|id| live.is_none_or(|live| live.id != *id) && !elsewhere.contains(id))
        .collect();
    let back = all.iter().position(|left| left.server_id == to).map(|at| all.remove(at));
    all.push(Left {
        server_id: from.clone(),
        deploy_id: live.map(|live| live.id.clone()).unwrap_or_default(),
        until_ms: engine.cx.clock.now_ms() + stays_ms,
        earlier,
        data: false,
    });
    save_left(&tx, &service.id, &all).await?;
    let mut change = service.into_active_model();
    change.server_id = Set(to.to_owned());
    let service = change.update(&*tx).await?;
    // It was started there.
    set_asleep(&tx, &service.id, false).await?;
    take_along(&tx, &service.id, to).await?;
    if let Some(back) = back
        && live.is_some_and(|live| live.id != back.deploy_id)
    {
        deploy::sleep_later(engine, &tx, &service, &back.deploy_id, deploy::GRACE_MS).await?;
    }
    tx.commit().await?;
    apply_routes(engine, &[to, &from]).await
}

/// The choice is saved, so repair finishes this within a minute if it fails.
async fn apply_routes(engine: &Engine, servers: &[&str]) -> Result<()> {
    for server in servers {
        if let Err(error) = engine.apply_routes(server).await {
            tracing::error!("the Caddy of {server} does not know a moved app yet: {error}");
        }
    }
    Ok(())
}

/// Removes what a failed move left on the new server.
async fn clean_up(engine: &Engine, row: &deploys::Model, to: &str) -> Result<()> {
    if is_on(engine, &row.service_id, to).await? || knows(engine, row, to).await? {
        return Ok(());
    }
    remove(&*engine.host(to).await?, row).await
}

async fn remove(host: &dyn Host, row: &deploys::Model) -> Result<()> {
    copies::remove(host, &copies::names(row)).await?;
    host.remove_image(&deploy::image_name(row)).await
}

/// After an app stopped or started, its old servers do the same. What fails here is done by a later
/// repair.
pub(crate) async fn follow(engine: &Engine, service_id: &str) -> Result<()> {
    let db = engine.cx.db.read();
    for left in left(db, service_id).await?.into_iter().filter(|left| !left.data) {
        let server = servers::Entity::find_by_id(&left.server_id).one(db).await?;
        // One that is gone would keep a person waiting.
        if server.is_none_or(|server| server.status == OFFLINE) {
            continue;
        }
        if let Err(error) = repair_server(engine, &left.server_id).await {
            tracing::warn!("{service_id} did not follow on {} yet: {error}", left.server_id);
        }
    }
    Ok(())
}

/// Removes the apps from the servers that they left a while ago.
pub async fn end_old(engine: &Engine) -> Result<()> {
    // A move can take minutes. The next look is soon enough.
    let Ok(_moving) = engine.moving.try_write() else { return Ok(()) };
    let now = engine.cx.clock.now_ms();
    for (service_id, old) in all_left(engine.cx.db.read()).await? {
        if old.until_ms > now {
            continue;
        }
        // The others still need their turn.
        if let Err(error) = end(engine, &service_id, &old).await {
            tracing::warn!("{service_id} is not removed from {} yet: {error}", old.server_id);
        }
    }
    Ok(())
}

async fn end(engine: &Engine, service_id: &str, old: &Left) -> Result<()> {
    let db = &engine.cx.db;
    let server = servers::Entity::find_by_id(&old.server_id).one(db.read()).await?;
    if server.as_ref().is_some_and(|server| server.status == OFFLINE) {
        return Ok(());
    }
    if old.data {
        // Its time is over in an older copy of the database too, where this may be the only data.
        if !is_newest(&engine.cx).await? {
            return Ok(());
        }
        return end_data(engine, service_id, old, server.is_some()).await;
    }
    // After a move back, some of these versions are also where the app is now.
    let service = services::Entity::find_by_id(service_id).one(db.read()).await?;
    let kept = match service.filter(|service| service.server_id != old.server_id) {
        Some(service) => {
            let host = engine.host(&service.server_id).await?;
            host.images(&format!("podnest-app/{service_id}")).await?
        }
        None => Vec::new(),
    };
    // First the rows, so that no visitor is sent to a container that is about to go, and nobody can
    // go back to a version whose image is gone.
    let tx = db.begin_write().await?;
    let mut all = left(&*tx, service_id).await?;
    let Some(one) = all.iter_mut().find(|left| left.server_id == old.server_id) else {
        return Ok(());
    };
    one.until_ms = 0;
    save_left(&tx, service_id, &all).await?;
    let rows = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(service_id));
    let mine = |row: &deploys::Model| row.id == old.deploy_id || old.earlier.contains(&row.id);
    let rows: Vec<_> = rows.all(&*tx).await?.into_iter().filter(mine).collect();
    let lost = |row: &&deploys::Model| {
        old.earlier.contains(&row.id) && !kept.contains(&deploy::image_name(row))
    };
    for row in rows.iter().filter(lost) {
        let mut row = row.clone().into_active_model();
        row.image = Set(None);
        row.update(&*tx).await?;
    }
    tx.commit().await?;

    if server.is_some() {
        engine.apply_routes(&old.server_id).await?;
        let host = engine.host(&old.server_id).await?;
        for row in &rows {
            remove(&*host, row).await?;
        }
    }
    forget(engine, service_id, &old.server_id).await
}

/// Removes the copy of the data. Never where the service is now.
async fn end_data(engine: &Engine, service_id: &str, old: &Left, is_there: bool) -> Result<()> {
    let found = Found::find(engine.cx.db.read(), service_id).await?;
    if is_there && found.service.server_id != old.server_id {
        data::remove_all(engine, &*engine.host(&old.server_id).await?, &found).await?;
    }
    forget(engine, service_id, &old.server_id).await
}

async fn forget(engine: &Engine, service_id: &str, server_id: &str) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let mut all = left(&*tx, service_id).await?;
    all.retain(|left| left.server_id != server_id);
    save_left(&tx, service_id, &all).await?;
    tx.commit().await
}

/// The apps that a server still serves although they moved away, by service.
pub(crate) async fn still_on(engine: &Engine, server_id: &str) -> Result<Vec<(String, String)>> {
    let now = engine.cx.clock.now_ms();
    let all = all_left(engine.cx.db.read()).await?;
    Ok(all
        .into_iter()
        .filter(|(_, left)| !left.data && left.server_id == server_id && left.until_ms > now)
        .map(|(service_id, left)| (service_id, left.deploy_id))
        .collect())
}

/// Removes a container that runs on a server where its app is not any more, such as after a move
/// that was interrupted too often. Returns whether it did.
pub(crate) async fn remove_lost(
    engine: &Engine,
    host: &dyn Host,
    server_id: &str,
    row: &deploys::Model,
    state: &ContainerState,
) -> Result<bool> {
    // While one is moving, the answers below can come from before and after it. The next repair is
    // soon enough.
    let Ok(_moving) = engine.moving.try_read() else { return Ok(false) };
    let db = engine.cx.db.read();
    let service = services::Entity::find_by_id(&row.service_id).one(db).await?;
    let here = service.is_none_or(|service| service.server_id == server_id);
    if here || is_moving(db, &row.service_id).await? {
        return Ok(false);
    }
    // An app can also run on several servers.
    let copies = service_servers::Entity::find()
        .filter(service_servers::Column::ServiceId.eq(&row.service_id))
        .filter(service_servers::Column::ServerId.eq(server_id));
    if copies.one(db).await?.is_some() {
        return Ok(false);
    }
    // It may have moved after the list of the live ones was made.
    let off = Found::find_active(db, &row.service_id).await.is_err()
        || is_stopped(db, &row.service_id).await?;
    let stays = still_on(engine, server_id).await?;
    if !off && stays.iter().any(|(_, deploy_id)| *deploy_id == row.id) {
        return Ok(false);
    }
    host.remove(&state.id).await?;
    copies::remove(host, &copies::names(row)).await?;
    if !knows(engine, row, server_id).await? {
        host.remove_image(&deploy::image_name(row)).await?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;

    #[tokio::test]
    async fn a_server_cannot_send_without_an_end() {
        let read = async |most: u64| {
            let mut text = String::new();
            at_most(most, Box::pin(&b"12345"[..])).read_to_string(&mut text).await.map(|_| text)
        };
        assert_eq!(read(5).await.unwrap(), "12345");
        assert!(read(4).await.is_err());
        assert!(
            at_most(1 << 20, Box::pin(tokio::io::repeat(0)))
                .read_to_end(&mut Vec::new())
                .await
                .is_err()
        );
    }
}
