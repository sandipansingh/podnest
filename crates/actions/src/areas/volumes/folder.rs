//! A folder of the server itself, such as `/mnt/films`. It gives a way to the server, so only the
//! owner of the install can give it to an app.

use podnest_core::container::is_private_folder;

use super::*;
use crate::areas::{
    compose::{check_server_folders, folders_warning, mount_needed, server_folder},
    moves::is_moving,
};

/// The folder of a row, and whether the app may only read it.
pub fn server_folder_of(row: &volumes::Model) -> Option<(String, bool)> {
    row.marker_id.as_deref().filter(|_| row.kind == VolumeKind::Folder).and_then(server_folder)
}

/// Whether an app has folders of the server. Also counts those in the bin, because a container that
/// runs since before still has them.
pub(in crate::areas) async fn has_folders(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<bool> {
    let rows = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(service_id))
        .filter(volumes::Column::Kind.eq(VolumeKind::Folder));
    Ok(rows.one(db).await?.is_some())
}

/// What somebody needs to change what runs beside folders of the server.
pub(in crate::areas) async fn beside_folders(
    tx: &WriteTx,
    service_id: &str,
) -> Result<Vec<(String, Target)>> {
    if has_folders(&**tx, service_id).await? { mount_needed(&**tx).await } else { Ok(Vec::new()) }
}

#[derive(Serialize, Deserialize)]
pub struct AddServerFolder {
    id: String,
    pub service_id: String,
    pub name: String,
    /// The folder on the server.
    pub server_path: String,
    pub read_only: bool,
    pub mount_path: String,
}

impl AddServerFolder {
    pub fn new(
        service_id: impl Into<String>,
        name: impl Into<String>,
        server_path: impl Into<String>,
        read_only: bool,
        mount_path: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id("vol"),
            service_id: service_id.into(),
            name: name.into(),
            server_path: server_path.into(),
            read_only,
            mount_path: mount_path.into(),
        }
    }

    async fn row(&self, tx: &WriteTx) -> Result<volumes::Model> {
        let app = Found::find_active(&**tx, &self.service_id).await?.app()?;
        // A preview can hold a stranger's code.
        if app.place.environment.kind == EnvironmentKind::Preview {
            return Err(Error::conflict("A preview cannot have folders of the server."));
        }
        if is_moving(&**tx, &self.service_id).await? {
            return Err(Error::conflict("This app is moving to another server. Try again then."));
        }
        let wrong = |message: String| Error::invalid("server_path", message);
        let (path, _) = Some(self.server_path.trim())
            .filter(|path| !path.contains(':'))
            .and_then(server_folder)
            .filter(|(path, _)| path != "/")
            .ok_or_else(|| {
                wrong("Write the whole path on the server, such as /mnt/films.".into())
            })?;
        if is_private_folder(&path, &[]) {
            return Err(wrong(format!("No app can have {path}, because it is private.")));
        }
        let row = volumes::Model {
            id: self.id.clone(),
            service_id: self.service_id.clone(),
            name: clean_name(&self.name)?,
            mount_path: clean_path(&self.mount_path)?,
            kind: VolumeKind::Folder,
            marker_id: Some(if self.read_only { format!("{path}:ro") } else { path }),
            deleted_at: None,
        };
        check_free(tx, &row).await?;
        check_inside(tx, &row).await?;
        Ok(row)
    }
}

/// An app that can write in an outer folder could make an inner one a link to anywhere.
pub(super) async fn check_inside(tx: &WriteTx, row: &volumes::Model) -> Result<()> {
    let mut all = of(&**tx, &row.service_id).await?;
    all.retain(|other| other.kind == VolumeKind::Folder && other.id != row.id);
    all.push(row.clone());
    let all: Vec<String> = all.into_iter().filter_map(|row| row.marker_id).collect();
    check_server_folders(&all)
}

register_action!(AddServerFolder);

#[async_trait]
impl Action for AddServerFolder {
    const NAME: &'static str = "volumes.add_server_folder";
    const PERMISSION: &'static str = "volumes.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&Found::find_active(&**tx, &self.service_id).await?.app()?, &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        mount_needed(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = self.row(tx).await?;
        let mut warnings = vec![WHEN.to_owned()];
        warnings.extend(folders_warning(row.marker_id.as_slice()));
        warnings.push("The app cannot move to another server while it has this folder.".to_owned());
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
