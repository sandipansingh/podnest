//! Another version of a database's program, an empty database, and the way back from both.
//!
//! A new main version cannot read the files of an old one. So `engine` copies the data into a new
//! volume with the new version, and changes nothing if that does not work. Then the new volume
//! counts, and the old one goes into the bin as it is, together with what is needed to start it
//! again. Going back is the same exchange in the other direction.

use podnest_db::{
    entities::{jobs, settings},
    kinds::{BackupReason, JobState},
    sea_orm::QueryOrder,
};

use super::*;
use crate::areas::{
    audit::KEPT_MS,
    backups::{self, NewBackup, Subject},
    moves::is_moving,
};

/// The handler of the job in `engine`.
pub const UPGRADE: &str = "databases.upgrade";
/// Together with the ID of a volume, the key of its `Before`.
const KEY: &str = "database_before:";
const MOVING: &str = "It is moving to another server. Try again when it is there.";

/// What a volume in the bin was used with.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Before {
    version: String,
    image: Option<String>,
    options: Options,
    /// Sealed for the same place as the one of now.
    password: Option<String>,
}

/// The payload of the job.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Upgrade {
    pub service_id: String,
    /// The new one.
    pub volume_id: String,
    /// The backup that is made first.
    pub before_id: String,
    pub version: String,
    pub image: Option<String>,
}

/// The numbers at the beginning of a version, such as 8 and 4 in `8.4-oracle`.
fn numbers(version: &str) -> Vec<u32> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let end = version.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(version.len());
    version[..end].split('.').map_while(|part| part.parse().ok()).collect()
}

/// Whether data of one version can go into the other. Two that only say the same number count as
/// equal, such as `17` and `17.2`.
fn is_not_older(from: &str, to: &str) -> bool {
    let (from, to) = (numbers(from), numbers(to));
    !from.is_empty() && !to.is_empty() && {
        let both = from.len().min(to.len());
        to[..both] >= from[..both]
    }
}

/// The versions that a person can choose for this database, the recommended one first.
pub fn newer(engine: &str, version: &str) -> Result<Vec<&'static str>> {
    let engine = input::engine(engine)?;
    if engine.is_file() {
        return Ok(Vec::new());
    }
    Ok(engine
        .versions()
        .iter()
        .copied()
        .filter(|to| is_not_older(version, to) && !is_not_older(to, version))
        .collect())
}

/// How a database can go back to what it was before its last update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WayBack {
    pub volume_id: String,
    pub version: String,
    pub image: Option<String>,
    /// When the update was. What was saved later is not in the old volume.
    pub since: i64,
    pub until: i64,
}

/// What a person can do about the version of a database.
#[derive(Clone, Debug)]
pub struct Versions {
    pub target: Target,
    pub version: String,
    pub newer: Vec<&'static str>,
    pub way_back: Option<WayBack>,
}

pub async fn versions(db: &impl ConnectionTrait, service_id: &str) -> Result<Versions> {
    let found = find_active(db, service_id).await?;
    let newer = newer(&found.database.engine, &found.database.version)?;
    let way_back = way_back(db, &found.service).await?;
    Ok(Versions { target: found.target(), version: found.database.version, newer, way_back })
}

async fn before(db: &impl ConnectionTrait, volume_id: &str) -> Result<Option<Before>> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{KEY}{volume_id}")))
        .one(db)
        .await?;
    let value = row.and_then(|row| row.value);
    value.map(|value| serde_json::from_value(value.0).internal()).transpose()
}

pub async fn way_back(
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<Option<WayBack>> {
    let old = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(&service.id))
        .filter(volumes::Column::Kind.eq(VolumeKind::Volume))
        .filter(volumes::Column::DeletedAt.is_not_null())
        .order_by_desc(volumes::Column::DeletedAt)
        .all(db)
        .await?;
    for row in old {
        if let (Some(since), Some(before)) = (row.deleted_at, before(db, &row.id).await?) {
            let Before { version, image, .. } = before;
            let until = since + KEPT_MS;
            return Ok(Some(WayBack { volume_id: row.id, version, image, since, until }));
        }
    }
    Ok(None)
}

/// The volume that a database uses, or used when it went into the bin. Others in the bin are from
/// before an update.
pub async fn volume_in_use(
    db: &impl ConnectionTrait,
    service: &services::Model,
) -> Result<volumes::Model> {
    let all = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(&service.id))
        .filter(volumes::Column::Kind.eq(VolumeKind::Volume))
        .all(db)
        .await?;
    for volume in all {
        let here = volume.deleted_at.is_none() || volume.deleted_at == service.deleted_at;
        if here && before(db, &volume.id).await?.is_none() {
            return Ok(volume);
        }
    }
    Err(Error::conflict("The volume of this database is missing."))
}

fn sealed_password(database: &databases::Model) -> Option<String> {
    database.password_sealed.as_ref().map(|sealed| sealed.as_str().to_owned())
}

/// Puts another volume in the place of the one of now, which goes into the bin with all that is
/// needed to come back. Returns the ID of that one.
async fn exchange(
    cx: &Cx,
    tx: &WriteTx,
    service: services::Model,
    database: databases::Model,
    to: volumes::Model,
    with: Before,
) -> Result<String> {
    let mut settings = Settings::read(&service)?;
    let old = volume_in_use(&**tx, &service).await?;
    let old_id = old.id.clone();
    let kept = Before {
        version: database.version.clone(),
        image: settings.limits.image.take(),
        options: std::mem::take(&mut settings.limits.options),
        password: sealed_password(&database),
    };
    for volume in [&old_id, &to.id] {
        let key = format!("{KEY}{volume}");
        settings::Entity::delete_many().filter(settings::Column::Key.eq(key)).exec(&**tx).await?;
    }
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(format!("{KEY}{old_id}")),
        value: Set(Some(Json(serde_json::to_value(kept).internal()?))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;

    let mut old = old.into_active_model();
    old.deleted_at = Set(Some(cx.clock.now_ms()));
    old.update(&**tx).await?;
    let mut to = to.into_active_model();
    to.deleted_at = Set(None);
    to.update(&**tx).await?;

    settings.limits.image = with.image;
    settings.limits.options = with.options;
    settings.save(tx, service).await?;

    // The old volume may still know an older password. Then the usual change of a password follows.
    let newest = database.next_password_sealed.clone().or(database.password_sealed.clone());
    let knows = with.password.map(podnest_db::values::Sealed::from);
    let mut row = database.into_active_model();
    row.version = Set(with.version);
    row.next_password_sealed = Set(newest.filter(|newest| Some(newest) != knows.as_ref()));
    row.password_sealed = Set(knows);
    row.update(&**tx).await?;
    Ok(old_id)
}

/// Fails while something else works with the volume of a database.
async fn check_free(tx: &WriteTx, id: &str) -> Result<()> {
    let jobs = backups::open_jobs(&**tx).await?;
    if jobs.iter().any(|job| job["handler"] == UPGRADE && job["service_id"] == *id) {
        return Err(Error::conflict("An update of this database is still running."));
    }
    if is_moving(&**tx, id).await? {
        return Err(Error::conflict(MOVING));
    }
    // Otherwise a backup would go into the other volume, or hold other data than people believe.
    let others = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(id))
        .filter(jobs::Column::Kind.is_in([JobKind::Restore, JobKind::Backup]))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(&**tx)
        .await?;
    if others.iter().any(|job| job.kind == JobKind::Restore) {
        return Err(Error::conflict("Wait until its backup is restored."));
    }
    if others.iter().any(|job| job.payload.0["handler"] == backups::MAKE) {
        return Err(Error::conflict("Wait until its backup is made."));
    }
    Ok(())
}

/// Starts it again with what is saved now, also if `engine` would see no difference, such as another
/// volume or certificate.
pub(super) async fn start_again(cx: &Cx, tx: &WriteTx, id: &str) -> Result<()> {
    let service = find_active(&**tx, id).await?.service;
    let mut settings = Settings::read(&service)?;
    // `engine` only sees that it must restart if this is another time than before.
    let after_last = settings.restarted_at.map_or(0, |last| last + 1);
    settings.restarted_at = Some(cx.clock.now_ms().max(after_last));
    let service = settings.save(tx, service).await?;
    apply_later(cx, tx, &service).await
}

/// Updates a database to a newer version, through a fresh backup.
#[derive(Serialize, Deserialize)]
pub struct UpgradeDatabase {
    pub id: String,
    pub version: String,
    /// In place of the official one, and made for the new version.
    pub image: Option<String>,
    /// Where the backup from before goes.
    pub store_id: String,
    volume_id: String,
    backup_id: String,
}

impl UpgradeDatabase {
    pub fn new(
        id: impl Into<String>,
        version: impl Into<String>,
        image: Option<String>,
        store_id: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            version: version.into(),
            image,
            store_id: store_id.into(),
            volume_id: new_id("vol"),
            backup_id: new_id("bak"),
        }
    }
}

register_action!(UpgradeDatabase);

#[async_trait]
impl Action for UpgradeDatabase {
    const NAME: &'static str = "databases.upgrade";
    const PERMISSION: &'static str = "databases.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(vec![("backups.create".to_owned(), find_active(&**tx, &self.id).await?.target())])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let Found { service, database, project, .. } = find_active(&**tx, &self.id).await?;
        folder::must_be_a_server(&database, "updated. Its file stays the same")?;
        let to = input::version(&self.version)?;
        let settings = Settings::read(&service)?;
        if (&to, &self.image) == (&database.version, &settings.limits.image) {
            return Err(Error::conflict("The database has this version already."));
        }
        if !is_not_older(&database.version, &to) {
            return Err(Error::invalid(
                "version",
                format!(
                    "Data of version {} cannot go into {to}. Choose a newer version.",
                    database.version
                ),
            ));
        }
        let limits = Limits { image: self.image.clone(), ..settings.limits.clone() };
        input::limits(&limits)?;
        let mut now = spec(&service, &database, &self.volume_id, Secret::default(), None)?;
        now.version = to.clone();
        let engine = input::engine(&database.engine)?;
        engine.container(&now)?;
        input::image_fits(&*engine, &now, self.image.as_deref())?;
        Subject::find(&**tx, &self.id).await?.check_ready(&**tx).await?;
        let store = backups::store_of_team(&**tx, &self.store_id, &project.team_id).await?;
        if is_moving(&**tx, &self.id).await? {
            return Err(Error::conflict(MOVING));
        }
        for job in backups::open_jobs(&**tx).await? {
            if job["handler"] != UPGRADE {
                continue;
            }
            if job["service_id"] == *self.id {
                return Err(Error::conflict("An update of this database is already running."));
            }
            // It can take hours, and other teams need the server too.
            let Some(id) = job["service_id"].as_str() else { continue };
            let Ok(other) = find(&**tx, id).await else { continue };
            if other.project.team_id == project.team_id
                && other.service.server_id == service.server_id
            {
                return Err(Error::conflict(
                    "Another database of your team is being updated on this server. Try again when \
                     that is done.",
                ));
            }
        }
        let mut warnings = vec![
            "Podnest first makes a backup and tries it with the new version, while the database runs. \
             Then the database is offline until all its data is copied. That takes about as long as \
             making a backup and restoring it."
                .to_owned(),
            format!(
                "If anything fails, version {} goes on with all its data. After the update, you can \
                 go back for 7 days, but without what was saved in between.",
                database.version
            ),
            "Check first that your apps work with the new version.".to_owned(),
        ];
        if settings.limits.image.is_some() && self.image.is_none() {
            warnings.push(
                "The official image takes the place of your own one, so its extensions are gone."
                    .to_owned(),
            );
        }
        Ok(Change {
            before: json!({ "version": database.version, "image": settings.limits.image }),
            after: json!({ "version": to, "image": self.image, "backup_in": store.name }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = find_active(&**tx, &self.id).await?.service;
        let version = input::version(&self.version)?;
        let old = volume_in_use(&**tx, &service).await?;
        let now = cx.clock.now_ms();
        let backup = NewBackup {
            service_id: self.id.clone(),
            part: None,
            store_id: self.store_id.clone(),
            plan_id: None,
            reason: BackupReason::BeforeUpdate,
            expires_at: Some(now + KEPT_MS),
        };
        backups::insert_only(tx, &self.backup_id, backup).await?;
        let upgrade = Upgrade {
            service_id: self.id.clone(),
            volume_id: self.volume_id.clone(),
            before_id: self.backup_id.clone(),
            version: version.clone(),
            image: self.image.clone(),
        };
        let mut payload = serde_json::to_value(upgrade).internal()?;
        payload["handler"] = json!(UPGRADE);
        payload["trial"] = json!(backups::trial_of(&self.backup_id));
        let job = NewJob {
            kind: JobKind::Upgrade,
            payload,
            server_id: service.server_id.clone(),
            group_key: Some(service.id.clone()),
            run_at_ms: now,
        };
        queue::enqueue(tx, job).await?;
        let undo = Undo::Run {
            action: GoBackToVersion::NAME,
            args: json!({ "id": self.id, "volume_id": old.id }),
            expects: json!({ "version": version, "image": self.image }),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

impl Upgrade {
    /// The row of the new volume. It is in the bin until its data is complete, so that it goes away
    /// by itself if engine is killed for good.
    pub async fn save_volume(&self, cx: &Cx, tx: &WriteTx) -> Result<volumes::Model> {
        let service = find_active(&**tx, &self.service_id).await?.service;
        if let Some(row) = volumes::Entity::find_by_id(&self.volume_id).one(&**tx).await? {
            return Ok(row);
        }
        let old = volume_in_use(&**tx, &service).await?;
        let row = volumes::ActiveModel {
            id: Set(self.volume_id.clone()),
            service_id: Set(service.id),
            name: Set(old.name),
            mount_path: Set(old.mount_path),
            kind: Set(VolumeKind::Volume),
            deleted_at: Set(Some(cx.clock.now_ms())),
            ..Default::default()
        };
        Ok(row.insert(&**tx).await?)
    }

    /// From now on the new version counts, with the volume that `engine` has filled.
    pub async fn finish(&self, cx: &Cx, tx: &WriteTx) -> Result<()> {
        let Found { service, database, .. } = find_active(&**tx, &self.service_id).await?;
        let to = volumes::Entity::find_by_id(&self.volume_id).one(&**tx).await?;
        let to = to.ok_or_else(|| Error::conflict("Its new volume was removed meanwhile."))?;
        let with = Before {
            version: self.version.clone(),
            image: self.image.clone(),
            options: Settings::read(&service)?.limits.options,
            password: sealed_password(&database),
        };
        exchange(cx, tx, service, database, to, with).await?;
        Ok(())
    }

    /// Takes `finish` back, if the new version does not even start.
    pub async fn take_back(&self, cx: &Cx, tx: &WriteTx, old_volume_id: &str) -> Result<()> {
        let Found { service, database, .. } = find(&**tx, &self.service_id).await?;
        let missing = || Error::conflict("The volume from before the update is gone.");
        let to = volumes::Entity::find_by_id(old_volume_id).one(&**tx).await?;
        let with = before(&**tx, old_volume_id).await?.ok_or_else(missing)?;
        exchange(cx, tx, service, database, to.ok_or_else(missing)?, with).await?;
        Ok(())
    }

    /// Leaves the rest to an ordinary change. For an update that was interrupted after `finish`.
    pub async fn apply_later(&self, cx: &Cx, tx: &WriteTx) -> Result<()> {
        let service = find_active(&**tx, &self.service_id).await?.service;
        super::apply_later(cx, tx, &service).await
    }

    /// Forgets the new volume, after `engine` has removed it.
    pub async fn forget_volume(&self, tx: &WriteTx) -> Result<()> {
        volumes::Entity::delete_many()
            .filter(volumes::Column::Id.eq(&self.volume_id))
            .filter(volumes::Column::DeletedAt.is_not_null())
            .exec(&**tx)
            .await?;
        settings::Entity::delete_many()
            .filter(settings::Column::Key.eq(format!("{KEY}{}", self.volume_id)))
            .exec(&**tx)
            .await?;
        Ok(())
    }
}

/// Goes back to the version and the data from right before an update. The data of now goes into the
/// bin, so this can be undone too.
#[derive(Serialize, Deserialize)]
pub struct GoBackToVersion {
    pub id: String,
    pub volume_id: String,
}

impl GoBackToVersion {
    async fn find(&self, tx: &WriteTx) -> Result<(Found, volumes::Model, Before)> {
        let found = find_active(&**tx, &self.id).await?;
        let over =
            || Error::conflict("The data from before the update is gone, so there is no way back.");
        let row = volumes::Entity::find_by_id(&self.volume_id).one(&**tx).await?;
        let row = row
            .filter(|row| row.service_id == self.id && row.deleted_at.is_some())
            .ok_or_else(over)?;
        let before = before(&**tx, &row.id).await?.ok_or_else(over)?;
        Ok((found, row, before))
    }
}

register_action!(GoBackToVersion);

#[async_trait]
impl Action for GoBackToVersion {
    const NAME: &'static str = "databases.go_back";
    const PERMISSION: &'static str = "databases.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (Found { service, database, .. }, row, before) = self.find(tx).await?;
        check_free(tx, &self.id).await?;
        Ok(Change {
            before: json!({
                "version": database.version,
                "image": Settings::read(&service)?.limits.image,
            }),
            after: json!({
                "version": before.version,
                "image": before.image,
                "data_from": row.deleted_at,
            }),
            warnings: vec![
                "All data goes back to how it was before that change. What was saved later \
                 is not in it, but Podnest keeps it for 7 days."
                    .to_owned(),
                "The database restarts, so apps lose it for a moment.".to_owned(),
            ],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (Found { service, database, .. }, row, before) = self.find(tx).await?;
        let expects = json!({ "version": before.version, "image": before.image });
        let volume_id = exchange(cx, tx, service, database, row, before).await?;
        start_again(cx, tx, &self.id).await?;
        let args = json!({ "id": self.id, "volume_id": volume_id });
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

/// Gives a database a new, empty volume. The one of now goes into the bin, so this can be undone.
#[derive(Serialize, Deserialize)]
pub struct EmptyDatabase {
    pub id: String,
    volume_id: String,
}

impl EmptyDatabase {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), volume_id: new_id("vol") }
    }
}

register_action!(EmptyDatabase);

#[async_trait]
impl Action for EmptyDatabase {
    const NAME: &'static str = "databases.empty";
    // Apps lose all their data, as if the database was deleted.
    const PERMISSION: &'static str = "databases.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let Found { service, database, .. } = find_active(&**tx, &self.id).await?;
        folder::must_be_a_server(&database, "emptied. Delete its tables from an app")?;
        check_free(tx, &self.id).await?;
        // Also right after it was emptied. A second time would hide the data behind an empty volume.
        let volume = volume_in_use(&**tx, &service).await?;
        if volume.marker_id.is_none() {
            return Err(Error::conflict(
                "This database has not started yet, so it is still empty.",
            ));
        }
        let mut warnings = vec![
            "All its data is gone for the apps, also users, extensions and other databases that \
             somebody made in it. Its address, password and settings stay."
                .to_owned(),
            "You can bring the data back for 7 days. Until then it still takes space on the server."
                .to_owned(),
            "The database restarts, so apps lose it for a moment. Many apps make their tables only \
             when they start, so restart them afterwards."
                .to_owned(),
        ];
        warnings.extend(apps::warning(tx, &self.id, "These are connected to it:").await?);
        Ok(Change {
            before: json!({ "volume_id": volume.id }),
            after: json!({ "volume_id": self.volume_id }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let Found { service, database, .. } = find_active(&**tx, &self.id).await?;
        let old = volume_in_use(&**tx, &service).await?;
        let empty = volumes::ActiveModel {
            id: Set(self.volume_id.clone()),
            service_id: Set(service.id.clone()),
            name: Set(old.name),
            mount_path: Set(old.mount_path),
            kind: Set(VolumeKind::Volume),
            // Only one can be in use, so it takes its place in `exchange`.
            deleted_at: Set(Some(cx.clock.now_ms())),
            ..Default::default()
        };
        let empty = empty.insert(&**tx).await?;
        let limits = Settings::read(&service)?.limits;
        let expects = json!({ "version": database.version, "image": limits.image });
        let same = Before {
            version: database.version.clone(),
            image: limits.image,
            options: limits.options,
            password: sealed_password(&database),
        };
        let volume_id = exchange(cx, tx, service, database, empty, same).await?;
        start_again(cx, tx, &self.id).await?;
        let args = json!({ "id": self.id, "volume_id": volume_id });
        Ok((
            Ref { id: self.id.clone() },
            Undo::Run { action: GoBackToVersion::NAME, args, expects },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_versions_are_offered() {
        for (from, to) in
            [("17", "18"), ("17-alpine", "17"), ("8.4", "26.10"), ("v0.24.32", "v0.24.33")]
        {
            assert!(is_not_older(from, to), "{from} {to}");
        }
        for (from, to) in [("18", "17"), ("8.4", "8.0"), ("latest", "9"), ("9", "latest")] {
            assert!(!is_not_older(from, to), "{from} {to}");
        }
        assert_eq!(newer("postgres", "17-alpine").unwrap(), ["18", "19"]);
        assert_eq!(newer("mysql", "8.4").unwrap(), ["9.7", "26.10"]);
        assert!(newer("sqlite", "3").unwrap().is_empty());
        assert!(newer("keydb", "latest").unwrap().is_empty());
    }
}
