//! The files that people send with `podnest up` or from the dashboard. `web` saves them, next to the database.
//!
//! The newest upload of a service is kept, so that it can be deployed again with other settings.

use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, SystemTime},
};

use podnest_actions::areas::deploys::{KEEP_FREE, LARGEST_UPLOAD, UPLOADED, upload_file, uploads};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{deploys, services},
    kinds::DeployState,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use rustix::fs::OFlags;

use crate::{Engine, build, host::RESERVED_BYTES, work::Every};

const _: () = assert!(LARGEST_UPLOAD == build::LARGEST_UPLOAD);
const _: () = assert!(KEEP_FREE == RESERVED_BYTES);

/// A plan waits for approval for a day. After that, nobody can deploy its files any more.
const KEEP_WITHOUT_DEPLOY: Duration = Duration::from_secs(25 * 60 * 60);

inventory::submit! {
    Every {
        name: "uploads",
        seconds: 3600,
        run: |engine| Box::pin(async move { remove_old(&engine).await }),
    }
}

/// Whether files were sent for this very deploy.
pub fn has_own(engine: &Engine, row: &deploys::Model) -> bool {
    upload_file(&engine.config.data_dir, &row.service_id, &row.id).symlink_metadata().is_ok()
}

/// Unpacks the files of a deploy into an empty folder, or else the last ones that were deployed
/// before it. Returns what to show instead of a commit's message.
pub async fn get(engine: &Engine, row: &deploys::Model, into: &Path) -> Result<String> {
    let file = |id: &str| upload_file(&engine.config.data_dir, &row.service_id, id);
    let there = |id: &str| file(id).symlink_metadata().is_ok();
    if row.commit_message.as_deref() == Some(UPLOADED) && !there(&row.id) {
        return Err(Error::conflict("The files of this deploy are gone. Please send them again."));
    }
    let with_files: Vec<deploys::Model> = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&row.service_id))
        .filter(deploys::Column::Number.lte(row.number))
        .order_by_desc(deploys::Column::Number)
        .all(engine.cx.db.read())
        .await?
        .into_iter()
        .filter(|deploy| there(&deploy.id))
        .collect();
    // Somebody decided against the files of a canceled deploy.
    let newest = with_files.iter().find(|deploy| deploy.state != DeployState::Canceled);
    let Some(newest) = newest else {
        return Err(Error::conflict(
            "No files were sent to this app yet. Choose them in its Deploys tab, or run \"podnest up\" in its folder.",
        ));
    };
    build::unpack(open(&uploads(&engine.config.data_dir), &file(&newest.id))?, into).await?;
    for old in with_files.iter().filter(|deploy| deploy.id != newest.id) {
        fs::remove_file(file(&old.id))?;
    }
    if newest.id == row.id {
        return Ok(UPLOADED.to_owned());
    }
    Ok(format!("The files of deploy {}", newest.number))
}

fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|path| path.is_dir())
}

/// `web` faces the internet and can write here, so a link must not make `engine` open another file.
/// Opening a pipe must not wait for somebody to write into it.
fn open(uploads: &Path, file: &Path) -> Result<fs::File> {
    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    let real = is_folder(uploads) && file.parent().is_some_and(is_folder);
    match fs::OpenOptions::new().read(true).custom_flags(flags).open(file) {
        Ok(opened) if real && opened.metadata()?.is_file() => Ok(opened),
        _ => Err(Error::conflict("The uploaded files cannot be read. Please send them again.")),
    }
}

/// Removes what no deploy will ever use: uploads that broke off with a crash, plans that nobody
/// approved, and what belongs to services that are gone.
pub async fn remove_old(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let uploads = uploads(&engine.config.data_dir);
    if !is_folder(&uploads) {
        return Ok(());
    }
    for entry in fs::read_dir(uploads)? {
        // The others still need their turn.
        if let Err(error) = clean(db, &entry?).await {
            tracing::warn!("some uploaded files could not be cleaned up: {error}");
        }
    }
    Ok(())
}

/// One entry of the folder with the uploads, which holds a folder for each service.
async fn clean(db: &impl ConnectionTrait, folder: &fs::DirEntry) -> Result<()> {
    if !folder.file_type()?.is_dir() {
        return Ok(fs::remove_file(folder.path())?);
    }
    let Ok(service_id) = folder.file_name().into_string() else { return Ok(()) };
    if services::Entity::find_by_id(&service_id).one(db).await?.is_none() {
        return Ok(fs::remove_dir_all(folder.path())?);
    }
    for file in fs::read_dir(folder.path())? {
        let file = file?;
        let age = SystemTime::now().duration_since(file.metadata()?.modified()?);
        if age.is_ok_and(|age| age < KEEP_WITHOUT_DEPLOY) {
            continue;
        }
        let path = file.path();
        let id = path.file_stem().and_then(OsStr::to_str).unwrap_or_default();
        let whole = path.extension().is_some_and(|end| end == "tgz");
        if (!whole || deploys::Entity::find_by_id(id).one(db).await?.is_none())
            && let Err(error) = fs::remove_file(&path)
        {
            tracing::warn!("an old upload stays: {error}");
        }
    }
    Ok(())
}
