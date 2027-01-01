//! Backups of an app, a Compose project or a one-click service: the files of all its volumes.
//!
//! It stops while they are copied, because a file that changes halfway is worth nothing.
//! That is also what makes the copy of a database in a project a good one.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

use podnest_actions::areas::{
    backups::volumes_of,
    compose::APPLY,
    deploys::{self, POWER, switch_group},
};
use podnest_core::{ContainerCommand, ContainerSpec, Error, Extras, Mount, OrInternal, Result};
use podnest_db::{
    WriteTx,
    entities::{backups, services, volumes},
    kinds::{JobKind, ServiceKind},
    queue::{self, NewJob},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    values::Json,
};
use podnest_integrations::backup_stores::BackupStore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    time::timeout,
};
use tokio_util::io::InspectReader;

use super::{
    Backups, BoxRead,
    feed::{Fed, feed},
    make::PATIENCE,
    packed,
};
use crate::{
    Engine, commands,
    compose::{self, COMPOSE},
    deploy::{self, DEPLOY, SERVICE},
    host::{HELPER_IMAGE, Host, RESERVED_BYTES, SpaceOf},
    templates::Copies,
};

/// Where the helper sees the volumes, each in a folder with its ID.
const PLACE: &str = "/volumes";
/// Sockets are left out: they only mean something to the program that made them.
const PACK: &str = r#"set -e
cd /volumes
find . -type s > /tmp/sockets
tar c -X /tmp/sockets ."#;
/// The arguments are the folders that the backup holds. Others stay as they are.
const UNPACK: &str = r#"set -e
cd /volumes
for folder; do find "$folder" -mindepth 1 -delete; done
tar x -p --numeric-owner"#;
/// More than the first line of any backup needs.
const LONGEST_LINE: u64 = 1024 * 1024;

pub(super) fn is_project(service: &services::Model) -> bool {
    matches!(service.kind, ServiceKind::Compose | ServiceKind::Template)
}

/// Whether this backup holds the files of the volumes of the service it goes into.
pub(super) fn is_of_files(row: &backups::Model, service: &services::Model) -> bool {
    row.part.is_none() && has_files(service)
}

/// What a restore of this backup changes.
pub(super) fn what(row: &backups::Model, service: &services::Model) -> &'static str {
    if row.part.is_some() { "database" } else { kind_name(service) }
}

/// Whether a backup of it holds the files of its volumes.
pub(super) fn has_files(service: &services::Model) -> bool {
    service.kind != ServiceKind::Database
}

pub(super) fn kind_name(service: &services::Model) -> &'static str {
    match service.kind {
        ServiceKind::Database => "database",
        ServiceKind::App => "app",
        ServiceKind::Compose | ServiceKind::Template => "project",
    }
}

/// The first line of a backup. The rest is a tar archive with a folder for each of these.
#[derive(Serialize, Deserialize)]
struct Contents {
    /// 1: the archive as it is. 2: as `packed` makes it smaller.
    podnest_volumes: u32,
    /// What the files need on a disk, about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    volumes: Vec<Volume>,
}

#[derive(Serialize, Deserialize)]
struct Volume {
    id: String,
    name: String,
}

impl Contents {
    /// And its archive, however it was saved.
    async fn read(data: BoxRead) -> Result<(Self, BoxRead)> {
        let wrong = || Error::conflict("This backup does not hold the files of volumes.");
        let mut data = BufReader::new(data);
        let mut line = Vec::new();
        let read = (&mut data).take(LONGEST_LINE).read_until(b'\n', &mut line).await;
        // In words, because a small backup that is damaged already breaks off here.
        read.map_err(|error| Error::conflict(format!("The backup could not be read: {error}")))?;
        let contents: Self = serde_json::from_slice(&line).map_err(|_| wrong())?;
        let data: BoxRead = match contents.podnest_volumes {
            1 => Box::pin(data),
            2 => packed::unpack(Box::pin(data)),
            _ => return Err(wrong()),
        };
        Ok((contents, data))
    }

    /// What its files take on a disk, if the backup itself is this large.
    fn needs(&self, saved: u64) -> u64 {
        self.bytes.unwrap_or_default().max(saved)
    }

    /// Which volume of today each one belongs to. A project that was made again from a copy has the
    /// same names with other IDs.
    fn places<'a>(&'a self, now: &'a [volumes::Model]) -> Result<BTreeMap<&'a str, &'a str>> {
        let place = |volume: &'a Volume| {
            let same = now.iter().find(|row| row.id == volume.id);
            let same = same.or_else(|| now.iter().find(|row| row.name == volume.name));
            let row = same.ok_or_else(|| {
                Error::conflict(format!("The volume {} is not there any more.", volume.name))
            })?;
            Ok((&*volume.id, &*row.id))
        };
        self.volumes.iter().map(place).collect()
    }
}

/// Only the archive, for a check. An error of the kind `Conflict` means that this is no backup of a
/// project.
pub(super) async fn files_in(data: BoxRead) -> Result<BoxRead> {
    Ok(Contents::read(data).await?.1)
}

/// A small container that does nothing by itself.
pub(super) fn helper(name: String, service: &services::Model) -> ContainerSpec {
    ContainerSpec {
        name,
        image: HELPER_IMAGE.into(),
        command: Some(["sleep", "infinity"].map(String::from).into()),
        environment_id: service.environment_id.clone(),
        offline: true,
        memory_mb: 128,
        extras: Extras { init: true, ..Default::default() },
        ..Default::default()
    }
}

fn helper_of(service_id: &str) -> String {
    format!("backup-{service_id}")
}

/// As Docker knows them.
fn names(volumes: &[volumes::Model]) -> Vec<String> {
    volumes.iter().map(|row| row.id.clone()).collect()
}

/// Whether this much can be written without taking the last space of the disk.
fn fits(place: &str, size: u64, free: u64) -> Result<()> {
    let free = free.saturating_sub(RESERVED_BYTES);
    if size <= free {
        return Ok(());
    }
    let gb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    Err(Error::conflict(format!(
        "{place} has no room for these files. They need {:.1} GB, and {:.1} GB can be used. Free \
         some space and try again.",
        gb(size),
        gb(free)
    )))
}

/// An app or project whose containers are stopped. The lock keeps repair and deploys away until this is
/// dropped.
struct Resting {
    host: Arc<dyn Host>,
    service: services::Model,
    volumes: Vec<volumes::Model>,
    /// What the files need, about. Only if they are read, and if somebody could count them.
    bytes: Option<u64>,
    _lock: tokio::sync::OwnedMutexGuard<()>,
}

/// A project that rests while its files are read.
pub(super) struct Copying {
    project: Resting,
    helper: String,
    /// How much of the archive was read before it is made smaller.
    plain: Arc<AtomicU64>,
}

impl Copying {
    /// What its files need, about. Nothing if nobody could count them.
    pub fn bytes(&self) -> Option<u64> {
        self.project.bytes
    }

    /// Counts the archive before it is made smaller. Nothing if it is saved as it is.
    pub fn plain(&self) -> Option<Arc<AtomicU64>> {
        self.bytes().map(|_| self.plain.clone())
    }

    pub async fn end(self) -> Result<()> {
        self.project.host.remove(&self.helper).await
    }
}

impl Backups<'_> {
    pub(super) async fn service(&self, id: &str) -> Result<services::Model> {
        let service = services::Entity::find_by_id(id).one(self.engine.cx.db.read()).await?;
        service.ok_or_else(|| Error::not_found("service"))
    }

    /// Fails if the files of this backup would fill the server's disk. Those of now make room first, but
    /// only in the volumes that it holds: a newer one stays as it is.
    ///
    /// Known limit: millions of tiny files take more on a disk than in an archive, because a disk gives
    /// each at least one block. The reserve of `fits` covers about half a million.
    pub(super) async fn check_volumes(
        &self,
        service: &services::Model,
        backup: &backups::Model,
    ) -> Result<()> {
        let host = self.engine.host(&service.server_id).await?;
        let volumes = volumes_of(self.engine.cx.db.read(), &service.id).await?;
        let (contents, _) = Contents::read(self.read(&backup.id).await?).await?;
        let volumes: Vec<String> =
            contents.places(&volumes)?.into_values().map(str::to_owned).collect();
        let (service_id, environment_id) = (&*service.id, &*service.environment_id);
        let of = SpaceOf { service_id, environment_id, volumes: &volumes };
        let used: u64 = match host.space(of).await {
            Ok(used) => used.volumes.values().sum(),
            // Too many files to count. That is no reason to refuse somebody their data.
            Err(error) => {
                tracing::warn!("nobody knows whether {} fits: {error}", backup.id);
                return Ok(());
            }
        };
        let saved = backup.size_bytes.unwrap_or_default().try_into().unwrap_or_default();
        let free = host.disk().await?.free_bytes.saturating_add(used);
        fits("The server", contents.needs(saved), free)
    }

    /// `place` is where its files will go, if they are read.
    async fn rest(&self, service_id: &str, place: Option<&dyn BackupStore>) -> Result<Resting> {
        let lock = compose::lock(service_id).await;
        let service = self.service(service_id).await?;
        let volumes = volumes_of(self.engine.cx.db.read(), service_id).await?;
        if volumes.is_empty() {
            return Err(Error::conflict("It has no volumes on the server."));
        }
        let host = self.engine.host(&service.server_id).await?;
        // Everything that can fail comes before it stops.
        host.pull_image(HELPER_IMAGE).await?;
        let mut bytes = None;
        if let Some(place) = place {
            // Only with the lock, because an update of a one-click service uses the same helper.
            let environment_id = &service.environment_id;
            let files = Copies { host: &*host, environment_id, service_id };
            let free = place.free_bytes().await;
            let longest = if free.is_some() { self.longest_rest } else { self.longest_count };
            // A file with holes is as long in the backup as it says it is.
            let size = match timeout(longest, files.size(&names(&volumes))).await {
                Ok(size) => size,
                Err(_) => {
                    // A container that waits for a dead disk may not go either.
                    timeout(PATIENCE, files.remove(&[])).await.ok();
                    Err(Error::conflict("Counting the files took too long."))
                }
            };
            bytes = match (size, free) {
                // Nobody knows before how much smaller they become, and they may not at all.
                (Ok(size), Some(free)) => {
                    fits("The place for backups", size, free)?;
                    Some(size)
                }
                (Ok(size), None) => Some(size),
                (Err(error), Some(_)) => return Err(error),
                (Err(error), None) => {
                    tracing::warn!("nobody knows how large {service_id} is: {error}");
                    None
                }
            };
        }
        if is_project(&service) {
            compose::stop(self.engine, service_id).await?;
        } else {
            stop_app(self.engine, &*host, service_id).await?;
        }
        Ok(Resting { host, service, volumes, bytes, _lock: lock })
    }

    /// Stops a project, and returns its files. It rests until `Copying::end`, which must be called
    /// however the copy goes. After that, `wake` starts it again. If engine ends before that,
    /// repair does.
    pub(super) async fn copy_project(
        &self,
        service_id: &str,
        place: &dyn BackupStore,
    ) -> Result<(Copying, BoxRead)> {
        let project = self.rest(service_id, Some(place)).await?;
        let mounts = project.volumes.iter().map(|row| (&*row.id, &*row.id)).collect();
        let helper = project.helper(&mounts, true).await?;
        let volumes = project.volumes.iter();
        let contents = Contents {
            // Without the size, a restore could not tell whether smaller files fit.
            podnest_volumes: if project.bytes.is_some() { 2 } else { 1 },
            bytes: project.bytes,
            volumes: volumes
                .map(|row| Volume { id: row.id.clone(), name: row.name.clone() })
                .collect(),
        };
        let mut first = serde_json::to_vec(&contents).internal()?;
        first.push(b'\n');
        let command = ["sh", "-c", PACK].map(String::from);
        let files = project.host.exec_stream(&helper, &command, None).await;
        let plain = Arc::new(AtomicU64::new(0));
        let copying = Copying { project, helper, plain: plain.clone() };
        match files {
            Ok(files) => {
                let files = if contents.bytes.is_some() {
                    let count = move |read: &[u8]| {
                        plain.fetch_add(read.len() as u64, Relaxed);
                    };
                    packed::pack(Box::pin(InspectReader::new(files, count)))
                } else {
                    files
                };
                Ok((copying, Box::pin(std::io::Cursor::new(first).chain(files))))
            }
            Err(error) => {
                copying.end().await?;
                Err(error)
            }
        }
    }

    /// Lets a service run again whose copy was dropped halfway, without `Copying::end`.
    pub(super) async fn end_rest(&self, row: &backups::Model) -> Result<()> {
        let Some(id) = &row.service_id else { return Ok(()) };
        let service = self.service(id).await?;
        if !is_of_files(row, &service) {
            return Ok(());
        }
        // Other work uses a helper with the same name, but only with the lock.
        let lock = compose::lock_soon(id).await?;
        let host = self.engine.host(&service.server_id).await?;
        let removed = host.remove(&helper_of(id)).await;
        drop(lock);
        self.wake(id).await?;
        removed
    }

    /// Puts the files of a backup in place of those in the volumes. Call `wake` afterwards.
    pub(super) async fn load_project(&self, service_id: &str, data: BoxRead) -> Result<()> {
        let (contents, files) = Contents::read(data).await?;
        // Looked at once before anything stops, and again when nobody can change them any more.
        contents.places(&volumes_of(self.engine.cx.db.read(), service_id).await?)?;
        let project = self.rest(service_id, None).await?;
        let mounts = contents.places(&project.volumes)?;
        let helper = project.helper(&mounts, false).await?;
        let mut command = ["sh", "-c", UNPACK, "sh"].map(String::from).to_vec();
        command.extend(mounts.keys().map(|&id| id.to_owned()));
        let command = ContainerCommand::new(command);
        let fed = feed(&*project.host, &helper, &command, files, self.limits).await;
        project.host.remove(&helper).await?;
        match fed? {
            Fed::Done => Ok(()),
            Fed::Failed(error) => Err(Error::conflict(error.to_string())),
            Fed::Overdue(error) => Err(error),
        }
    }

    /// After a lost server: the files are back, so what `recover` had stopped may run.
    pub(super) async fn let_run(&self, backup_id: &str, into: Option<&str>) -> Result<()> {
        let id = self.goes_to(backup_id, into).await?;
        let service = self.service(&id).await?;
        let tx = self.engine.cx.db.begin_write().await?;
        set_stopped(service, false).update(&*tx).await?;
        tx.commit().await
    }

    /// Keeps it stopped until a person starts it, because its files may not be complete.
    pub(super) async fn stay_off(&self, service_id: &str) -> Result<()> {
        let service = self.service(service_id).await?;
        let tx = self.engine.cx.db.begin_write().await?;
        self.switch_off(&tx, service).await?;
        tx.commit().await
    }

    pub(super) async fn switch_off(&self, tx: &WriteTx, service: services::Model) -> Result<()> {
        if is_project(&service) {
            set_stopped(service.clone(), true).update(&**tx).await?;
        } else {
            deploys::set_stopped(tx, &service.id, true).await?;
        }
        // Visitors get the page that says so.
        self.follow(tx, service).await
    }

    /// Lets a project run again, unless a person stopped it. Its live version starts in a job.
    pub(super) async fn wake(&self, service_id: &str) -> Result<()> {
        let service = self.service(service_id).await?;
        if !is_project(&service) {
            let host = self.engine.host(&service.server_id).await?;
            // On a new server it is deployed again once all files are back.
            match &service.live_deploy_id {
                Some(live) if host.state(live).await?.is_some() => {}
                _ => return Ok(()),
            }
        }
        let tx = self.engine.cx.db.begin_write().await?;
        self.follow(&tx, service).await?;
        tx.commit().await
    }

    /// The job that starts or stops it, as its settings say.
    async fn follow(&self, tx: &WriteTx, service: services::Model) -> Result<()> {
        let handler = if is_project(&service) { APPLY } else { POWER };
        let job = NewJob {
            kind: JobKind::Switch,
            payload: json!({ "handler": handler, "service_id": service.id }),
            server_id: service.server_id,
            group_key: Some(switch_group(&service.id)),
            run_at_ms: self.engine.cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
        Ok(())
    }
}

/// Stops every version of an app that runs. All of them use the same files.
async fn stop_app(engine: &Engine, host: &dyn Host, service_id: &str) -> Result<()> {
    let all = host.list().await?;
    commands::make_way(engine, host, service_id, &all).await?;
    for state in all {
        let own = state.labels.get(SERVICE).is_some_and(|id| id == service_id)
            && state.labels.contains_key(DEPLOY);
        if own && (state.running || state.restarting) {
            deploy::stop_container(engine, host, &state).await?;
        }
    }
    Ok(())
}

impl Resting {
    /// Starts a small container that sees volumes, by the names of their folders.
    async fn helper(&self, volumes: &BTreeMap<&str, &str>, read_only: bool) -> Result<String> {
        let id = &self.service.id;
        let spec = ContainerSpec {
            mounts: volumes
                .iter()
                .map(|(folder, volume)| Mount {
                    source: (*volume).to_owned(),
                    target: format!("{PLACE}/{folder}"),
                    read_only,
                })
                .collect(),
            // With these, repair removes it if a crash leaves it behind.
            labels: BTreeMap::from([
                (SERVICE.to_owned(), id.clone()),
                (COMPOSE.to_owned(), "backup".to_owned()),
            ]),
            ..helper(helper_of(id), &self.service)
        };
        self.host.remove(&spec.name).await?;
        self.host.start(&spec).await
    }
}

/// Only the setting. Repair does the rest.
pub(super) fn set_stopped(service: services::Model, stopped: bool) -> services::ActiveModel {
    let mut settings = service.settings.0.clone();
    settings["stopped"] = json!(stopped);
    let mut row = service.into_active_model();
    row.settings = Set(Json(settings));
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn read(data: &'static [u8]) -> Result<(Contents, Vec<u8>)> {
        let (contents, mut files) = Contents::read(Box::pin(data)).await?;
        let mut all = Vec::new();
        files.read_to_end(&mut all).await?;
        Ok((contents, all))
    }

    #[tokio::test]
    async fn both_kinds_are_read_and_others_refused() {
        let (old, files) = read(b"{\"podnest_volumes\":1,\"volumes\":[]}\nfiles").await.unwrap();
        assert_eq!((old.needs(5), &*files), (5, &b"files"[..]));
        // The size on the disk counts, not what the backup takes.
        let new = b"{\"podnest_volumes\":2,\"bytes\":900,\"volumes\":[]}\n\0\0\0\0\x05files";
        let (new, files) = read(new).await.unwrap();
        assert_eq!((new.needs(5), new.needs(1000), &*files), (900, 1000, &b"files"[..]));
        for bad in [&b"{\"podnest_volumes\":3,\"volumes\":[]}\n"[..], b"PGDMP", b""] {
            assert!(matches!(read(bad).await, Err(Error::Conflict { .. })));
        }
    }
}
