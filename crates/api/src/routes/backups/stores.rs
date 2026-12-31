use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Cx, Ref,
    areas::backups::{
        ChangeStore, CreateStore, DeleteStore, Fields, provider, settings, team_target,
    },
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::backup_stores,
    kinds::StoreKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

pub fn add(routes: Routes) -> Routes {
    routes
        .read(routes!(list_stores))
        .read(routes!(read_store))
        .change::<CreateStore>(routes!(create_store))
        .change::<ChangeStore>(routes!(change_store))
        .change::<DeleteStore>(routes!(delete_store))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct BackupStore {
    pub id: String,
    pub team_id: String,
    pub kind: StoreKind,
    pub name: String,
    /// The fields that are filled in
    pub settings: Vec<BackupStoreField>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct BackupStoreField {
    /// The `id` of the field in `GET /providers`, where the kind is `backup_stores`
    pub name: String,
    pub secret: bool,
    /// Empty for a secret one, which is never shown again
    pub value: Option<String>,
}

impl BackupStore {
    fn show(cx: &Cx, row: backup_stores::Model) -> Result<Self> {
        let known = provider(row.kind)?.fields;
        let saved = settings(&cx.secrets, &row)?;
        let field = |(name, value): (String, Secret)| {
            // One that this version does not know may be a secret.
            let secret = known.iter().find(|one| one.id == name).is_none_or(|one| one.secret);
            let value = (!secret).then(|| value.expose().to_owned());
            BackupStoreField { name, secret, value }
        };
        Ok(Self {
            settings: saved.into_iter().map(field).collect(),
            id: row.id,
            team_id: row.team_id,
            kind: row.kind,
            name: row.name,
        })
    }
}

fn may_read(caller: &Caller, row: &backup_stores::Model) -> Result<()> {
    caller.require("backups.read", &team_target(&row.team_id, "place for backups", &row.id))
}

/// Places for backups
#[utoipa::path(get, path = "/backup-stores", operation_id = "list_backup_stores",
    params(PageQuery), responses((status = 200, body = Page<BackupStore>)))]
async fn list_stores(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<BackupStore>> {
    let teams = caller.access.team_ids();
    let rows = backup_stores::Entity::find().filter(backup_stores::Column::TeamId.is_in(teams));
    let id_of = |row: &backup_stores::Model| row.id.clone();
    let show = |row: backup_stores::Model| may_read(&caller, &row).is_ok().then_some(row);
    let (db, id) = (state.cx.db.read(), backup_stores::Column::Id);
    let page = page.read(db, rows, id, Order::OldestFirst, id_of, show).await?;
    let items = page.items.into_iter().map(|row| BackupStore::show(&state.cx, row));
    Ok(Json(Page { items: items.collect::<Result<_>>()?, next: page.next }))
}

/// One place for backups
#[utoipa::path(get, path = "/backup-stores/{id}", operation_id = "read_backup_store",
    params(("id" = String, Path)), responses((status = 200, body = BackupStore)))]
async fn read_store(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<BackupStore> {
    let row = backup_stores::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let row = row.ok_or_else(|| Error::not_found("place for backups"))?;
    may_read(&caller, &row)?;
    Ok(Json(BackupStore::show(&state.cx, row)?))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewBackupStore {
    pub team_id: String,
    pub kind: StoreKind,
    pub name: String,
    /// The fields that `GET /providers` names
    #[schema(value_type = Value)]
    pub settings: Fields,
}

/// Add a place for backups
#[utoipa::path(post, path = "/backup-stores", operation_id = "create_backup_store",
    request_body = NewBackupStore, responses((status = 200, body = Changed<Id>)))]
async fn create_store(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewBackupStore>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = CreateStore::new(new.team_id, new.kind, new.name, new.settings);
    caller.change(&state, plan, action).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct EditBackupStore {
    pub name: Option<String>,
    /// Only the fields that change. The others keep their values, and `null` empties one. If a
    /// field that is not secret changes, the secret ones must be filled in again
    #[schema(value_type = Option<Value>)]
    pub settings: Option<Fields>,
}

/// Change a place for backups
#[utoipa::path(patch, path = "/backup-stores/{id}", operation_id = "change_backup_store",
    params(("id" = String, Path)), request_body = EditBackupStore,
    responses((status = 200, body = Changed<Id>)))]
async fn change_store(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditBackupStore>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let settings = edit.settings.unwrap_or_default();
    caller.change(&state, plan, ChangeStore { id, name: edit.name, settings }).await
}

/// Remove a place for backups that is no longer used
#[utoipa::path(delete, path = "/backup-stores/{id}", operation_id = "delete_backup_store",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete_store(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteStore { id }).await
}
