//! Downloads the image of a database when the server does not have it.
//!
//! The usual images are shared. An image that a person chose can have the same name as one that only
//! another team may use and that is already on the server. So it always comes from the registry, once,
//! and this database keeps it under a name of its own.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use podnest_actions::areas::databases::DOWNLOADING;
use podnest_core::{ContainerSpec, Result};
use podnest_db::{
    Db,
    entities::jobs,
    kinds::JobState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, timeout};

use crate::host::Host;

/// An image that is on the server already is found faster than this.
const QUICK: Duration = Duration::from_millis(100);
/// Registries allow only so many downloads per hour, and all apps on the server share them.
const TRY_AGAIN: Duration = Duration::from_secs(15 * 60);

/// By the service's ID.
static FAILED: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Mutex::default);

/// Whether the repair should leave this database alone for now. A person's change always tries.
pub fn failed_lately(service_id: &str) -> bool {
    let mut failed = FAILED.lock().unwrap_or_else(PoisonError::into_inner);
    failed.retain(|_, at| at.elapsed() < TRY_AGAIN);
    failed.contains_key(service_id)
}

/// The image that a container of this database starts from, after `set`.
pub struct Image {
    /// What the person chose. `None` for the usual one.
    chosen: Option<String>,
    name: String,
}

/// Names like those of apps, so that nobody can choose one, and that go away with the service.
fn own(service_id: &str) -> String {
    format!("podnest-app/{service_id}")
}

impl Image {
    /// Puts the image into the container.
    pub fn set(spec: &mut ContainerSpec, service_id: &str, chosen: Option<String>) -> Self {
        if let Some(chosen) = &chosen {
            let hash = Sha256::digest(chosen);
            let tag: String = hash.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
            spec.image = format!("{}:db-{tag}", own(service_id));
        }
        Self { chosen, name: spec.image.clone() }
    }

    /// Returns when it is on the server.
    pub async fn get(&self, host: &dyn Host) -> Result<()> {
        match &self.chosen {
            None => host.pull_image(&self.name).await,
            Some(_) if host.image_id(&self.name).await?.is_some() => Ok(()),
            Some(chosen) => host.take_image(chosen, None, &self.name).await.map(drop),
        }
    }

    /// Removes those that this database had before. One that is still in use stays.
    pub async fn forget_others(&self, host: &dyn Host, service_id: &str) {
        let result = async {
            for old in host.images(&own(service_id)).await? {
                if old != self.name {
                    host.remove_image(&old).await?;
                }
            }
            Ok::<_, podnest_core::Error>(())
        };
        if let Err(error) = result.await {
            tracing::warn!("an old image of the database {service_id} stays: {error}");
        }
    }
}

/// Returns when the image is on the server. A person sees that it downloads.
pub async fn image(db: &Db, host: &dyn Host, service_id: &str, image: &Image) -> Result<()> {
    let mut download = Box::pin(image.get(host));
    let done = match timeout(QUICK, &mut download).await {
        Ok(done) => done,
        Err(_) => {
            show(db, service_id, true).await?;
            download.await
        }
    };
    // Also after engine was killed during a download.
    show(db, service_id, false).await?;
    let mut failed = FAILED.lock().unwrap_or_else(PoisonError::into_inner);
    match done {
        Ok(()) => failed.remove(service_id),
        Err(_) => failed.insert(service_id.to_owned(), Instant::now()),
    };
    done
}

/// A repair has no job, so it shows nothing.
async fn show(db: &Db, service_id: &str, downloading: bool) -> Result<()> {
    let job = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(service_id))
        .filter(jobs::Column::State.eq(JobState::Running))
        .one(db.read())
        .await?;
    let Some(job) = job else { return Ok(()) };
    if (job.payload.0[DOWNLOADING] == true) == downloading {
        return Ok(());
    }
    let mut payload = job.payload.0.clone();
    payload[DOWNLOADING] = downloading.into();
    let tx = db.begin_write().await?;
    let mut job = job.into_active_model();
    job.payload = Set(Json(payload));
    // Only the payload is saved, so a heartbeat meanwhile is kept.
    job.update(&*tx).await?;
    tx.commit().await
}
