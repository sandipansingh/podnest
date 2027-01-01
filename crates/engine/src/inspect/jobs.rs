//! Changes to files, which people ask for through actions.

use anyhow::Context;
use podnest_actions::areas::inspect::{
    DELETE, FilePath, FoundVolume, MAKE_FOLDER, RENAME, WRITE, open_content,
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::jobs,
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    values::Json,
};
use serde_json::Value;

use super::files;
use crate::{Engine, work::Handler};

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: WRITE,
        run: |engine, job, _| Box::pin(async move {
            let result = write(&engine, &job).await;
            // The content may be large and secret. Nobody needs it any more, also after a failure.
            forget(&engine, &job).await?;
            result
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: DELETE,
        run: |engine, job, _| Box::pin(async move { delete(&engine, &job).await }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: MAKE_FOLDER,
        run: |engine, job, _| Box::pin(async move {
            let (found, path) = find(&engine, &job).await?;
            let host = engine.host(&found.service.service.server_id).await?;
            let volume = (&*found.volume.id, &*found.service.service.environment_id);
            files::make_folder(&*host, volume, &path, job.tries > 1).await
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: RENAME,
        run: |engine, job, _| Box::pin(async move {
            let (found, path) = find(&engine, &job).await?;
            let to = FilePath::parse(text(&job, "name")?)?;
            let host = engine.host(&found.service.service.server_id).await?;
            let volume = (&*found.volume.id, &*found.service.service.environment_id);
            files::rename(&*host, volume, &path, &to, job.tries > 1).await
        }),
    }
}

fn text<'a>(job: &'a Job, name: &str) -> Result<&'a str> {
    Ok(job.payload[name].as_str().with_context(|| format!("the job has no {name}"))?)
}

/// Looked up again, because the app may have gone to the bin since.
async fn find(engine: &Engine, job: &Job) -> Result<(FoundVolume, FilePath)> {
    let (service_id, volume_id) = (text(job, "service_id")?, text(job, "volume_id")?);
    let found = FoundVolume::find(engine.cx.db.read(), service_id, volume_id).await?;
    found.check()?;
    Ok((found, FilePath::parse(text(job, "path")?)?))
}

async fn write(engine: &Engine, job: &Job) -> Result<()> {
    // The file was written, and only the end of the job was lost.
    let Value::String(sealed) = &job.payload["content_sealed"] else { return Ok(()) };
    let (found, path) = find(engine, job).await?;
    let content = open_content(&engine.cx.secrets, text(job, "write_id")?, sealed)?;
    let host = engine.host(&found.service.service.server_id).await?;
    let volume = (&*found.volume.id, &*found.service.service.environment_id);
    files::write(&*host, volume, &path, &content).await
}

async fn delete(engine: &Engine, job: &Job) -> Result<()> {
    let (found, path) = find(engine, job).await?;
    let host = engine.host(&found.service.service.server_id).await?;
    let volume = (&*found.volume.id, &*found.service.service.environment_id);
    match files::delete(&*host, volume, &path).await {
        // The first try deleted it before it was interrupted.
        Err(Error::NotFound { .. }) if job.tries > 1 => Ok(()),
        result => result,
    }
}

async fn forget(engine: &Engine, job: &Job) -> Result<()> {
    let mut payload = job.payload.clone();
    if let Some(payload) = payload.as_object_mut() {
        payload.remove("content_sealed");
    }
    let tx = engine.cx.db.begin_write().await?;
    jobs::Entity::update_many()
        .col_expr(jobs::Column::Payload, Expr::value(Json(payload)))
        .filter(jobs::Column::Id.eq(&job.id))
        .exec(&*tx)
        .await
        .internal()?;
    tx.commit().await
}
