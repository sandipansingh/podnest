//! Downloads the image of a database when the server does not have it.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
    time::Duration,
};

use podnest_actions::areas::databases::DOWNLOADING;
use podnest_core::Result;
use podnest_db::{
    Db,
    entities::jobs,
    kinds::JobState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};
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

/// Returns when the image is on the server. A person sees that it downloads.
pub async fn image(db: &Db, host: &dyn Host, service_id: &str, image: &str) -> Result<()> {
    let mut download = host.pull_image(image);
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
