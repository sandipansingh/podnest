//! The files that people send with `podnest up`. `web` saves them, next to the database.
//!
//! The newest upload of a service is kept, so that it can be deployed again with other settings.

use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, SystemTime},
};

use podnest_actions::areas::deploys::{LARGEST_UPLOAD, upload_file, uploads};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{deploys, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use rustix::fs::OFlags;

use crate::{Engine, build, work::Every};

const _: () = assert!(LARGEST_UPLOAD == build::LARGEST_UPLOAD);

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
    let with_files: Vec<deploys::Model> = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(&row.service_id))
        .filter(deploys::Column::Number.lte(row.number))
        .order_by_desc(deploys::Column::Number)
        .all(engine.cx.db.read())
        .await?
        .into_iter()
        .filter(|deploy| file(&deploy.id).symlink_metadata().is_ok())
        .collect();
    let Some((newest, older)) = with_files.split_first() else {
        return Err(Error::conflict(
            "No files were sent to this app yet. Run \"podnest up\" in its folder.",
        ));
    };
    build::unpack(open(&file(&newest.id))?, into).await?;
    for old in older {
        fs::remove_file(file(&old.id))?;
    }
    Ok(format!("The files of deploy {}", newest.number))
}

/// `web` faces the internet and can write here, so a link must not make `engine` open another file.
fn open(file: &Path) -> Result<fs::File> {
    let no_links = OFlags::NOFOLLOW.bits() as i32;
    let folder_is_real = file
        .parent()
        .is_some_and(|folder| folder.symlink_metadata().is_ok_and(|folder| folder.is_dir()));
    let opened = fs::OpenOptions::new().read(true).custom_flags(no_links).open(file);
    match opened {
        Ok(opened) if folder_is_real && opened.metadata()?.is_file() => Ok(opened),
        _ => Err(Error::conflict("The uploaded files cannot be read. Please send them again.")),
    }
}

/// Removes what no deploy will ever use: uploads that broke off with a crash, plans that nobody
/// approved, and what belongs to services that are gone.
pub async fn remove_old(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let Ok(folders) = fs::read_dir(uploads(&engine.config.data_dir)) else { return Ok(()) };
    for folder in folders {
        let folder = folder?;
        if !folder.file_type()?.is_dir() {
            fs::remove_file(folder.path())?;
            continue;
        }
        let Ok(service_id) = folder.file_name().into_string() else { continue };
        if services::Entity::find_by_id(&service_id).one(db).await?.is_none() {
            fs::remove_dir_all(folder.path())?;
            continue;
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
            if !whole || deploys::Entity::find_by_id(id).one(db).await?.is_none() {
                fs::remove_file(&path).internal()?;
            }
        }
    }
    Ok(())
}
