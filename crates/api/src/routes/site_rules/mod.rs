//! Rules for everything a service shows on the web: a password, IP addresses, own headers, and
//! own pages for errors and maintenance.

mod certificates;

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Action, Ref,
    areas::{
        services::Found,
        site_rules::{
            self, ChangeSiteRules, Login,
            certificates::{CreateCertificate, DeleteCertificate, ReplaceCertificate},
        },
    },
};
use podnest_core::{OrInternal, Result, Secret};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<ChangeSiteRules>(routes!(change))
        .read(routes!(certificates::list))
        .read(routes!(certificates::read))
        .change::<CreateCertificate>(routes!(certificates::create))
        .change::<ReplaceCertificate>(routes!(certificates::replace))
        .change::<DeleteCertificate>(routes!(certificates::delete))
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct SiteRules {
    /// Everyone sees the maintenance page instead of the app
    pub maintenance: bool,
    /// HTML that people see instead of an error, by its status such as `404`. `5xx` is for every
    /// other error from 500, and `maintenance` for the maintenance
    pub pages: BTreeMap<String, String>,
    /// If there are any, nobody else gets in. Such as `203.0.113.7` or `203.0.113.0/24`
    pub allow_ips: Vec<String>,
    /// These never get in, also if they are allowed
    pub block_ips: Vec<String>,
    /// Added to every answer. The same header of a domain wins
    pub headers: BTreeMap<String, String>,
    /// Empty if visitors need no password
    pub login: Option<SiteLogin>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct SiteLogin {
    pub username: String,
}

/// What is left out stays. A list replaces the whole list
#[derive(Debug, Deserialize, ToSchema)]
pub struct EditSiteRules {
    pub maintenance: Option<bool>,
    pub pages: Option<BTreeMap<String, String>>,
    pub allow_ips: Option<Vec<String>>,
    pub block_ips: Option<Vec<String>>,
    pub headers: Option<BTreeMap<String, String>>,
    /// `null` lets people in without a password
    #[serde(default, deserialize_with = "or_null")]
    #[schema(value_type = Option<NewSiteLogin>)]
    pub login: Option<Option<NewSiteLogin>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewSiteLogin {
    pub username: String,
    #[schema(value_type = String)]
    pub password: Secret,
}

/// Keeps `null` apart from a field that is left out.
fn or_null<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Option<NewSiteLogin>>, D::Error> {
    Option::deserialize(from).map(Some)
}

/// Who gets in at a service, and what visitors see instead of it
#[utoipa::path(get, path = "/services/{id}/site-rules", operation_id = "read_site_rules",
    params(("id" = String, Path)), responses((status = 200, body = SiteRules)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<SiteRules> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    let rules = site_rules::read(db, &id).await?;
    Ok(Json(SiteRules {
        maintenance: rules.maintenance,
        pages: rules.pages,
        allow_ips: rules.allow_ips,
        block_ips: rules.block_ips,
        headers: rules.headers,
        login: rules.login.map(|login| SiteLogin { username: login.username }),
    }))
}

/// Change who gets in at a service, and what visitors see instead of it
#[utoipa::path(patch, path = "/services/{id}/site-rules", operation_id = "change_site_rules",
    params(("id" = String, Path)), request_body = EditSiteRules,
    responses((status = 200, body = Changed<Id>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditSiteRules>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = ChangeSiteRules::new(&id);
    action.maintenance = edit.maintenance;
    action.pages = edit.pages;
    action.allow_ips = edit.allow_ips;
    action.block_ips = edit.block_ips;
    action.headers = edit.headers;
    action.login = match edit.login {
        None => None,
        Some(None) => Some(None),
        Some(Some(new)) => {
            // Not for everybody, because the work below is heavy.
            let target = Found::find_active(state.cx.db.read(), &id).await?.target();
            caller.require(ChangeSiteRules::PERMISSION, &target)?;
            // The hash takes long on purpose, and must not hold up other requests.
            let hash = move || Login::new(new.username, &new.password);
            Some(Some(tokio::task::spawn_blocking(hash).await.internal()??))
        }
    };
    caller.change(&state, plan, action).await
}
