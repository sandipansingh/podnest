//! A small file that a person writes here and the app reads, such as its configuration.
//!
//! Its text can hold passwords, so it is sealed in `settings`. `engine` puts it into a Docker volume
//! named after the row, and the app sees only that one file and cannot change it.

use podnest_core::{OrInternal, Secret, secret::for_sealing};
use podnest_db::{entities::settings, values::Json};

use super::*;

/// The setting with the text of a file, followed by the ID of its row.
const KEY: &str = "file:";
const LARGEST: usize = 256 * 1024;

fn place(id: &str) -> String {
    format!("volumes.file:{id}")
}

pub async fn content(cx: &Cx, db: &impl ConnectionTrait, id: &str) -> Result<Secret> {
    let sealed = sealed(db, id).await?;
    let plain = cx.secrets.open(&sealed, &place(id))?;
    Ok(Secret::from(String::from_utf8(plain).internal()?))
}

async fn sealed(db: &impl ConnectionTrait, id: &str) -> Result<String> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{KEY}{id}")));
    let value = row.one(db).await?.and_then(|row| row.value);
    let text = value.and_then(|value| value.0.as_str().map(str::to_owned));
    text.ok_or_else(|| Error::not_found("file"))
}

/// Changes with each new text, and says nothing about it.
pub async fn version(db: &impl ConnectionTrait, id: &str) -> Result<String> {
    Ok(sealed(db, id).await?.chars().skip(3).take(12).collect())
}

pub async fn save(cx: &Cx, tx: &WriteTx, id: &str, text: &Secret) -> Result<()> {
    let key = format!("{KEY}{id}");
    let sealed = cx.secrets.seal(text.expose().as_bytes(), &place(id))?;
    let old = settings::Entity::delete_many().filter(settings::Column::Key.eq(&*key));
    old.exec(&**tx).await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(json!(sealed)))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

fn check(text: &Secret) -> Result<()> {
    if text.expose().len() > LARGEST {
        return Err(Error::invalid("content", "A file can have at most 256 KB. Use a volume."));
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub struct CreateFile {
    id: String,
    pub service_id: String,
    pub name: String,
    pub mount_path: String,
    #[serde(with = "for_sealing")]
    pub content: Secret,
}

impl CreateFile {
    pub fn new(
        service_id: impl Into<String>,
        name: impl Into<String>,
        mount_path: impl Into<String>,
        content: Secret,
    ) -> Self {
        Self {
            id: new_id("vol"),
            service_id: service_id.into(),
            name: name.into(),
            mount_path: mount_path.into(),
            content,
        }
    }

    async fn row(&self, tx: &WriteTx) -> Result<volumes::Model> {
        check(&self.content)?;
        let row = volumes::Model {
            id: self.id.clone(),
            service_id: self.service_id.clone(),
            name: clean_name(&self.name)?,
            mount_path: clean_path(&self.mount_path)?,
            kind: VolumeKind::File,
            marker_id: None,
            deleted_at: None,
        };
        check_free(tx, &row).await?;
        Ok(row)
    }
}

register_action!(CreateFile);

#[async_trait]
impl Action for CreateFile {
    const NAME: &'static str = "volumes.create_file";
    const PERMISSION: &'static str = "volumes.create";
    /// It can decide what the app runs.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&Found::find_active(&**tx, &self.service_id).await?.app()?, &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        beside_folders(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let after = describe(&self.row(tx).await?);
        let warnings = vec![WHEN.to_owned(), "The app can read this file, not change it.".into()];
        Ok(Change { after, warnings, ..Default::default() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        vec![("content", self.content.clone())]
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = self.row(tx).await?;
        save(cx, tx, &self.id, &self.content).await?;
        let expects = describe(&row);
        let new = volumes::ActiveModel::from(row).reset_all();
        volumes::Entity::insert(new).exec_without_returning(&**tx).await?;
        let args = json!({ "service_id": self.service_id, "id": self.id });
        let undo = Undo::Run { action: DeleteVolume::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Replaces the text of a file. Its name and place change like those of a volume.
#[derive(Serialize, Deserialize)]
pub struct WriteConfigFile {
    pub service_id: String,
    pub id: String,
    #[serde(with = "for_sealing")]
    pub content: Secret,
}

impl WriteConfigFile {
    async fn find(&self, tx: &WriteTx) -> Result<(Found, volumes::Model)> {
        let (found, row) = find(tx, &self.service_id, &self.id).await?;
        if row.kind != VolumeKind::File {
            return Err(Error::not_found("file"));
        }
        Ok((found, row))
    }
}

register_action!(WriteConfigFile);

#[async_trait]
impl Action for WriteConfigFile {
    const NAME: &'static str = "volumes.write_file";
    const PERMISSION: &'static str = "volumes.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.find(tx).await?.0, &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        beside_folders(tx, &self.service_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check(&self.content)?;
        let (_, row) = self.find(tx).await?;
        let mut before = describe(&row);
        before["version"] = json!(version(&**tx, &self.id).await?);
        let mut after = before.clone();
        after["version"] = json!("new");
        Ok(Change { before, after, warnings: vec![WHEN.to_owned()] })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        vec![("content", self.content.clone())]
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (_, row) = self.find(tx).await?;
        let old = content(cx, &**tx, &self.id).await?;
        save(cx, tx, &self.id, &self.content).await?;
        let args = json!({
            "service_id": self.service_id, "id": self.id, "content": old.expose(),
        });
        let mut expects = describe(&row);
        expects["version"] = json!(version(&**tx, &self.id).await?);
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}
