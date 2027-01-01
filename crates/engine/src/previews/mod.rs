//! Removes what closed previews left on a server, and looks which branches there are. Those of pull
//! requests need nothing else here: a preview is a service, deployed like every other one.

mod branches;
pub(crate) mod comment;
pub mod data;
pub mod mask;
mod pulls;
mod touched;
mod vars;

pub(crate) use vars::fill_vars;

use podnest_actions::{
    Actor,
    areas::{
        compose::StackSettings,
        previews::{
            CLEAN, ClosePreview, Details, Wanted, all_details, clean_later, cleaned, forget_lost,
        },
        services::Found,
    },
    run,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, environments, jobs, previews, services, volumes},
    kinds::{JobState, ServiceKind, VolumeKind},
    queue::{Job, JobKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};

use crate::{
    Engine,
    compose::lock_soon,
    deploy::SERVICE,
    work::{Every, Handler},
};

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: CLEAN,
        run: |engine, job, _| Box::pin(async move { clean(&engine, &job).await }),
    }
}

inventory::submit! {
    Every {
        name: "previews",
        seconds: 5 * 60,
        run: |engine| Box::pin(async move { look(&engine).await }),
    }
}

async fn clean(engine: &Engine, job: &Job) -> Result<()> {
    let id = job.payload["preview_id"].as_str().ok_or_else(|| Error::not_found("preview"))?;
    let db = engine.cx.db.read();
    let Some(row) = previews::Entity::find_by_id(id).one(db).await? else { return Ok(()) };
    let Some(details) = all_details(db, [id]).await?.remove(id) else { return Ok(()) };
    let copy = services::Entity::find_by_id(&details.copy_id).one(db).await?;
    // Nothing may work on a project meanwhile, or it would make its containers again.
    let _lock = match &copy {
        Some(copy) if copy.kind == ServiceKind::Compose => Some(lock_soon(&copy.id).await?),
        _ => None,
    };
    // Read first, so that a version that comes after it is open again keeps its images.
    let (versions, data) = (
        with_image(engine, &details, copy.as_ref()).await?,
        own_volumes(engine, copy.as_ref()).await?,
    );
    // The pull request may be open again, or a person took the copy out of the bin.
    if row.closed_at.is_none() || !in_bin(engine, &row).await? {
        return Ok(());
    }
    comment::tell(engine, &details.copy_id).await;
    engine.apply_routes(&job.server_id).await?;
    let host = engine.host(&job.server_id).await?;
    for container in host.list().await? {
        if container.labels.get(SERVICE) == Some(&details.copy_id) {
            host.remove(&container.id).await?;
        }
    }
    for row in versions {
        let mut settings = row.settings.0.clone();
        for image in row.image.iter().cloned().chain(images_of(&row)?) {
            host.remove_image(&image).await?;
        }
        if let Some(settings) = settings.as_object_mut() {
            settings.remove("images");
        }
        let mut row = row.into_active_model();
        row.image = Set(None);
        row.settings = Set(Json(settings));
        let tx = engine.cx.db.begin_write().await?;
        row.update(&*tx).await?;
        tx.commit().await?;
    }
    for volume in data {
        host.remove_volume(&volume.id).await?;
        let tx = engine.cx.db.begin_write().await?;
        volumes::Entity::delete_by_id(&volume.id).exec(&*tx).await?;
        tx.commit().await?;
    }
    // Its range of addresses is free for another environment only when the network is gone.
    if engine.caddy(&job.server_id).await?.leave(&row.environment_id).await? {
        let tx = engine.cx.db.begin_write().await?;
        let id = Set(row.environment_id.clone());
        environments::ActiveModel { id, network_subnet: Set(None), ..Default::default() }
            .update(&*tx)
            .await?;
        tx.commit().await?;
    }
    cleaned(&engine.cx, &row).await
}

async fn in_bin(engine: &Engine, row: &previews::Model) -> Result<bool> {
    let environment = environments::Entity::find_by_id(&row.environment_id);
    let environment = environment.one(engine.cx.db.read()).await?;
    Ok(environment.is_none_or(|environment| environment.deleted_at.is_some()))
}

/// The versions of a preview that may still have images on its server.
async fn with_image(
    engine: &Engine,
    details: &Details,
    copy: Option<&services::Model>,
) -> Result<Vec<deploys::Model>> {
    let mut rows = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(&details.copy_id));
    if !is_compose(copy) {
        rows = rows.filter(deploys::Column::Image.is_not_null());
    }
    let mut rows = rows.all(engine.cx.db.read()).await?;
    rows.retain(|row| row.image.is_some() || images_of(row).is_ok_and(|all| !all.is_empty()));
    Ok(rows)
}

fn is_compose(copy: Option<&services::Model>) -> bool {
    copy.is_some_and(|copy| copy.kind == ServiceKind::Compose)
}

/// What was made for a version of a Compose project. An app has only `image`.
fn images_of(row: &deploys::Model) -> Result<Vec<String>> {
    if row.settings.0.get("images").is_none() {
        return Ok(Vec::new());
    }
    Ok(StackSettings::read(&row.settings.0)?.images.into_values().collect())
}

/// The volumes that a deploy of a Compose project made, which its next one makes again. They belong
/// only to this copy. Those of an app were chosen by a person, and stay in the bin with it.
async fn own_volumes(
    engine: &Engine,
    copy: Option<&services::Model>,
) -> Result<Vec<volumes::Model>> {
    let Some(copy) = copy.filter(|copy| copy.kind == ServiceKind::Compose) else {
        return Ok(Vec::new());
    };
    let rows = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(&copy.id))
        .filter(volumes::Column::Kind.eq(VolumeKind::Volume));
    Ok(rows.all(engine.cx.db.read()).await?)
}

/// Closes the previews of apps that are gone, and cleans up again where it did not work.
pub async fn look(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let rows = previews::Entity::find().all(db).await?;
    let mut details = all_details(db, rows.iter().map(|row| &*row.id)).await?;
    for row in rows {
        let Some(details) = details.remove(&row.id) else { continue };
        if row.closed_at.is_none() {
            let there = Found::find_active(db, &row.service_id).await.is_ok();
            let over = details.until.is_some_and(|until| until <= engine.cx.clock.now_ms());
            if !there || over || !Wanted::read(db, &row.service_id).await?.keeps(&row, &details) {
                let close = ClosePreview { id: row.id, changed_at: None };
                run(&engine.cx, &Actor::system("previews"), close).await?;
            }
            continue;
        }
        if !in_bin(engine, &row).await? {
            continue;
        }
        let environment = environments::Entity::find_by_id(&row.environment_id).one(db).await?;
        let network = environment.is_some_and(|row| row.network_subnet.is_some());
        let copy = services::Entity::find_by_id(&details.copy_id).one(db).await?;
        let left = if is_compose(copy.as_ref()) {
            // Its versions hold whole files, too much to read them again and again.
            details.cleaned != row.closed_at
        } else {
            !with_image(engine, &details, copy.as_ref()).await?.is_empty()
        };
        if network || left {
            let waits = jobs::Entity::find()
                .filter(jobs::Column::Kind.eq(JobKind::Update))
                .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
            let tx = engine.cx.db.begin_write().await?;
            if waits.all(&*tx).await?.iter().all(|job| job.payload.0["preview_id"] != *row.id) {
                clean_later(&engine.cx, &tx, &row.id, &details.copy_id).await?;
                tx.commit().await?;
            }
        }
    }
    forget_lost(&engine.cx).await
}
