//! Certificates that people bring for their domains. The key is never in an answer.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref,
    areas::site_rules::certificates::{
        CreateCertificate, DeleteCertificate, OF_DATABASES, ReplaceCertificate, facts, find,
        target_of,
    },
};
use podnest_core::{Error, Secret};
use podnest_db::{
    entities::{certificates, domains},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query,
    later::Id,
    list::{Order, PageQuery},
};

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Certificate {
    pub id: String,
    pub team_id: String,
    pub name: String,
    /// The domains it is for, such as `shop.com` or `*.shop.com`
    pub domains: Vec<String>,
    /// In milliseconds. After this, Podnest gets certificates for its domains by itself
    pub expires_at: i64,
    /// Whether a domain uses it
    pub used: bool,
}

impl Certificate {
    fn new(row: certificates::Model, used: bool) -> Self {
        let domains = facts(&row.chain).map(|facts| facts.names).unwrap_or_default();
        let certificates::Model { id, team_id, name, expires_at, .. } = row;
        Self { id, team_id, name, domains, expires_at, used }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewCertificate {
    pub team_id: String,
    pub name: String,
    /// The certificate of the domain and then those of who signed it, as PEM
    pub chain: String,
    /// The private key as PEM, without a password. It is never shown again
    #[schema(value_type = String)]
    pub key: Secret,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewerCertificate {
    /// The certificate of the domain and then those of who signed it, as PEM
    pub chain: String,
    /// The private key as PEM, without a password. It is never shown again
    #[schema(value_type = String)]
    pub key: Secret,
}

/// Certificates that people added for their domains
#[utoipa::path(get, path = "/certificates", operation_id = "list_certificates",
    params(PageQuery), responses((status = 200, body = Page<Certificate>)))]
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Certificate>> {
    let rows = certificates::Entity::find()
        .filter(certificates::Column::TeamId.is_in(caller.access.team_ids()))
        .filter(certificates::Column::Name.not_like(format!("{OF_DATABASES}%")));
    let visible = |row: certificates::Model| {
        caller.access.allows("domains.read", &target_of(&row.team_id, &row.id)).then_some(row)
    };
    let (db, id) = (state.cx.db.read(), certificates::Column::Id);
    let page = page.read(db, rows, id, Order::OldestFirst, |row| row.id.clone(), visible).await?;
    let ids = page.items.iter().map(|row| &*row.id);
    let users = domains::Entity::find().filter(domains::Column::CertificateId.is_in(ids));
    let users = users.all(db).await.map_err(Error::from)?;
    let used = |id: &str| users.iter().any(|user| user.certificate_id.as_deref() == Some(id));
    let items = page.items.into_iter().map(|row| {
        let used = used(&row.id);
        Certificate::new(row, used)
    });
    Ok(Json(Page { items: items.collect(), next: page.next }))
}

/// One certificate
#[utoipa::path(get, path = "/certificates/{id}", operation_id = "read_certificate",
    params(("id" = String, Path)), responses((status = 200, body = Certificate)))]
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<Certificate> {
    let db = state.cx.db.read();
    let row = find(db, &id).await?.ok_or_else(|| Error::not_found("certificate"))?;
    caller.require("domains.read", &target_of(&row.team_id, &row.id))?;
    let user = domains::Entity::find().filter(domains::Column::CertificateId.eq(&*row.id));
    let used = user.one(db).await.map_err(Error::from)?.is_some();
    Ok(Json(Certificate::new(row, used)))
}

/// Add a certificate. A domain uses it once it is chosen there
#[utoipa::path(post, path = "/certificates", operation_id = "create_certificate",
    request_body = NewCertificate, responses((status = 200, body = Changed<Id>)))]
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewCertificate>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = CreateCertificate::new(new.team_id, new.name, new.chain, new.key);
    caller.change(&state, plan, action).await
}

/// Put a newer certificate in its place, for every domain that uses it
#[utoipa::path(patch, path = "/certificates/{id}", operation_id = "replace_certificate",
    params(("id" = String, Path)), request_body = NewerCertificate,
    responses((status = 200, body = Changed<Id>)))]
pub async fn replace(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewerCertificate>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ReplaceCertificate::new(id, new.chain, new.key)).await
}

/// Remove a certificate that no domain uses
#[utoipa::path(delete, path = "/certificates/{id}", operation_id = "delete_certificate",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteCertificate { id }).await
}
