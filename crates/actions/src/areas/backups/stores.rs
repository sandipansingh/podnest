//! The places that keep backups, such as a bucket or a folder on another machine.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, backup_stores, backups, jobs},
    kinds::{BackupState, JobState, StoreKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, ModelTrait, PaginatorTrait, QueryFilter,
    },
};
use podnest_integrations::{Kind, ProviderInfo, all, backup_stores::BackupStore, open_with};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ON_THIS_SERVER, REMOVE, is_named, team_target};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, instance_team, mark, register_action};

/// What a person filled in, by the field's id. In a change, empty removes a field.
pub type Fields = BTreeMap<String, Option<Secret>>;
type Filled = BTreeMap<String, Secret>;

/// The provider's name in `podnest_integrations`, with its fields.
pub fn provider(kind: StoreKind) -> Result<ProviderInfo> {
    let id = serde_json::to_value(kind).internal()?;
    let found = all().into_iter().find(|one| one.kind == Kind::BackupStores && id == one.id);
    found.ok_or_else(|| Error::not_found("provider"))
}

/// The opened settings, with the secret ones. Never show those; `provider` tells which they are.
pub fn settings(secrets: &SecretBox, row: &backup_stores::Model) -> Result<Filled> {
    let plain = secrets.open(row.settings_sealed.as_str(), &place(&row.id))?;
    serde_json::from_slice(&plain).internal()
}

fn seal(secrets: &SecretBox, id: &str, settings: &Filled) -> Result<String> {
    let plain: BTreeMap<_, _> = settings.iter().map(|(name, one)| (name, one.expose())).collect();
    secrets.seal(&serde_json::to_vec(&plain).internal()?, &place(id))
}

fn place(id: &str) -> String {
    format!("backup_stores:{id}")
}

/// Opens a store. Only one of the first team, which owns the install, may be in a private network.
pub async fn open(
    db: &impl ConnectionTrait,
    secrets: &SecretBox,
    row: &backup_stores::Model,
) -> Result<Box<dyn BackupStore>> {
    let first_team = row.team_id == instance_team(db).await?;
    open_with(provider(row.kind)?.id, settings(secrets, row)?.into_iter().collect(), first_team)
}

/// Whether the provider accepts these settings. It does not connect.
async fn check(tx: &WriteTx, team_id: &str, kind: StoreKind, settings: &Filled) -> Result<()> {
    let provider = provider(kind)?;
    let known = |name: &&String| provider.fields.iter().any(|field| field.id == **name);
    if let Some(name) = settings.keys().find(|name| !known(name)) {
        return Err(Error::invalid(name, format!("{} has no field {name}.", provider.name)));
    }
    let settings = settings.clone().into_iter().collect();
    let first_team = team_id == instance_team(&**tx).await?;
    open_with::<dyn BackupStore>(provider.id, settings, first_team).map(drop)
}

/// A folder of the server is only for those who control the server.
async fn needs(tx: &WriteTx, kind: StoreKind) -> Result<Vec<(String, Target)>> {
    if kind != StoreKind::Local {
        return Ok(Vec::new());
    }
    let team = instance_team(&**tx).await?;
    let target = Target { id: None, ..team_target(&team, "server", "") };
    Ok(vec![("servers.mount".to_owned(), target)])
}

fn filled(fields: &Fields) -> Filled {
    let filled = |(name, value): (&String, &Option<Secret>)| Some((name.clone(), value.clone()?));
    fields.iter().filter_map(filled).collect()
}

pub(super) async fn find(tx: &WriteTx, id: &str) -> Result<backup_stores::Model> {
    let row = backup_stores::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found("place for backups"))
}

pub(super) fn target(row: &backup_stores::Model) -> Target {
    team_target(&row.team_id, "place for backups", &row.id)
}

fn describe(row: &backup_stores::Model) -> Value {
    json!({ "name": row.name, "kind": row.kind, "settings_mark": mark(&row.settings_sealed) })
}

/// Saves a store of the team. It does not connect.
#[derive(Serialize, Deserialize)]
pub struct CreateStore {
    id: String,
    pub team_id: String,
    pub kind: StoreKind,
    pub name: String,
    #[serde(with = "fields")]
    pub settings: Fields,
}

impl CreateStore {
    pub fn new(team_id: String, kind: StoreKind, name: String, settings: Fields) -> Self {
        Self { id: new_id("bst"), team_id, kind, name, settings }
    }
}

register_action!(CreateStore);

#[async_trait]
impl Action for CreateStore {
    const NAME: &'static str = "backups.stores.create";
    const PERMISSION: &'static str = "backups.create";
    /// Data goes there.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(team_target(&self.team_id, "place for backups", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, self.kind).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check(tx, &self.team_id, self.kind, &filled(&self.settings)).await?;
        let after = json!({ "name": clean_name(&self.name)?, "kind": self.kind });
        let local = self.kind == StoreKind::Local;
        let warnings = local.then(|| ON_THIS_SERVER.to_owned()).into_iter().collect();
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = backup_stores::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            kind: Set(self.kind),
            name: Set(clean_name(&self.name)?),
            settings_sealed: Set(seal(&cx.secrets, &self.id, &filled(&self.settings))?.into()),
        };
        let row = row.insert(&**tx).await?;
        let undo = Undo::Run {
            action: DeleteStore::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&row),
        };
        Ok((Ref { id: row.id }, undo))
    }
}

/// Brings a deleted store back as it was.
#[derive(Serialize, Deserialize)]
pub struct PutBackStore(CreateStore);

register_action!(PutBackStore);

#[async_trait]
impl Action for PutBackStore {
    // The bin finds deleted things by this ending.
    const NAME: &'static str = "backups.stores.restore";
    const PERMISSION: &'static str = "backups.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.0.target(tx).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.0.needs(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.0.preview(tx).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        self.0.apply(cx, tx).await
    }
}

/// Changes a store. What is empty stays as it is.
#[derive(Serialize, Deserialize)]
pub struct ChangeStore {
    pub id: String,
    pub name: Option<String>,
    /// Only the fields that change.
    #[serde(with = "fields")]
    pub settings: Fields,
}

register_action!(ChangeStore);

#[async_trait]
impl Action for ChangeStore {
    const NAME: &'static str = "backups.stores.change";
    const PERMISSION: &'static str = "backups.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target(&row))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        needs(tx, find(tx, &self.id).await?.kind).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let mut after = json!({});
        let mut warnings = Vec::new();
        if let Some(name) = &self.name {
            after["name"] = json!(clean_name(name)?);
        }
        if !self.settings.is_empty() {
            after["changed_settings"] = json!(self.settings.keys().collect::<Vec<_>>());
            let count = count_backups(&**tx, &self.id).await?;
            if count > 0 {
                warnings.push(format!(
                    "{count} backups are saved there. If this leads to another place, they can no \
                     longer be restored."
                ));
            }
        }
        Ok(Change { before: self.before(&row), after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = find(tx, &self.id).await?;
        let mut undo = Self {
            id: self.id.clone(),
            name: self.name.as_ref().map(|_| old.name.clone()),
            settings: Fields::new(),
        };
        let mut row = old.clone().into_active_model();
        if let Some(name) = &self.name {
            row.name = Set(clean_name(name)?);
        }
        if !self.settings.is_empty() {
            let mut settings = settings(&cx.secrets, &old)?;
            undo.settings = settings.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
            self.check_secrets(old.kind, &settings)?;
            for (field, value) in &self.settings {
                match value {
                    Some(value) => settings.insert(field.clone(), value.clone()),
                    None => settings.remove(field),
                };
                undo.settings.entry(field.clone()).or_default();
            }
            check(tx, &old.team_id, old.kind, &settings).await?;
            row.settings_sealed = Set(seal(&cx.secrets, &old.id, &settings)?.into());
        }
        let row = row.update(&**tx).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            expects: undo.before(&row),
            args: serde_json::to_value(undo).internal()?,
        };
        Ok((Ref { id: row.id }, undo))
    }
}

impl ChangeStore {
    /// Only what this change touches, so that undo refuses exactly when that was changed since.
    fn before(&self, row: &backup_stores::Model) -> Value {
        let mut before = json!({});
        if self.name.is_some() {
            before["name"] = json!(row.name);
        }
        if !self.settings.is_empty() {
            before["settings_mark"] = json!(mark(&row.settings_sealed));
        }
        before
    }

    /// Whoever changes the address could have the saved password sent to a server of their own. So
    /// the secrets must be filled in again together with any other field.
    fn check_secrets(&self, kind: StoreKind, saved: &Filled) -> Result<()> {
        let provider = provider(kind)?;
        let is_secret =
            |name: &str| provider.fields.iter().any(|field| field.id == name && field.secret);
        let moves = self
            .settings
            .iter()
            .any(|(name, value)| !is_secret(name) && value.as_ref() != saved.get(name));
        let kept = |name: &&String| is_secret(name) && !self.settings.contains_key(*name);
        match saved.keys().find(kept) {
            Some(name) if moves => Err(Error::invalid(
                name,
                "Fill in the secret fields again too. Otherwise a changed address could be used \
                 to find out what is saved in them.",
            )),
            _ => Ok(()),
        }
    }
}

async fn count_backups(db: &impl ConnectionTrait, store_id: &str) -> Result<u64> {
    let rows = backups::Entity::find().filter(backups::Column::StoreId.eq(store_id));
    Ok(rows.count(db).await?)
}

/// The backups there that failed. Fails if there is another one, or if one is still worked on.
async fn only_failed(tx: &WriteTx, store_id: &str) -> Result<Vec<backups::Model>> {
    let rows = backups::Entity::find().filter(backups::Column::StoreId.eq(store_id));
    let rows = rows.all(&**tx).await?;
    if rows.iter().any(|row| row.state != BackupState::Failed) {
        return Err(Error::conflict("There are still backups in it. Delete them first."));
    }
    if rows.is_empty() {
        return Ok(rows);
    }
    let open = jobs::Entity::find()
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .all(&**tx)
        .await?;
    // One that is being deleted cannot be deleted in a place that does not work.
    let open = open.into_iter().map(|job| job.payload.0).filter(|job| job["handler"] != REMOVE);
    let open: Vec<_> = open.collect();
    if rows.iter().any(|row| is_named(&open, &row.id)) {
        return Err(Error::conflict("A backup there is still being made. Try again later."));
    }
    Ok(rows)
}

/// Forgets a store that is no longer used, and the backups that failed there. Nothing in it changes.
#[derive(Serialize, Deserialize)]
pub struct DeleteStore {
    pub id: String,
}

register_action!(DeleteStore);

#[async_trait]
impl Action for DeleteStore {
    const NAME: &'static str = "backups.stores.delete";
    const PERMISSION: &'static str = "backups.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target(&row))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&find(tx, &self.id).await?);
        let plans = backup_plans::Entity::find()
            .filter(backup_plans::Column::StoreId.eq(&self.id))
            .count(&**tx)
            .await?;
        if plans > 0 {
            return Err(Error::conflict(
                "A backup plan still uses this place, counting the bin. Change or delete the plan \
                 first.",
            ));
        }
        let warnings = match only_failed(tx, &self.id).await?.len() {
            0 => Vec::new(),
            1 => vec!["The backup that failed there leaves the list too.".to_owned()],
            count => vec![format!("The {count} backups that failed there leave the list too.")],
        };
        Ok(Change { before, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let again = PutBackStore(CreateStore {
            id: row.id.clone(),
            team_id: row.team_id.clone(),
            kind: row.kind,
            name: row.name.clone(),
            settings: settings(&cx.secrets, &row)?
                .into_iter()
                .map(|(name, value)| (name, Some(value)))
                .collect(),
        });
        for failed in only_failed(tx, &row.id).await? {
            failed.delete(&**tx).await?;
        }
        row.delete(&**tx).await?;
        let undo = Undo::Run {
            action: PutBackStore::NAME,
            args: serde_json::to_value(again).internal()?,
            expects: Value::Null,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Keeps the real values. What it writes is always sealed right after.
mod fields {
    use std::collections::BTreeMap;

    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serializer};

    use super::Fields;

    pub fn serialize<S: Serializer>(fields: &Fields, to: S) -> Result<S::Ok, S::Error> {
        to.collect_map(fields.iter().map(|(k, v)| (k, v.as_ref().map(Secret::expose))))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Fields, D::Error> {
        BTreeMap::deserialize(from)
    }
}
