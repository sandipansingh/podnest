//! Folders of an app that stay, whatever happens to its containers.
//!
//! Each is a Docker volume whose name is the ID of its row. Nobody can choose that name, so no app
//! can get the volume of another one. A row can also be a small file, a folder of the server itself, or
//! the folder of a database that is a file.

mod file;
mod folder;
mod owner;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{services, volumes},
    kinds::{EnvironmentKind, VolumeKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        databases,
        deploys::restart_later,
        services::{Found, most_copies},
        spread::copies_of,
    },
    register_action,
};

pub(super) use folder::{beside_folders, has_folders, needs_for_version};
pub use {
    file::{
        CreateFile, WriteConfigFile, content as file_content, save as save_file,
        version as file_version,
    },
    folder::{AddServerFolder, is_from_before_folders, server_folder_of},
    owner::{owner_of, owner_text},
};

pub(super) const MOST: usize = 20;
const LONGEST_PATH: usize = 255;
/// Folders of the system in every image. A volume in place of one breaks the app.
const SYSTEM: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib64",
    "/proc",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/usr/bin",
    "/usr/lib",
    "/usr/sbin",
];
/// Nothing below these either: Linux makes them.
const MADE_BY_LINUX: &[&str] = &["/dev/", "/proc/", "/sys/"];
const WHEN: &str = "The app gets this change with its next deploy or restart.";

/// The volumes of a service that are not in the bin.
pub async fn of(db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<volumes::Model>> {
    let rows = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(service_id))
        .filter(volumes::Column::DeletedAt.is_null())
        .order_by_asc(volumes::Column::Id);
    Ok(rows.all(db).await?)
}

#[derive(Serialize, Deserialize)]
pub struct CreateVolume {
    id: String,
    pub service_id: String,
    pub name: String,
    pub mount_path: String,
    #[serde(default)]
    pub owner: Option<String>,
}

impl CreateVolume {
    pub fn new(
        service_id: impl Into<String>,
        name: impl Into<String>,
        mount_path: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id("vol"),
            service_id: service_id.into(),
            name: name.into(),
            mount_path: mount_path.into(),
            owner: None,
        }
    }

    /// Gives its files to a user and a group, such as `1000:1000`.
    pub fn owned_by(self, owner: Option<String>) -> Self {
        Self { owner, ..self }
    }
}

/// `service_id` keeps a volume from being changed at the address of another service.
#[derive(Serialize, Deserialize)]
pub struct ChangeVolume {
    pub service_id: String,
    pub id: String,
    pub name: Option<String>,
    pub mount_path: Option<String>,
    /// An empty text means that Podnest leaves the files alone.
    #[serde(default)]
    pub owner: Option<String>,
}

/// Moves it to the bin. Its files stay for as long as the bin keeps it.
#[derive(Serialize, Deserialize)]
pub struct DeleteVolume {
    pub service_id: String,
    pub id: String,
}

/// Brings it back from the bin, with its files.
#[derive(Serialize, Deserialize)]
pub struct RestoreVolume {
    pub id: String,
}

/// A volume that is not in the bin, and its app.
async fn find(tx: &WriteTx, service_id: &str, id: &str) -> Result<(Found, volumes::Model)> {
    let (found, row) = find_any(tx, id).await?;
    if row.service_id != service_id || row.deleted_at.is_some() {
        return Err(Error::not_found("volume"));
    }
    Ok((found, row))
}

async fn find_any(tx: &WriteTx, id: &str) -> Result<(Found, volumes::Model)> {
    let row = volumes::Entity::find_by_id(id).one(&**tx).await?;
    let row = row.ok_or_else(|| Error::not_found("volume"))?;
    let found = Found::find_active(&**tx, &row.service_id).await?;
    if found.service.kind == podnest_db::kinds::ServiceKind::Database {
        return Err(Error::conflict(
            "This is the data of a database from before an update. Go back to it on the page of the \
             database.",
        ));
    }
    Ok((found.app()?, row))
}

fn target(found: &Found, id: &str) -> Target {
    found.place.target("volume", id)
}

pub(super) fn describe(row: &volumes::Model) -> Value {
    let mut shown = json!({ "name": row.name, "mount_path": row.mount_path, "in_bin": row.deleted_at.is_some() });
    if let Some((path, read_only)) = server_folder_of(row) {
        shown["server_path"] = json!(path);
        shown["read_only"] = json!(read_only);
    }
    if let Some(owner) = owner_text(row) {
        shown["owner"] = json!(owner);
    }
    shown
}

/// Checks a place in the app, and writes it the way Docker does.
pub(super) fn clean_path(path: &str) -> Result<String> {
    let wrong = |message: &str| Err(Error::invalid("mount_path", message));
    let path = path.trim();
    if !path.starts_with('/') {
        return wrong("Write the whole path in the app, such as /app/uploads.");
    }
    let parts: Vec<&str> =
        path.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    if parts.contains(&"..") || path.chars().any(char::is_control) {
        return wrong("This is not a path that can be used.");
    }
    let path = format!("/{}", parts.join("/"));
    if path.len() > LONGEST_PATH {
        return wrong("This path is too long.");
    }
    if parts.is_empty()
        || SYSTEM.contains(&&*path)
        || MADE_BY_LINUX.iter().any(|folder| path.starts_with(folder))
    {
        return wrong("The app needs what is in this folder. Choose the folder for its own files.");
    }
    Ok(path)
}

/// Fails if the app cannot have this volume, such as if another one has the same name or place.
pub(super) async fn check_free(tx: &WriteTx, row: &volumes::Model) -> Result<()> {
    if !copies_of(&**tx, &row.service_id).await?.is_empty() {
        return Err(Error::conflict(
            "This app runs on several servers. A volume is on one server only, so each copy would \
             have other data. Take the app back to one server first.",
        ));
    }
    let app = services::Entity::find_by_id(&row.service_id).one(&**tx).await?;
    if app.is_some_and(|app| most_copies(&app.settings.0) > 1) {
        return Err(Error::conflict(
            "This app has several copies, and most programs damage their files if several copies \
             write to them. Set it to one copy in its settings first.",
        ));
    }
    let mut others = of(&**tx, &row.service_id).await?;
    others.retain(|other| other.id != row.id);
    if others.len() >= MOST {
        return Err(Error::conflict(format!("An app can have at most {MOST} volumes.")));
    }
    if others.iter().any(|other| other.name == row.name) {
        return Err(Error::conflict(format!("This app already has a volume named {}.", row.name)));
    }
    if others.iter().any(|other| other.mount_path == row.mount_path) {
        let message = format!("This app already has a volume at {}.", row.mount_path);
        return Err(Error::conflict(message));
    }
    Ok(())
}

impl CreateVolume {
    async fn row(&self, tx: &WriteTx) -> Result<volumes::Model> {
        let mut row = volumes::Model {
            id: self.id.clone(),
            service_id: self.service_id.clone(),
            name: clean_name(&self.name)?,
            mount_path: clean_path(&self.mount_path)?,
            kind: VolumeKind::Volume,
            marker_id: None,
            deleted_at: None,
        };
        owner::set_owner(&mut row, self.owner.as_deref().unwrap_or_default())?;
        check_free(tx, &row).await?;
        Ok(row)
    }
}

register_action!(CreateVolume);

#[async_trait]
impl Action for CreateVolume {
    const NAME: &'static str = "volumes.create";
    const PERMISSION: &'static str = "volumes.create";
    /// It hides what the app has at this place.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&Found::find_active(&**tx, &self.service_id).await?.app()?, &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        beside_folders(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = self.row(tx).await?;
        let lost = "What the running app saved in this folder until then is not kept.";
        let mut warnings = vec![WHEN.to_owned(), lost.to_owned()];
        warnings.extend(owner_of(&row).map(|_| owner::GIVES.to_owned()));
        Ok(Change { after: describe(&row), warnings, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = self.row(tx).await?;
        let expects = describe(&row);
        let new = volumes::ActiveModel::from(row).reset_all();
        volumes::Entity::insert(new).exec_without_returning(&**tx).await?;
        let args = json!({ "service_id": self.service_id, "id": self.id });
        let undo = Undo::Run { action: DeleteVolume::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

impl ChangeVolume {
    /// As it is now, and as it will be.
    async fn rows(&self, tx: &WriteTx) -> Result<(volumes::Model, volumes::Model)> {
        let (_, before) = find(tx, &self.service_id, &self.id).await?;
        let mut after = before.clone();
        if let Some(name) = &self.name {
            after.name = clean_name(name)?;
        }
        if let Some(path) = &self.mount_path {
            after.mount_path = clean_path(path)?;
        }
        if let Some(owner) = &self.owner {
            owner::set_owner(&mut after, owner)?;
        }
        check_free(tx, &after).await?;
        Ok((before, after))
    }
}

register_action!(ChangeVolume);

#[async_trait]
impl Action for ChangeVolume {
    const NAME: &'static str = "volumes.change";
    const PERMISSION: &'static str = "volumes.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find(tx, &self.service_id, &self.id).await?.0, &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        beside_folders(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (before, after) = self.rows(tx).await?;
        let moves = before.mount_path != after.mount_path;
        let mut warnings = if moves { vec![WHEN.to_owned()] } else { Vec::new() };
        if owner_of(&before) != owner_of(&after) {
            let stays = "The files keep the owner that they have now.";
            warnings.push(owner_of(&after).map_or(stays, |_| owner::GIVES).to_owned());
        }
        Ok(Change { before: describe(&before), after: describe(&after), warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (before, after) = self.rows(tx).await?;
        let mut change = before.clone().into_active_model();
        change.name = Set(after.name.clone());
        change.mount_path = Set(after.mount_path.clone());
        change.marker_id = Set(after.marker_id.clone());
        change.update(&**tx).await?;
        let owner = self.owner.as_ref().map(|_| owner_text(&before).unwrap_or_default());
        let args = json!(Self {
            service_id: self.service_id.clone(),
            id: self.id.clone(),
            name: Some(before.name),
            mount_path: Some(before.mount_path),
            owner,
        });
        let undo = Undo::Run { action: Self::NAME, args, expects: describe(&after) };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Moves a volume into the bin or out of it.
async fn move_to(tx: &WriteTx, mut row: volumes::Model, at: Option<i64>) -> Result<Value> {
    let mut change = row.clone().into_active_model();
    change.deleted_at = Set(at);
    change.update(&**tx).await?;
    row.deleted_at = at;
    Ok(describe(&row))
}

register_action!(DeleteVolume);

#[async_trait]
impl Action for DeleteVolume {
    const NAME: &'static str = "volumes.delete";
    const PERMISSION: &'static str = "volumes.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find(tx, &self.service_id, &self.id).await?.0, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (_, row) = find(tx, &self.service_id, &self.id).await?;
        let before = describe(&row);
        let mut after = before.clone();
        after["in_bin"] = json!(true);
        if row.kind == VolumeKind::Database {
            let stays = "The database and its data stay.".to_owned();
            return Ok(Change { before, after, warnings: vec![WHEN.to_owned(), stays] });
        }
        if row.kind == VolumeKind::Folder {
            let warnings = vec![
                "A running app restarts now, and does not see this folder any more.".to_owned(),
                "The files on the server stay.".to_owned(),
            ];
            return Ok(Change { before, after, warnings });
        }
        let warnings = vec![
            WHEN.to_owned(),
            "Then it does not see these files any more. They are deleted for good after 7 days in \
             the bin."
                .to_owned(),
        ];
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (app, row) = find(tx, &self.service_id, &self.id).await?;
        // Nobody asks for `servers.mount` any more once the row is gone, so its container must not
        // have the folder then.
        if row.kind == VolumeKind::Folder {
            restart_later(cx, tx, &app.service).await?;
        }
        let expects = move_to(tx, row, Some(cx.clock.now_ms())).await?;
        let args = json!({ "id": self.id });
        let undo = Undo::Run { action: RestoreVolume::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

register_action!(RestoreVolume);

#[async_trait]
impl Action for RestoreVolume {
    const NAME: &'static str = "volumes.restore";
    const PERMISSION: &'static str = "volumes.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find_any(tx, &self.id).await?.0, &self.id))
    }

    /// The folder of a database gives an app all its data again.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let (_, row) = find_any(tx, &self.id).await?;
        let mut needs = databases::needs_for(tx, &row).await?;
        needs.extend(beside_folders(tx, &row.service_id).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (found, row) = find_any(tx, &self.id).await?;
        if row.deleted_at.is_none() {
            return Err(Error::conflict("This volume is not in the bin."));
        }
        // Something new can be there by now.
        check_free(tx, &row).await?;
        if row.kind == VolumeKind::Database {
            databases::volume_of(&**tx, &found.service, &row).await?;
        }
        if row.kind == VolumeKind::Folder {
            folder::check_no_version_comes(tx, &row.service_id).await?;
            folder::check_inside(tx, &row).await?;
        }
        let before = describe(&row);
        let mut after = before.clone();
        after["in_bin"] = json!(false);
        Ok(Change { before, after, warnings: vec![WHEN.to_owned()] })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (_, row) = find_any(tx, &self.id).await?;
        let args = json!({ "service_id": row.service_id, "id": self.id });
        let expects = move_to(tx, row, None).await?;
        let undo = Undo::Run { action: DeleteVolume::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
