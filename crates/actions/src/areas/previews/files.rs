//! The config files of an app in its previews. Without them, a preview starts with defaults or not
//! at all.
//!
//! Only files that were written in Podnest. A volume or a folder of the server holds live data, so a
//! preview never gets one.

use std::collections::BTreeMap;

use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::volumes,
    kinds::{ServiceKind, VolumeKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    data,
    state::{Details, read, write},
};
use crate::{
    Cx,
    areas::{services::Found, volumes as files},
};

/// With the ID of the service that runs a preview. Holds [`Given`] by the ID of the app's own file.
pub(super) const FILES: &str = "preview_files:";

/// A file as the preview got it. If it looks different now, a person changed it there.
#[derive(Serialize, Deserialize)]
struct Given {
    id: String,
    name: String,
    mount_path: String,
    version: String,
}

/// Brings the files of a copy in line with those of its app. What a person changed, added or removed
/// on the copy itself wins and stays.
///
/// The code of a fork gets none, and neither does a preview with hidden data: a file can hold the
/// login of the real database.
pub(super) async fn follow(
    cx: &Cx,
    tx: &WriteTx,
    original: &Found,
    details: &Details,
) -> Result<()> {
    let copy_id = &details.copy_id;
    let key = format!("{FILES}{copy_id}");
    let before: BTreeMap<String, Given> = read(&**tx, &key)
        .await?
        .map(serde_json::from_value)
        .transpose()
        .internal()?
        .unwrap_or_default();
    let none = original.service.kind != ServiceKind::App
        || details.from_fork
        || data::copied(&**tx, copy_id).await?.is_some();
    let mut wanted = if none { Vec::new() } else { files::of(&**tx, &original.service.id).await? };
    wanted.retain(|row| row.kind == VolumeKind::File);
    if before.is_empty() && wanted.is_empty() {
        return Ok(());
    }

    let mut there = files::of(&**tx, copy_id).await?;
    let mut after = BTreeMap::new();
    // Those that are gone from the app go first, because another one may have their place now.
    for (from, given) in before {
        let row = there.iter().find(|row| row.id == given.id);
        let same = match row {
            Some(row) => {
                row.name == given.name
                    && row.mount_path == given.mount_path
                    && files::file_version(&**tx, &row.id).await? == given.version
            }
            None => false,
        };
        let stays = wanted.iter().any(|row| row.id == from);
        if same && !stays {
            let mut row = row.cloned().expect("it is there").into_active_model();
            row.deleted_at = Set(Some(cx.clock.now_ms()));
            row.update(&**tx).await?;
            there.retain(|row| row.id != given.id);
        } else if stays {
            after.insert(from, (given, same));
        }
    }

    let mut saved = BTreeMap::new();
    for file in wanted {
        let given = match after.remove(&file.id) {
            Some((given, false)) => {
                // A person decided about this one.
                saved.insert(file.id, given);
                continue;
            }
            Some((given, true)) => Some(given),
            None => None,
        };
        let others = there.iter().filter(|row| given.as_ref().is_none_or(|own| own.id != row.id));
        let taken =
            others.clone().any(|row| row.name == file.name || row.mount_path == file.mount_path);
        if taken || others.count() >= files::MOST {
            // It comes when there is a place for it. One that is there already stays as it was.
            if let Some(given) = given {
                saved.insert(file.id, given);
            }
            continue;
        }
        let text = files::file_content(cx, &**tx, &file.id).await?;
        let id = given.as_ref().map_or_else(|| new_id("vol"), |given| given.id.clone());
        let old = match &given {
            Some(given) => Some(files::file_content(cx, &**tx, &given.id).await?),
            None => None,
        };
        if old.is_none_or(|old| old.expose() != text.expose()) {
            files::save_file(cx, tx, &id, &text).await?;
        }
        let row = volumes::Model {
            id: id.clone(),
            service_id: copy_id.clone(),
            name: file.name.clone(),
            mount_path: file.mount_path.clone(),
            kind: VolumeKind::File,
            marker_id: None,
            deleted_at: None,
        };
        let new = volumes::ActiveModel::from(row.clone()).reset_all();
        if given.is_some() {
            new.update(&**tx).await?;
            there.retain(|row| row.id != id);
        } else {
            volumes::Entity::insert(new).exec_without_returning(&**tx).await?;
        }
        there.push(row);
        let version = files::file_version(&**tx, &id).await?;
        let given = Given { id, name: file.name, mount_path: file.mount_path, version };
        saved.insert(file.id, given);
    }
    write(tx, &key, (!saved.is_empty()).then(|| json!(saved))).await
}
