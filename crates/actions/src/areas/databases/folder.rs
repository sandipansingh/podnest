//! Databases that are a file, such as SQLite. Apps do not connect to them: they get the folder with the
//! file. The database keeps the volume, and an app only has a row in `volumes` that points to it.
//!
//! All of them must be on one server, because the programs that use the file see each other's locks
//! only there. `moves::refuse_shared` keeps them together.

use std::path::Path;

use podnest_db::sea_orm::QueryOrder;

use super::*;
use crate::areas::{
    moves::is_moving,
    services::Found as FoundService,
    volumes::{self as volumes_area, beside_folders},
};

/// Fails for a database that is a file. `what` is what cannot be done, such as "opened to the
/// internet".
pub(super) fn must_be_a_server(database: &databases::Model, what: &str) -> Result<()> {
    if input::engine(&database.engine)?.is_file() {
        let message = format!(
            "This database is a file that apps open themselves, not a server. It cannot be {what}."
        );
        return Err(Error::conflict(message));
    }
    Ok(())
}

/// Whether apps get this database as a folder with a file.
pub async fn is_file(db: &impl ConnectionTrait, database_id: &str) -> Result<bool> {
    let database = find_active(db, database_id).await?.database;
    Ok(input::engine(&database.engine)?.is_file())
}

/// An app that has the folder of a database.
#[derive(Clone, Debug)]
pub struct Folder {
    /// The ID of the row in `volumes`.
    pub id: String,
    pub service_id: String,
    pub app: String,
    pub mount_path: String,
    /// The file as this app sees it.
    pub file: String,
}

/// The apps that have the folder of this database. Not those in the bin.
pub async fn folders(
    db: &impl ConnectionTrait,
    database_id: &str,
    file: &str,
) -> Result<Vec<Folder>> {
    let rows = volumes::Entity::find()
        .filter(volumes::Column::Kind.eq(VolumeKind::Database))
        .filter(volumes::Column::MarkerId.eq(database_id))
        .filter(volumes::Column::DeletedAt.is_null())
        .order_by_asc(volumes::Column::Id)
        .all(db)
        .await?;
    let apps = services::Entity::find()
        .filter(services::Column::Id.is_in(rows.iter().map(|row| &row.service_id)))
        .filter(services::Column::DeletedAt.is_null())
        .all(db)
        .await?;
    let name = Path::new(file).file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let app = apps.iter().find(|app| app.id == row.service_id)?;
            Some(Folder {
                file: format!("{}/{name}", row.mount_path),
                id: row.id,
                service_id: app.id.clone(),
                app: app.name.clone(),
                mount_path: row.mount_path,
            })
        })
        .collect())
}

/// Fails if an app still has the folder. It would go on with a file that nobody sees anymore, and
/// that is deleted for good after some days.
pub(super) async fn check_unused(tx: &WriteTx, found: &Found) -> Result<()> {
    if !input::engine(&found.database.engine)?.is_file() {
        return Ok(());
    }
    let apps = folders(&**tx, &found.service.id, "").await?;
    let names: Vec<_> = apps.into_iter().map(|folder| folder.app).collect();
    if names.is_empty() {
        return Ok(());
    }
    let message = format!(
        "These apps still have the folder of this database: {}. Take it away from them first, under \
         Volumes.",
        names.join(", ")
    );
    Err(Error::conflict(message))
}

/// The name in Docker of the volume that an app's row of the kind `database` points to. Fails if the
/// app cannot have it, because without the folder it would write into itself and lose everything.
pub async fn volume_of(
    db: &impl ConnectionTrait,
    app: &services::Model,
    row: &volumes::Model,
) -> Result<String> {
    let gone = || {
        Error::conflict(format!(
            "The database \"{}\" is not there any more, and this app has its folder at {}. Bring the \
             database back, or take the folder away from the app.",
            row.name, row.mount_path
        ))
    };
    let database_id = row.marker_id.as_deref().ok_or_else(gone)?;
    let service = find_active(db, database_id)
        .await
        .map_err(|error| if matches!(error, Error::NotFound { .. }) { gone() } else { error })?
        .service;
    check_place(db, app, &service).await?;
    let own = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(&service.id))
        .filter(volumes::Column::Kind.eq(VolumeKind::Volume))
        .filter(volumes::Column::DeletedAt.is_null())
        .one(db)
        .await?;
    Ok(own.ok_or_else(gone)?.id)
}

/// What a person needs besides the rights to the app, to give it the folder in this row. Nothing for
/// other volumes, and nothing if the database is gone, because then `volume_of` refuses it.
pub(in crate::areas) async fn needs_for(
    tx: &WriteTx,
    row: &volumes::Model,
) -> Result<Vec<(String, Target)>> {
    let database_id = match &row.marker_id {
        Some(id) if row.kind == VolumeKind::Database => id,
        _ => return Ok(Vec::new()),
    };
    match find_active(&**tx, database_id).await {
        Ok(found) => {
            let mut needs = vec![("databases.update".to_owned(), found.target())];
            needs.extend(beside_folders_of_others(tx, database_id).await?);
            Ok(needs)
        }
        Err(Error::NotFound { .. }) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// What somebody needs to give one more app the folder of a database, if an app that has it also has
/// folders of the server. What the new one writes there is beside these folders.
async fn beside_folders_of_others(
    tx: &WriteTx,
    database_id: &str,
) -> Result<Vec<(String, Target)>> {
    for folder in folders(&**tx, database_id, "").await? {
        let needs = beside_folders(tx, &folder.service_id).await?;
        if !needs.is_empty() {
            return Ok(needs);
        }
    }
    Ok(Vec::new())
}

async fn check_place(
    db: &impl ConnectionTrait,
    app: &services::Model,
    database: &services::Model,
) -> Result<()> {
    if app.environment_id != database.environment_id {
        return Err(Error::conflict("The app and the database must be in the same environment."));
    }
    if app.server_id != database.server_id {
        let message = "The app and the database must be on the same server, because the database is \
                       a file there.";
        return Err(Error::conflict(message));
    }
    // It still says the old server then.
    for service in [app, database] {
        if is_moving(db, &service.id).await? {
            return Err(Error::conflict(format!(
                "\"{}\" is moving to another server. Try again when it is there.",
                service.name
            )));
        }
    }
    Ok(())
}

/// Gives an app the folder of a database.
#[derive(Serialize, Deserialize)]
pub struct ConnectApp {
    id: String,
    /// The database's service.
    pub database_id: String,
    /// The app.
    pub service_id: String,
    pub mount_path: String,
}

impl ConnectApp {
    pub fn new(
        database_id: impl Into<String>,
        service_id: impl Into<String>,
        mount_path: Option<String>,
    ) -> Self {
        Self {
            id: new_id("vol"),
            database_id: database_id.into(),
            service_id: service_id.into(),
            mount_path: mount_path.unwrap_or_else(|| "/data".to_owned()),
        }
    }

    async fn row(&self, tx: &WriteTx) -> Result<(volumes::Model, services::Model)> {
        let database = find_active(&**tx, &self.database_id).await?;
        if !input::engine(&database.database.engine)?.is_file() {
            let message = "Apps connect to this database with its address. They need no folder.";
            return Err(Error::conflict(message));
        }
        let app = FoundService::find_active(&**tx, &self.service_id).await?.app()?.service;
        check_place(&**tx, &app, &database.service).await?;
        let apps = folders(&**tx, &self.database_id, "").await?;
        if apps.iter().any(|folder| folder.service_id == app.id) {
            return Err(Error::conflict("This app already has the folder of this database."));
        }
        let row = volumes::Model {
            id: self.id.clone(),
            service_id: self.service_id.clone(),
            name: database.service.name,
            mount_path: volumes_area::clean_path(&self.mount_path)?,
            kind: VolumeKind::Database,
            marker_id: Some(self.database_id.clone()),
            deleted_at: None,
        };
        volumes_area::check_free(tx, &row).await?;
        Ok((row, app))
    }
}

register_action!(ConnectApp);

#[async_trait]
impl Action for ConnectApp {
    const NAME: &'static str = "databases.connect_app";
    const PERMISSION: &'static str = "databases.update";
    /// The app can then read and change everything in the database.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.database_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let app = FoundService::find_active(&**tx, &self.service_id).await?;
        let mut needs = vec![("volumes.create".to_owned(), app.target())];
        needs.extend(beside_folders(tx, &self.service_id).await?);
        needs.extend(beside_folders_of_others(tx, &self.database_id).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (row, app) = self.row(tx).await?;
        let mut after = volumes_area::describe(&row);
        after["app"] = json!(app.name);
        let warnings = vec![
            "The app gets the folder with its next deploy or restart, in place of what it has there \
             now."
                .to_owned(),
            "It can then read and change everything in this database.".to_owned(),
        ];
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (row, _) = self.row(tx).await?;
        let expects = volumes_area::describe(&row);
        let new = volumes::ActiveModel::from(row).reset_all();
        volumes::Entity::insert(new).exec_without_returning(&**tx).await?;
        let args = json!({ "service_id": self.service_id, "id": self.id });
        let undo = Undo::Run { action: volumes_area::DeleteVolume::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
