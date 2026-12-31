//! Signing in with an account from elsewhere, such as Google or GitHub.
//!
//! This file has the settings of the install and the connected accounts of a person. `flow.rs` goes
//! to the provider and comes back.

mod flow;

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use podnest_actions::areas::sign_in_with::{
    Connection, LinkedRef, ProviderRef, RemoveProvider, SECRET, SetProvider, Settings,
    UnlinkAccount, all, find, shown, target, works,
};
use podnest_core::{Config, Error, Result, Secret, clean_name};
use podnest_db::{
    entities::{linked_accounts, sso_connections},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::{Provider, providers, sign_in::SignInProvider};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::password::{Fresh, Visitor};
use crate::{
    Answer, ApiError, AppState, BASE, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query,
    Routes, guard, later::Id,
};

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .change::<SetProvider>(routes!(set))
        .change::<RemoveProvider>(routes!(remove))
        .read(routes!(choices))
        .read(routes!(flow::start))
        .read(routes!(flow::callback))
        .read(routes!(linked))
        .read(routes!(link))
        .read(routes!(join))
        .change::<UnlinkAccount>(routes!(unlink))
}

/// A provider that this version knows. OpenID Connect in general belongs to company login.
fn known(id: &str) -> Result<&'static Provider<dyn SignInProvider>> {
    let mut all = providers::<dyn SignInProvider>().filter(|provider| provider.id != "oidc");
    all.find(|provider| provider.id == id).ok_or_else(|| Error::not_found("sign-in provider"))
}

/// The provider's own page is opened from here, and it sends people back only to this address.
fn callback_url(config: &Config, provider: &str) -> Result<String> {
    let domain = config.dashboard_domain.as_ref().ok_or_else(|| {
        Error::conflict("Signing in with other accounts needs a domain for the dashboard.")
    })?;
    Ok(format!("https://{domain}{BASE}/sign-in/with/{provider}/callback"))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SignInProviderSettings {
    /// Such as `google`
    pub provider: String,
    pub name: String,
    /// Without the secret one
    pub settings: BTreeMap<String, String>,
    /// Register exactly this address at the provider
    pub callback_url: String,
}

/// The accounts that people of this install can sign in with
#[utoipa::path(get, path = "/sign-in-providers", operation_id = "list_sign_in_providers",
    responses((status = 200, body = Page<SignInProviderSettings>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
) -> Answer<Page<SignInProviderSettings>> {
    let db = state.cx.db.read();
    caller.require("settings.read", &target(db, "").await?)?;
    let show = |row: Connection| -> Result<_> {
        let settings = row.open(&state.cx.secrets)?;
        let settings = shown(&settings).into_iter();
        Ok(SignInProviderSettings {
            name: known(&row.provider)?.name.to_owned(),
            settings: settings.map(|(name, value)| (name.to_owned(), value.to_owned())).collect(),
            callback_url: callback_url(&state.config, &row.provider)?,
            provider: row.provider,
        })
    };
    let items: Result<_> = all(db).await?.into_iter().map(show).collect();
    Ok(Json(Page { items: items?, next: None }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetSignInProvider {
    /// The fields that `GET /providers` names, all of them. Without the secret, the saved one stays
    #[schema(value_type = BTreeMap<String, String>)]
    pub settings: Settings,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SignInProviderId {
    pub provider: String,
}

/// Let people sign in with a provider, or change its settings
#[utoipa::path(put, path = "/sign-in-providers/{provider}", operation_id = "set_sign_in_provider",
    params(("provider" = String, Path)), request_body = SetSignInProvider,
    responses((status = 200, body = Changed<SignInProviderId>)))]
async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path(provider): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(given): Body<SetSignInProvider>,
) -> Result<ChangeAnswer<ProviderRef>, ApiError> {
    let db = state.cx.db.read();
    caller.require("settings.update", &target(db, &provider).await?)?;
    let known = known(&provider)?;
    callback_url(&state.config, &provider)?;
    let mut settings = Settings::new();
    for (name, value) in given.settings {
        if !known.fields.iter().any(|field| field.id == name) {
            return Err(Error::invalid(&name, format!("There is no setting {name}.")).into());
        }
        let value = value.expose().trim();
        if !value.is_empty() {
            settings.insert(name, Secret::from(value));
        }
    }
    if !settings.contains_key(SECRET)
        && let Some(saved) = find(db, &provider).await?
    {
        let mut old = saved.open(&state.cx.secrets)?;
        if shown(&old) != shown(&settings) {
            // Otherwise the saved secret could be sent anywhere, and read there.
            let message = "Enter the client secret again, because something else is a new one.";
            return Err(Error::invalid(SECRET, message).into());
        }
        settings.extend(old.remove_entry(SECRET));
    }
    // Checks the settings, but does not connect.
    let checked = settings.clone().into();
    podnest_integrations::open_with::<dyn SignInProvider>(&provider, checked, true)?;
    caller.change(&state, plan, SetProvider::new(provider, &settings)).await
}

/// Stop letting people sign in with a provider
#[utoipa::path(delete, path = "/sign-in-providers/{provider}",
    operation_id = "remove_sign_in_provider", params(("provider" = String, Path)),
    responses((status = 200, body = Changed<SignInProviderId>)))]
async fn remove(
    State(state): State<AppState>,
    caller: Caller,
    Path(provider): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<ProviderRef>, ApiError> {
    caller.change(&state, plan, RemoveProvider { provider }).await
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SignInChoice {
    /// Go on at `/sign-in/with/{id}/start`
    pub id: String,
    pub name: String,
}

/// The buttons of the sign-in page
#[utoipa::path(get, path = "/sign-in/providers", operation_id = "list_sign_in_choices",
    responses((status = 200, body = Page<SignInChoice>)))]
async fn choices(State(state): State<AppState>) -> Answer<Page<SignInChoice>> {
    let on = all(state.cx.db.read()).await?.into_iter().filter_map(|row| {
        let name = known(&row.provider).ok()?.name.to_owned();
        Some(SignInChoice { id: row.provider, name })
    });
    Ok(Json(Page { items: on.collect(), next: None }))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LinkedAccount {
    pub id: String,
    /// Such as "Google", or the name of a company login
    pub name: String,
    /// Whether you can sign in with it now. Not if the provider was switched off or replaced
    pub works: bool,
}

/// The accounts you can sign in with
#[utoipa::path(get, path = "/me/linked-accounts", operation_id = "list_my_linked_accounts",
    responses((status = 200, body = Page<LinkedAccount>)))]
async fn linked(State(state): State<AppState>, caller: Caller) -> Answer<Page<LinkedAccount>> {
    let db = state.cx.db.read();
    let rows = linked_accounts::Entity::find()
        .filter(linked_accounts::Column::UserId.eq(caller.person()?))
        .all(db)
        .await?;
    let mut items = Vec::new();
    for row in rows {
        let mut parts = row.provider.split(':');
        let name = match (parts.next(), parts.next()) {
            (Some("with"), Some(provider)) => known(provider).ok().map(|known| known.name.into()),
            (Some("sso"), Some(id)) => {
                let company = sso_connections::Entity::find_by_id(id).one(db).await?;
                company.map(|company| company.name)
            }
            _ => None,
        };
        items.push(LinkedAccount {
            works: works(db, &row).await?,
            id: row.id,
            name: name.unwrap_or_else(|| "Removed".to_owned()),
        });
    }
    Ok(Json(Page { items, next: None }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewLinkedAccount {
    /// Such as `google`
    pub provider: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProviderPage {
    pub url: String,
}

/// Connect an account, to sign in with it from then on
///
/// Go to the address in the answer.
#[utoipa::path(post, path = "/me/linked-accounts", operation_id = "link_account",
    request_body = NewLinkedAccount, responses((status = 200, body = ProviderPage)))]
async fn link(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Body(new): Body<NewLinkedAccount>,
) -> Result<Response, ApiError> {
    let user_id = caller.person()?.to_owned();
    let session_id = caller.session_id.clone().ok_or(Error::SignedOut)?;
    let row = find(state.cx.db.read(), &new.provider).await?;
    let row = row.ok_or_else(|| Error::not_found("sign-in provider"))?;
    go(&state, &row, flow::Purpose::Link { user_id, session_id }).await
}

/// Gives the provider's page to the dashboard, which opens it.
async fn go(
    state: &AppState,
    row: &Connection,
    purpose: flow::Purpose,
) -> Result<Response, ApiError> {
    let (url, cookie) = flow::begin(state, row, purpose).await.map_err(|error| {
        tracing::warn!("signing in with {} does not work: {error}", row.provider);
        Error::conflict("The provider's page cannot be reached right now.")
    })?;
    Ok(([(header::SET_COOKIE, cookie)], Json(ProviderPage { url })).into_response())
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct JoinWith {
    /// The part of the invite link after `token=`.
    #[schema(value_type = String)]
    pub token: Secret,
    /// Such as `google`
    pub provider: String,
    pub name: String,
}

/// Join with an invite and an account from elsewhere, instead of a password
///
/// Only for someone without an account here. Go to the address in the answer. The new account gets
/// the email of the invite, whatever email the provider knows. It comes back signed in at `/`, or
/// at `/sign-in?problem=…`.
#[utoipa::path(post, path = "/sign-in/invite/with", operation_id = "accept_invite_with",
    request_body = JoinWith, responses((status = 200, body = ProviderPage)))]
async fn join(
    State(state): State<AppState>,
    visitor: Visitor,
    Body(new): Body<JoinWith>,
) -> Result<Response, ApiError> {
    let now = state.cx.clock.now_ms();
    if !flow::may_start(&visitor, now) {
        return Err(Error::TooMany.into());
    }
    let name = clean_name(&new.name)?;
    let token_hash = guard::hash_token(new.token.expose());
    let db = state.cx.db.read();
    // Asked again when the person comes back. Here it only saves them the way.
    match flow::invited(db, &token_hash, now).await? {
        Ok(_) => {}
        Err(flow::Problem::HasAccount) => {
            return Err(Error::conflict("You already have an account. Sign in first.").into());
        }
        Err(flow::Problem::CompanyLoginNeeded) => {
            let message = "This team uses a company login. Sign in with that first.";
            return Err(Error::conflict(message).into());
        }
        Err(_) => return Err(Error::not_found("invite").into()),
    }
    let row = find(db, &new.provider).await?;
    let row = row.ok_or_else(|| Error::not_found("sign-in provider"))?;
    go(&state, &row, flow::Purpose::Join { token_hash, name }).await
}

/// Disconnect an account
#[utoipa::path(delete, path = "/me/linked-accounts/{id}", operation_id = "unlink_account",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn unlink(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<LinkedRef>, ApiError> {
    let user_id = caller.person()?.to_owned();
    caller.change(&state, plan, UnlinkAccount { user_id, id }).await
}
