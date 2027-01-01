//! What a version was made with, as it was saved then.

use podnest_core::{OrInternal, new_id};
use podnest_db::{
    WriteTx,
    entities::{env_vars, services, settings},
    kinds::{DeployState, SourceKind, VolumeKind},
    sea_orm::{ActiveValue::Set, QuerySelect, TransactionTrait, sea_query::OnConflict},
    values::Json,
};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use super::*;
use crate::areas::{
    compose::StackSettings,
    deploys::scopes,
    gpu, host_network,
    services::SourceSpec,
    volumes::{self, file_content, owner_text},
};

/// Both are in `settings`, followed by the ID of the deploy, a `:` and the ID of its service. What
/// ends in the ID of a service goes when the service leaves the bin for good.
const ASKED: &str = "asked_with:";
const STORAGE: &str = "storage_of:";
/// Of each service, besides the live one. More than the versions whose images are kept.
pub(super) const NOTES_KEPT: u64 = 20;

/// What was saved when a deploy began.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Asked {
    /// Those of an app.
    pub app: Option<Value>,
    /// Those of a Compose project, by name.
    pub stack: Option<BTreeMap<String, Value>>,
    /// Marks of a project's own files.
    pub compose_file: Option<String>,
    pub other_files: Option<String>,
    pub source: BTreeMap<String, Value>,
    pub env: BTreeMap<String, Var>,
    /// Since when an app was in the server's own network, see `host_network`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_network: Option<String>,
}

/// An env var without its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Var {
    pub id: String,
    /// Where its value is, if it is not in Podnest.
    pub place: Option<Value>,
}

impl Asked {
    pub async fn now(
        cx: &Cx,
        db: &impl ConnectionTrait,
        found: &Found,
        env: &DeployEnv,
    ) -> Result<Self> {
        let service = &found.service;
        let mut asked = Self::default();
        if service.kind == ServiceKind::App {
            asked.app = Some(service.settings.0.clone());
            asked.host_network = host_network::since(db, &service.id).await?;
        } else {
            let stack = StackSettings::read(&service.settings.0)?;
            asked.stack = Some(BTreeMap::from([
                ("path".to_owned(), json!(stack.path)),
                ("web".to_owned(), json!(stack.web)),
                ("open_ports".to_owned(), json!(stack.open_ports)),
                ("base_images".to_owned(), json!(stack.base_images)),
                ("memory_mb".to_owned(), json!(stack.memory_mb)),
                ("timeout_seconds".to_owned(), json!(stack.timeout_seconds)),
                ("swarm".to_owned(), json!(stack.swarm)),
            ]));
            // Without it, the file comes from Git.
            if stack.sealed.is_some() {
                let content = stack.open(cx, &service.id)?;
                let pasted = Some(content.compose.expose()).filter(|text| !text.is_empty());
                asked.compose_file = pasted.map(|text| mark([text]));
                let others = content.files.iter().chain(&content.raw);
                asked.other_files =
                    Some(mark(others.flat_map(|(path, text)| [&**path, text.expose()])));
            }
        }
        if let Some(source) = SourceSpec::find(db, &service.id).await? {
            asked.source = source_by_name(&source);
        }
        let ids = ids_of(db, found, env).await?;
        asked.env = env
            .iter()
            .filter_map(|(name, value)| {
                Some((name.clone(), Var { id: ids.get(name)?.clone(), place: place_of(value) }))
            })
            .collect();
        Ok(asked)
    }

    pub fn place(&self, name: &str) -> Option<&Value> {
        self.env.get(name)?.place.as_ref()
    }

    /// What is different now, without the env vars.
    pub fn compare(&self, now: &Self) -> Vec<Pending> {
        let mut changes = Vec::new();
        if let (Some(old), Some(new)) = (&self.app, &now.app)
            && let (Some(old), Some(new)) = (settings_by_name(old), settings_by_name(new))
        {
            changes.extend(differences(PendingKind::Setting, &old, &new));
        }
        if let (Some(old), Some(new)) = (&self.stack, &now.stack) {
            // One that this Podnest is the first to keep is no change.
            let known = |(name, value): (&String, &Value)| {
                old.contains_key(name).then(|| (name.clone(), value.clone()))
            };
            let new = new.iter().filter_map(known).collect();
            changes.extend(differences(PendingKind::Setting, old, &new));
        }
        // Switched off, it is gone at once. Switched on, only a newer version gets it.
        if now.host_network.is_some() && now.host_network != self.host_network {
            let is = |on: bool| BTreeMap::from([("host_network".to_owned(), json!(on))]);
            changes.extend(differences(PendingKind::Setting, &is(false), &is(true)));
        }
        changes.extend(differences(PendingKind::Source, &self.source, &now.source));
        for (name, old, new) in [
            ("compose_file", &self.compose_file, &now.compose_file),
            ("other_files", &self.other_files, &now.other_files),
        ] {
            if old.is_some() && new.is_some() && old != new {
                changes.push(Pending {
                    kind: PendingKind::File,
                    name: name.to_owned(),
                    change: PendingChangeKind::Changed,
                    before: None,
                    after: None,
                    // They can hold passwords.
                    secret: true,
                    by: None,
                });
            }
        }
        changes
    }
}

/// Only what decides which code a deploy gets. The rest is about pushes and about the login, and
/// counts at once.
fn source_by_name(source: &SourceSpec) -> BTreeMap<String, Value> {
    let mut all = BTreeMap::from([
        ("kind".to_owned(), json!(source.kind)),
        ("repo".to_owned(), json!(source.repo)),
        ("branch".to_owned(), json!(source.branch)),
        ("tag_pattern".to_owned(), json!(source.tag_pattern)),
        ("root_dir".to_owned(), json!(source.root_dir)),
    ]);
    if matches!(source.kind, SourceKind::Image | SourceKind::Upload | SourceKind::Inline) {
        all.retain(|name, _| name == "kind" || name == "repo");
    }
    all.retain(|_, value| !value.is_null() && value != "");
    all
}

/// Everything about an env var but its value and how it is used, so also a kind of place that is
/// newer than this code.
fn place_of(value: &EnvValue) -> Option<Value> {
    let mut place = json!(value);
    let fields = place.as_object_mut()?;
    for own in ["value", "build_time", "secret"] {
        fields.remove(own);
    }
    (!fields.is_empty()).then_some(place)
}

/// The rows that these env vars come from. As for the values, the nearest one counts.
async fn ids_of(
    db: &impl ConnectionTrait,
    found: &Found,
    env: &DeployEnv,
) -> Result<BTreeMap<String, String>> {
    let mut ids = BTreeMap::new();
    for (scope_type, scope_id) in scopes(found) {
        let rows = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(scope_type))
            .filter(env_vars::Column::ScopeId.eq(scope_id))
            .all(db)
            .await?;
        ids.extend(rows.into_iter().map(|row| (row.name, row.id)));
    }
    ids.retain(|name, _| env.contains_key(name));
    Ok(ids)
}

/// Says whether texts are the same. Only for what is sealed, because short texts can be guessed.
fn mark<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash = Sha256::new();
    for text in texts {
        hash.update((text.len() as u64).to_be_bytes());
        hash.update(text);
    }
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What the container of a version got when it was last made. It is made again for a restart too.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    volumes: BTreeMap<String, Volume>,
    gpus: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Volume {
    name: String,
    path: String,
    /// Of the text of a config file, or of who owns the files.
    mark: Option<String>,
}

impl Storage {
    pub(super) fn compare(&self, now: &Self) -> Vec<Pending> {
        let ids: BTreeSet<&String> = self.volumes.keys().chain(now.volumes.keys()).collect();
        let mut changes = Vec::new();
        for id in ids {
            let (old, new) = (self.volumes.get(id), now.volumes.get(id));
            let change = match (old, new) {
                (None, _) => PendingChangeKind::Added,
                (_, None) => PendingChangeKind::Removed,
                (Some(old), Some(new)) if old.path == new.path && old.mark == new.mark => continue,
                _ => PendingChangeKind::Changed,
            };
            let path = |volume: Option<&Volume>| volume.map(|volume| json!(volume.path));
            let name = new.or(old).map(|volume| volume.name.clone()).unwrap_or_default();
            changes.push(Pending {
                kind: PendingKind::Volume,
                name,
                change,
                before: path(old),
                after: path(new),
                secret: false,
                by: None,
            });
        }
        let gpus = |count: u32| BTreeMap::from([("gpus".to_owned(), json!(count))]);
        changes.extend(differences(PendingKind::Setting, &gpus(self.gpus), &gpus(now.gpus)));
        changes
    }

    /// The ID of a volume with this name.
    pub(super) fn id_of(&self, name: &str) -> Option<&String> {
        self.volumes.iter().find(|(_, volume)| volume.name == name).map(|(id, _)| id)
    }
}

/// What a container that is made now gets. `engine` asks before it makes one, so that a change
/// meanwhile is seen as one that waits.
pub async fn storage_now(cx: &Cx, db: &impl ConnectionTrait, found: &Found) -> Result<Storage> {
    let mut storage = Storage::default();
    if found.service.kind != ServiceKind::App {
        return Ok(storage);
    }
    storage.gpus = gpu::wanted(db, &found.service.id).await?;
    for row in volumes::of(db, &found.service.id).await? {
        let mark = match row.kind {
            VolumeKind::File => Some(mark([file_content(cx, db, &row.id).await?.expose()])),
            _ => owner_text(&row).map(|owner| mark([&*owner])),
        };
        storage.volumes.insert(row.id, Volume { name: row.name, path: row.mount_path, mark });
    }
    Ok(storage)
}

/// Keeps what `engine` just made the container of a version with. If that is not known, it forgets
/// what it knew, because that is not true any more. An app never fails to start because of this.
pub async fn save_storage(cx: &Cx, deploy: &deploys::Model, storage: Result<Storage>) {
    let key = key(STORAGE, &deploy.id, &deploy.service_id);
    let saved = async {
        let tx = cx.db.begin_write().await?;
        if let Ok(storage) = &storage {
            put(cx, &*tx, &key, storage).await?;
        } else {
            let old = settings::Entity::delete_many().filter(settings::Column::Key.eq(&key));
            old.exec(&*tx).await?;
        }
        tx.commit().await
    };
    if let Err(error) = saved.await.and(storage) {
        tracing::warn!("what {} was started with is not kept: {error}", deploy.id);
    }
}

/// Keeps what is saved for a service, for a deploy that begins now. The deploy goes on without it.
pub(crate) async fn remember(
    cx: &Cx,
    tx: &WriteTx,
    found: &Found,
    deploy_id: &str,
    env: &DeployEnv,
) {
    let service_id = &found.service.id;
    let kept = async {
        // PostgreSQL ends a transaction at the first error in it. So only this part can be lost.
        let part = tx.begin().await?;
        let asked = Asked::now(cx, &part, found, env).await?;
        forget_old(&part, service_id).await?;
        put(cx, &part, &key(ASKED, deploy_id, service_id), &asked).await?;
        part.commit().await.map_err(Error::from)
    };
    if let Err(error) = kept.await {
        tracing::warn!("what {deploy_id} began with is not kept: {error}");
    }
}

/// A service can have thousands of deploys. An old one that goes live again without its note is
/// compared like one from before there were notes.
async fn forget_old(db: &impl ConnectionTrait, service_id: &str) -> Result<()> {
    let over = [DeployState::Failed, DeployState::Canceled];
    let last = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::State.is_not_in(over))
        .order_by_desc(deploys::Column::Number)
        .limit(NOTES_KEPT)
        .all(db)
        .await?;
    let live = services::Entity::find_by_id(service_id).one(db).await?;
    let live = live.and_then(|service| service.live_deploy_id);
    let used: Vec<String> = last.into_iter().map(|deploy| deploy.id).chain(live).collect();
    for start in [ASKED, STORAGE] {
        settings::Entity::delete_many()
            .filter(settings::Column::Key.like(format!("{start}%:{service_id}")))
            .filter(
                settings::Column::Key.is_not_in(used.iter().map(|id| key(start, id, service_id))),
            )
            .exec(db)
            .await?;
    }
    Ok(())
}

pub(super) async fn asked(
    cx: &Cx,
    db: &impl ConnectionTrait,
    deploy: &deploys::Model,
) -> Result<Option<Asked>> {
    get(cx, db, &key(ASKED, &deploy.id, &deploy.service_id)).await
}

pub(super) async fn storage(
    cx: &Cx,
    db: &impl ConnectionTrait,
    deploy: &deploys::Model,
) -> Result<Option<Storage>> {
    get(cx, db, &key(STORAGE, &deploy.id, &deploy.service_id)).await
}

fn key(start: &str, deploy_id: &str, service_id: &str) -> String {
    format!("{start}{deploy_id}:{service_id}")
}

async fn get<T: DeserializeOwned>(
    cx: &Cx,
    db: &impl ConnectionTrait,
    key: &str,
) -> Result<Option<T>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key)).one(db).await?;
    let Some(value) = row.and_then(|row| row.value) else { return Ok(None) };
    let bytes =
        cx.secrets.open(value.0.as_str().unwrap_or_default(), &format!("settings:{key}"))?;
    serde_json::from_slice(&bytes).internal().map(Some)
}

async fn put<T: Serialize>(cx: &Cx, db: &impl ConnectionTrait, key: &str, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value).internal()?;
    let sealed = cx.secrets.seal(&bytes, &format!("settings:{key}"))?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key.to_owned()),
        value: Set(Some(Json(json!(sealed)))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(db)
    .await?;
    Ok(())
}
