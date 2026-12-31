//! Moves a service that keeps data: a database, a Compose project, a one-click service, or an app
//! with volumes.
//!
//! Its data can only be in one place at a time, so it stops, all of it is copied and compared, and
//! then it starts on the new server. The volumes on the old server are only read. If anything goes
//! wrong before the end, the service starts there again, with all it had.
//!
//! Extended attributes and access lists (ACLs) of files are neither copied nor compared.
//!
//! What a crash leaves on the new server is saved as [`Left`] before it is made, so `end_old`
//! removes it.

use std::{sync::PoisonError, time::Duration};

use podnest_actions::areas::{
    app_sleep::set_asleep,
    audit::is_newest,
    deploy_times::{held, is_deploying, take_along},
    deploys::is_stopped,
    moves::{Left, left, refuse_shared, save_left},
    services::Found,
    templates::TemplateSettings,
};
use podnest_core::{ContainerSpec, Error, Extras, Mount, Result};
use podnest_db::{
    entities::{deploys, services, volumes},
    kinds::{ServiceKind, VolumeKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder,
    },
};
use tokio::{io::AsyncReadExt, sync::OwnedMutexGuard, time::timeout};
use tokio_util::sync::CancellationToken;

use super::{SPARE, at_most};
use crate::{
    Engine, backups, compose, databases, deploy,
    deploy::SERVICE,
    host::{HELPER_IMAGE, Host},
    network,
    repair::repair_server,
};

/// The other moves wait for this one.
const TIMEOUT: Duration = Duration::from_secs(12 * 60 * 60);
const FOLDER: &str = "/data";
const GB: u64 = 1024 * 1024 * 1024;

/// One line for everything in a volume: the kind, rights, owner and size of each file, where a link
/// leads, and what is in it. A program that runs makes its sockets again, so `tar` leaves them out.
const LIST: &str = r#"
set -o pipefail
{
  find . ! -type f ! -type s -exec stat -c '%F %a %u %g %N' {} + &&
  find . -type f -exec stat -c '%a %u %g %s %n' {} + &&
  find . -type f -exec sha256sum {} +
} | sort | sha256sum
"#;

struct Move<'a> {
    engine: &'a Engine,
    /// As it is on the old server.
    found: Found,
    to: &'a str,
    volumes: Vec<String>,
    /// The number of the last deploy when this began.
    number: i64,
    taken: Option<Taken<'a>>,
}

/// While this is there, no version of the app can start on the old server, and no backup or restore
/// of its files begins.
struct Taken<'a> {
    engine: &'a Engine,
    held: OwnedMutexGuard<()>,
}

impl<'a> Taken<'a> {
    async fn new(engine: &'a Engine, service: &services::Model) -> Result<Self> {
        let held = compose::lock_soon(&service.id).await?;
        let mut taken = engine.taken.lock().unwrap_or_else(PoisonError::into_inner);
        *taken = Some((service.id.clone(), service.server_id.clone()));
        Ok(Self { engine, held })
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        *self.engine.taken.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// Held for the whole move, so that nobody else starts or changes it. For an app, it is [`Taken`].
async fn hold(found: &Found) -> (Option<databases::Moving>, Option<OwnedMutexGuard<()>>) {
    let id = &found.service.id;
    match found.service.kind {
        ServiceKind::App => (None, None),
        ServiceKind::Database => (Some(databases::Moving::new(id).await), None),
        ServiceKind::Compose | ServiceKind::Template => (None, Some(compose::lock(id).await)),
    }
}

pub(super) async fn run(
    engine: &Engine,
    found: &Found,
    to: &str,
    stays_ms: i64,
    stop: &CancellationToken,
) -> Result<()> {
    let _held = deploy::until(stop, async { Ok(hold(found).await) }).await?;
    let found = Found::find_active(engine.cx.db.read(), &found.service.id).await?;
    let from = found.service.server_id.clone();
    if from == to {
        return Ok(());
    }
    let number = last_number(engine.cx.db.read(), &found).await?;
    let mut this = Move { engine, found, to, volumes: Vec::new(), number, taken: None };
    let slow = |_| Error::conflict("Moving it took more than 12 hours.");
    this.check().await?;
    // It still runs, so nothing is lost if this fails.
    let prepare = async { timeout(TIMEOUT, this.prepare()).await.map_err(slow)? };
    let prepared = deploy::until(stop, prepare).await;
    if let Err(error) = prepared {
        this.end_failed().await;
        return Err(explain(error, "It stays where it was, and kept running."));
    }
    let moved = async {
        if this.is_app() {
            this.taken = Some(Taken::new(engine, &this.found.service).await?);
        }
        let moved = async {
            this.check_no_deploy(engine.cx.db.read()).await?;
            this.check_not_restoring().await?;
            this.check_not_shared().await?;
            this.take_down().await?;
            this.copy_all().await?;
            this.check_nothing_started().await?;
            this.start().await
        };
        timeout(TIMEOUT, moved).await.map_err(slow)?
    };
    let moved = match deploy::until(stop, moved).await {
        Ok(()) => this.save(stays_ms).await,
        Err(error) => Err(error),
    };
    if let Err(error) = moved {
        // It can be there although saving it failed, if the database could not answer any more.
        let is_there = this.end_failed().await;
        // The repair needs the lock.
        this.taken = None;
        match is_there {
            Some(true) => return super::apply_routes(engine, &[to, &from]).await,
            Some(false) => this.bring_back().await,
            // It must never run on both. The repair starts it where it belongs, within a minute.
            None => return Err(error),
        }
        return Err(explain(error, "It is on its old server again, with all its data."));
    }
    super::apply_routes(engine, &[to, &from]).await
}

fn explain(error: Error, end: &str) -> Error {
    match error {
        error @ Error::Internal(_) => error,
        error => {
            let reason = error.public_message();
            Error::conflict(format!("{}. {end}", reason.trim_end_matches('.')))
        }
    }
}

impl Move<'_> {
    fn id(&self) -> &str {
        &self.found.service.id
    }

    fn is_app(&self) -> bool {
        self.found.service.kind == ServiceKind::App
    }

    /// The live version, if it has to run.
    async fn live(&self) -> Result<Option<deploys::Model>> {
        let db = self.engine.cx.db.read();
        match &self.found.service.live_deploy_id {
            Some(live) if !is_stopped(db, self.id()).await? => {
                Ok(Some(deploy::find(self.engine, live).await?))
            }
            _ => Ok(None),
        }
    }

    fn there(&self) -> Found {
        let mut found = self.found.clone();
        found.service.server_id = self.to.to_owned();
        found
    }

    /// What must be true before anything is touched, on either server.
    async fn check(&self) -> Result<()> {
        let (engine, service) = (self.engine, &self.found.service);
        if service.kind == ServiceKind::Template && TemplateSettings::of(service)?.update.is_some()
        {
            return Err(Error::conflict("Its last update is not finished. Wait until it is."));
        }
        self.check_no_deploy(engine.cx.db.read()).await?;
        self.check_not_restoring().await?;
        refuse_shared(engine.cx.db.read(), self.id()).await?;
        // Normally that is an old copy. But if the database is one, the newest data may be there.
        let there = engine.host(self.to).await?.volumes(&service.environment_id).await?;
        let mine = volumes_of(engine, self.id()).await?;
        if mine.iter().any(|volume| there.contains(volume)) && !is_newest(&engine.cx).await? {
            return Err(Error::conflict(
                "The new server has data of it already, and Podnest was off for a while or was \
                 restored, so it does not know which data is newer. Try it again in a day, or \
                 remove that data yourself.",
            ));
        }
        Ok(())
    }

    async fn check_no_deploy(&self, db: &impl ConnectionTrait) -> Result<()> {
        if is_deploying(db, self.id()).await? {
            return Err(Error::conflict(
                "Wait until the running deploy is over. Then move it again.",
            ));
        }
        Ok(())
    }

    /// The files may be half restored, also while nobody holds the lock: between the two parts of a
    /// restore, and after a crash in it. A database has a lock of its own, for the whole restore.
    async fn check_not_restoring(&self) -> Result<()> {
        let is_database = self.found.service.kind == ServiceKind::Database;
        if !is_database && backups::is_restoring(self.engine.cx.db.read(), self.id()).await? {
            return Err(Error::conflict("Its files are being restored. Move it after that."));
        }
        Ok(())
    }

    /// Everything that can be done while it still runs.
    async fn prepare(&mut self) -> Result<()> {
        let engine = self.engine;
        let here = engine.host(&self.found.service.server_id).await?;
        let there = engine.host(self.to).await?;
        self.remember().await?;
        // What an earlier move left there is older than what runs here.
        remove_all(engine, &*there, &self.found).await?;

        let environment = &self.found.service.environment_id;
        let on_disk = here.volumes(environment).await?;
        self.volumes = volumes_of(engine, self.id()).await?;
        // A project may have volumes that no version has made yet.
        self.volumes.retain(|volume| on_disk.contains(volume));
        if self.found.service.kind == ServiceKind::Database && self.volumes.is_empty() {
            return Err(Error::conflict("The data of this database is missing on its server."));
        }

        for host in [&here, &there] {
            host.pull_image(HELPER_IMAGE).await?;
        }
        let mut bytes = 0;
        for volume in &self.volumes {
            let helper = self.helper(&*here, volume, true).await?;
            let size = read(&*here, &helper, "du -sk . | cut -f1").await;
            here.remove(&helper).await?;
            bytes += size?.trim().parse::<u64>().map_err(anyhow::Error::from)? * 1024;
        }
        let free = there.disk().await?.free_bytes;
        if free < bytes + SPARE {
            let gb = |bytes: u64| bytes as f64 / GB as f64;
            return Err(Error::conflict(format!(
                "The new server has {:.1} GB free, and this needs {:.1} GB.",
                gb(free),
                gb(bytes + SPARE)
            )));
        }

        network::ensure(&engine.cx.db, &*there, environment).await?;
        if self.found.service.kind == ServiceKind::Database {
            databases::on(engine, self.to).await?.download(self.id()).await?;
        } else if let Some(live) = &self.found.service.live_deploy_id {
            let version = deploy::find(engine, live).await?;
            let images = if self.is_app() {
                let gone = || {
                    Error::conflict("This version has no image any more. Deploy it again first.")
                };
                vec![version.image.clone().ok_or_else(gone)?]
            } else {
                compose::images(engine, &*here, &self.found, &version).await?
            };
            for image in images {
                let room = there.disk().await?.free_bytes.saturating_sub(bytes + SPARE);
                let file = at_most(room, here.save_image(&image).await?);
                there.load_image(file).await?;
            }
        }
        Ok(())
    }

    /// Saves that the new server may hold a part of it.
    async fn remember(&self) -> Result<()> {
        let tx = self.engine.cx.db.begin_write().await?;
        let mut all = left(&*tx, self.id()).await?;
        all.retain(|left| left.server_id != self.to);
        all.push(Left { server_id: self.to.to_owned(), data: true, ..Left::default() });
        save_left(&tx, self.id(), &all).await?;
        tx.commit().await
    }

    /// Its containers go, so that nothing can start them again. The volumes stay.
    async fn take_down(&self) -> Result<()> {
        if self.found.service.kind == ServiceKind::Database {
            let server = &self.found.service.server_id;
            databases::on(self.engine, server).await?.take_down(self.id()).await
        } else if self.is_app() {
            let host = self.engine.host(&self.found.service.server_id).await?;
            for state in host.list().await? {
                if state.labels.get(SERVICE).is_some_and(|id| id == self.id()) {
                    if state.running {
                        deploy::stop_container(self.engine, &*host, &state).await?;
                    }
                    host.remove(&state.id).await?;
                }
            }
            Ok(())
        } else {
            compose::stop(self.engine, self.id()).await
        }
    }

    /// Something that started at the last moment could have written what is not in the copy.
    async fn check_nothing_started(&self) -> Result<()> {
        let host = self.engine.host(&self.found.service.server_id).await?;
        let all = host.list().await?;
        if all.iter().any(|state| state.labels.get(SERVICE).is_some_and(|id| id == self.id())) {
            return Err(Error::conflict("It was started again meanwhile. Move it again."));
        }
        self.check_not_shared().await
    }

    /// An app that got the folder of a database keeps it until it is deployed or started again,
    /// whatever the database of Podnest says. It would go on writing into the old copy.
    async fn check_not_shared(&self) -> Result<()> {
        let host = self.engine.host(&self.found.service.server_id).await?;
        for volume in &self.volumes {
            let users = host.users_of(volume).await?;
            if users.iter().any(|(_, service)| service.as_deref() != Some(self.id())) {
                return Err(Error::conflict(
                    "Another app still has its data open. Take the folder away from that app, and \
                     restart it.",
                ));
            }
        }
        Ok(())
    }

    async fn copy_all(&self) -> Result<()> {
        let here = self.engine.host(&self.found.service.server_id).await?;
        let there = self.engine.host(self.to).await?;
        for volume in &self.volumes {
            let old = self.helper(&*here, volume, true).await?;
            let new = self.helper(&*there, volume, false).await?;
            let result = copy(&*here, &old, &*there, &new).await;
            for (host, helper) in [(&here, &old), (&there, &new)] {
                host.remove(helper).await?;
            }
            result?;
        }
        Ok(())
    }

    /// A container that only has the volume, which is made if it is missing.
    async fn helper(&self, host: &dyn Host, volume: &str, read_only: bool) -> Result<String> {
        let helper = ContainerSpec {
            name: format!("move-{volume}"),
            image: HELPER_IMAGE.into(),
            command: Some(["sleep", "infinity"].map(String::from).into()),
            environment_id: self.found.service.environment_id.clone(),
            mounts: vec![Mount { source: volume.to_owned(), target: FOLDER.into(), read_only }],
            memory_mb: 256,
            labels: [(SERVICE.to_owned(), self.id().to_owned())].into(),
            extras: Extras { init: true, working_dir: Some(FOLDER.into()), ..Default::default() },
            ..Default::default()
        };
        network::ensure(&self.engine.cx.db, host, &helper.environment_id).await?;
        // Left behind if engine was killed.
        host.remove(&helper.name).await?;
        host.start(&helper).await?;
        Ok(helper.name)
    }

    /// Returns when it works on the new server.
    async fn start(&self) -> Result<()> {
        if self.found.service.kind == ServiceKind::Database {
            databases::on(self.engine, self.to).await?.apply_held(self.id()).await
        } else if self.is_app() {
            let Some(live) = self.live().await? else { return Ok(()) };
            let Some(Taken { held, .. }) = &self.taken else {
                return Err(anyhow::anyhow!("nothing keeps others away from this app").into());
            };
            deploy::start(self.engine, &self.there(), &live, held).await?;
            let there = self.engine.host(self.to).await?;
            deploy::check::check_wanted(self.engine, &*there, &live).await
        } else {
            compose::start(self.engine, &self.there()).await
        }
    }

    async fn save(&self, stays_ms: i64) -> Result<()> {
        self.check_nothing_started().await?;
        let from = &self.found.service.server_id;
        let tx = self.engine.cx.db.begin_write().await?;
        let service = Found::find_active(&*tx, self.id()).await?.service;
        if service.server_id != *from {
            return Err(Error::conflict("It moved to another server meanwhile."));
        }
        if self.is_app() {
            self.check_no_deploy(&*tx).await?;
            if last_number(&*tx, &self.found).await? != self.number
                || service.live_deploy_id != self.found.service.live_deploy_id
            {
                return Err(Error::conflict("It was deployed again meanwhile. Move it again."));
            }
            // Only the image of the live version came along.
            let earlier = deploys::Entity::find()
                .filter(deploys::Column::ServiceId.eq(self.id()))
                .filter(deploys::Column::Image.is_not_null());
            for row in earlier.all(&*tx).await? {
                if service.live_deploy_id.as_ref() != Some(&row.id) {
                    let mut row = row.into_active_model();
                    row.image = Set(None);
                    row.update(&*tx).await?;
                }
            }
        }
        let mut all = left(&*tx, self.id()).await?;
        all.retain(|left| left.server_id != self.to);
        all.push(Left {
            server_id: from.clone(),
            until_ms: self.engine.cx.clock.now_ms() + stays_ms,
            data: true,
            ..Left::default()
        });
        save_left(&tx, self.id(), &all).await?;
        let mut change = service.into_active_model();
        change.server_id = Set(self.to.to_owned());
        change.update(&*tx).await?;
        // It was started there.
        set_asleep(&tx, self.id(), false).await?;
        take_along(&tx, self.id(), self.to).await?;
        tx.commit().await
    }

    /// Returns whether it is on the new server after all, if anybody knows. What is not cleaned up
    /// here, `end_old` removes later.
    async fn end_failed(&self) -> Option<bool> {
        let result = async {
            let here = self.engine.host(&self.found.service.server_id).await?;
            for volume in &self.volumes {
                here.remove(&format!("move-{volume}")).await?;
            }
            Ok::<_, Error>(())
        };
        if let Err(error) = result.await {
            tracing::warn!("a helper of the move of {} is still there: {error}", self.id());
        }
        if let Err(error) = clean_up(self.engine, self.id(), self.to).await {
            tracing::warn!("{} is not cleaned up on {} yet: {error}", self.id(), self.to);
        }
        super::is_on(self.engine, self.id(), self.to).await.ok()
    }

    /// If this fails, the repair does it within a minute.
    async fn bring_back(&self) {
        if self.found.service.kind == ServiceKind::Database {
            let server = &self.found.service.server_id;
            let back =
                async { databases::on(self.engine, server).await?.apply_held(self.id()).await };
            if let Err(error) = back.await {
                tracing::error!("{} does not run on its old server yet: {error}", self.id());
            }
        } else if self.is_app() {
            let server = &self.found.service.server_id;
            if let Err(error) = repair_server(self.engine, server).await {
                tracing::error!("{} does not run on its old server yet: {error}", self.id());
            }
        } else {
            compose::bring_back(self.engine, self.id()).await;
        }
    }
}

/// Removes what a failed move left on a server, and returns `false`. If the service is there now, or
/// nobody knows, it removes nothing.
#[doc(hidden)]
pub async fn clean_up(engine: &Engine, service_id: &str, to: &str) -> Result<bool> {
    if super::is_on(engine, service_id, to).await? {
        return Ok(true);
    }
    let found = Found::find(engine.cx.db.read(), service_id).await?;
    remove_all(engine, &*engine.host(to).await?, &found).await?;
    super::forget(engine, service_id, to).await?;
    Ok(false)
}

/// Fails if the new volume does not hold exactly what the old one does.
async fn copy(here: &dyn Host, old: &str, there: &dyn Host, new: &str) -> Result<()> {
    let tar = |flags: &str| ["tar", flags, "-f", "-", "-C", FOLDER].map(String::from).to_vec();
    let pack = [tar("-c"), vec![".".to_owned()]].concat();
    let files = here.exec_stream(old, &pack, None).await?;
    let room = there.disk().await?.free_bytes.saturating_sub(SPARE);
    let files = at_most(room, files);
    let mut done = there.exec_stream(new, &tar("-xp"), Some(files)).await?;
    tokio::io::copy(&mut done, &mut tokio::io::sink()).await.map_err(broken)?;
    read(there, new, "sync").await?;
    let (before, after) = tokio::try_join!(read(here, old, LIST), read(there, new, LIST))?;
    if before != after {
        return Err(Error::conflict("The copy of its data is not the same as the original."));
    }
    Ok(())
}

async fn read(host: &dyn Host, helper: &str, script: &str) -> Result<String> {
    let command = ["sh", "-c", script].map(String::from);
    let output = host.exec_stream(helper, &command, None).await?;
    let mut text = String::new();
    // A server that is not ours could write without an end.
    output.take(1024).read_to_string(&mut text).await.map_err(broken)?;
    Ok(text)
}

fn broken(error: std::io::Error) -> Error {
    Error::conflict(format!("Its data could not be copied: {error}"))
}

/// Without one that waits for the end of a quiet time, which has nothing on any server yet.
async fn last_number(db: &impl ConnectionTrait, found: &Found) -> Result<i64> {
    let held = held(db, &found.service.id).await?.map(|held| held.deploy_id);
    let last = deploys::Entity::find()
        .filter(deploys::Column::Id.ne(held.unwrap_or_default()))
        .filter(deploys::Column::ServiceId.eq(&found.service.id))
        .order_by_desc(deploys::Column::Number)
        .one(db)
        .await?;
    Ok(last.map_or(0, |row| row.number))
}

async fn volumes_of(engine: &Engine, service_id: &str) -> Result<Vec<String>> {
    let rows = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(service_id))
        .filter(volumes::Column::Kind.is_in([VolumeKind::Volume, VolumeKind::File]))
        .all(engine.cx.db.read())
        .await?;
    Ok(rows.into_iter().map(|row| row.id).collect())
}

/// Removes a service from a server where it is not any more, **with its data**.
pub(super) async fn remove_all(engine: &Engine, host: &dyn Host, found: &Found) -> Result<()> {
    let id = &found.service.id;
    for state in host.list().await? {
        if state.labels.get(SERVICE) == Some(id) {
            host.remove(&state.id).await?;
        }
    }
    let there = host.volumes(&found.service.environment_id).await?;
    for volume in volumes_of(engine, id).await?.iter().filter(|volume| there.contains(volume)) {
        host.remove_volume(volume).await?;
    }
    for image in host.images(&format!("podnest-app/{id}")).await? {
        host.remove_image(&image).await?;
    }
    Ok(())
}
