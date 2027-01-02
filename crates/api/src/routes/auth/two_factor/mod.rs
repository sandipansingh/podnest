//! Codes from an authenticator app, as a second step after the password.

use axum::{Json, extract::State, response::Response};
use podnest_actions::areas::{
    password::AccountRef,
    two_factor::{self as codes, DisableTwoFactor, EnableTwoFactor, RenewRecoveryCodes, Used},
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{entities::users, sea_orm::EntityTrait};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::password::{
    Fresh, SignedIn, Visitor, counted_names, let_in_from, record_failed, refused, signed_in, ticket,
};
use crate::{
    Answer, ApiError, AppState, Body, ChangeAnswer, Changed, PlanOnly, Query, Routes, guard,
    later::Id,
};

const MINUTE_MS: i64 = 60 * 1000;
const SETUP_LASTS_MS: i64 = 10 * MINUTE_MS;
const SIGN_IN_LASTS_MS: i64 = 5 * MINUTE_MS;
const SETUP: &str = "two_factor_setup";
const SIGN_IN: &str = "two_factor";

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(start))
        .read(routes!(sign_in))
        .change::<EnableTwoFactor>(routes!(confirm))
        .change::<DisableTwoFactor>(routes!(disable))
        .change::<RenewRecoveryCodes>(routes!(renew))
}

/// What the person who starts gets to keep until they send the first code.
#[derive(Serialize, Deserialize)]
struct Setup {
    user_id: String,
    secret: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TwoFactor {
    /// Send it back with the first code, within 10 minutes.
    pub id: String,
    /// For the authenticator app. Shown only this once.
    pub secret: String,
    /// The same as a link, for a QR code.
    pub url: String,
}

/// Start using two-factor codes
///
/// Nothing changes until the first code is confirmed.
#[utoipa::path(post, path = "/me/two-factor", operation_id = "start_two_factor",
    responses((status = 200, body = TwoFactor)))]
async fn start(State(state): State<AppState>, Fresh(caller): Fresh) -> Answer<TwoFactor> {
    let user = users::Entity::find_by_id(caller.person()?).one(state.cx.db.read()).await?;
    let user = user.ok_or(Error::SignedOut)?;
    if user.totp_sealed.is_some() {
        return Err(codes::already_on().into());
    }
    let secret = codes::new_secret();
    let url = codes::url(&secret, &user.email, state.config.dashboard_domain.as_deref())?;
    let secret = secret.expose().to_owned();
    let setup = Setup { user_id: user.id, secret: secret.clone() };
    let id = ticket::seal(&state.cx, SETUP, setup, SETUP_LASTS_MS)?;
    Ok(Json(TwoFactor { id, secret, url }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FirstCode {
    /// From `POST /me/two-factor`.
    pub id: String,
    #[schema(value_type = String)]
    pub code: Secret,
}

/// For when the phone is lost. Each works once. Shown only now.
#[derive(Debug, Serialize, ToSchema)]
pub struct RecoveryCodes {
    pub recovery_codes: Vec<String>,
}

/// Switch two-factor codes on with a first code
///
/// It ends your other sessions.
#[utoipa::path(post, path = "/me/two-factor/confirm", operation_id = "confirm_two_factor",
    request_body = FirstCode, responses((status = 200, body = Changed<RecoveryCodes>)))]
async fn confirm(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Query(plan): Query<PlanOnly>,
    Body(given): Body<FirstCode>,
) -> Result<ChangeAnswer<codes::RecoveryCodes>, ApiError> {
    let user_id = caller.person()?.to_owned();
    let setup = ticket::open::<Setup>(&state.cx, SETUP, &given.id);
    let setup = setup.filter(|setup| setup.user_id == user_id);
    let setup = setup.ok_or_else(|| Error::invalid("id", "This took too long. Start again."))?;
    let action = EnableTwoFactor {
        user_id,
        secret: setup.secret.into(),
        code: given.code,
        keep_session: caller.session_id.clone(),
    };
    caller.change(&state, plan, action).await
}

/// Stop using two-factor codes
#[utoipa::path(delete, path = "/me/two-factor", operation_id = "disable_two_factor",
    responses((status = 200, body = Changed<Id>)))]
async fn disable(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<AccountRef>, ApiError> {
    let user_id = caller.person()?.to_owned();
    caller.change(&state, plan, DisableTwoFactor { user_id }).await
}

/// Make new recovery codes
///
/// The old ones stop working.
#[utoipa::path(post, path = "/me/two-factor/recovery-codes", operation_id = "renew_recovery_codes",
    responses((status = 200, body = Changed<RecoveryCodes>)))]
async fn renew(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<codes::RecoveryCodes>, ApiError> {
    let user_id = caller.person()?.to_owned();
    caller.change(&state, plan, RenewRecoveryCodes { user_id }).await
}

/// Who has passed the first step.
#[derive(Serialize, Deserialize)]
struct FirstStep {
    user_id: String,
    /// So that a ticket ends when the password is changed.
    password: String,
    /// How they passed it, such as "password".
    with: String,
    /// The team whose company login it was.
    #[serde(default)]
    company: Option<String>,
}

fn fingerprint(user: &users::Model) -> String {
    guard::hash_token(user.password_hash.as_ref().map(|hash| hash.as_str()).unwrap_or_default())
}

/// For someone whose first step was right, but who also needs a code.
pub(super) fn first_step(state: &AppState, user: &users::Model, with: &str) -> Result<String> {
    seal_step(state, user, with, None)
}

/// The same after the company login of a team.
pub(super) fn after_company_login(
    state: &AppState,
    user: &users::Model,
    team_id: &str,
) -> Result<String> {
    seal_step(state, user, "company login", Some(team_id.to_owned()))
}

fn seal_step(
    state: &AppState,
    user: &users::Model,
    with: &str,
    company: Option<String>,
) -> Result<String> {
    let password = fingerprint(user);
    let step = FirstStep { user_id: user.id.clone(), password, with: with.to_owned(), company };
    ticket::seal(&state.cx, SIGN_IN, step, SIGN_IN_LASTS_MS)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SecondStep {
    /// From `POST /sign-in`. It works for 5 minutes.
    pub ticket: String,
    /// From the authenticator app, or a recovery code.
    #[schema(value_type = String)]
    pub code: Secret,
}

/// Finish signing in with a two-factor code
#[utoipa::path(post, path = "/sign-in/two-factor", operation_id = "sign_in_two_factor",
    request_body = SecondStep, responses((status = 200, body = SignedIn)))]
async fn sign_in(
    State(state): State<AppState>,
    visitor: Visitor,
    Body(given): Body<SecondStep>,
) -> Result<Response, ApiError> {
    let now = state.cx.clock.now_ms();
    let late = "This took too long. Start again.";
    let Some(step) = ticket::open::<FirstStep>(&state.cx, SIGN_IN, &given.ticket) else {
        return Ok(refused(late));
    };
    // By person and not by ticket, because every right password gives a new ticket.
    let account = format!("code:{}", step.user_id);
    let names = counted_names(&visitor, Some(&account));
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    state.tries.check(&names, now)?;
    state.tries.wrong(&names, now);

    let tx = state.cx.db.begin_write().await?;
    let user = users::Entity::find_by_id(&step.user_id).one(&*tx).await?;
    let user = user.filter(|user| user.disabled_at.is_none() && fingerprint(user) == step.password);
    let Some(user) = user else { return Ok(refused(late)) };
    let Some(used) = codes::use_code(&state.cx, &tx, &user.id, given.code.expose()).await? else {
        record_failed(&tx, &visitor, "sign_in.wrong_code", Some(&user.id)).await?;
        tx.commit().await?;
        return Ok(refused("This code is wrong or was already used."));
    };
    let with = match used {
        Used::App => format!("{} and code", step.with),
        Used::Recovery => format!("{} and recovery code", step.with),
    };
    let company = step.company.as_deref();
    let session = let_in_from(&tx, &user.id, &visitor, &with, company, now).await?;
    let answer = signed_in(session, &user.id);
    tx.commit().await?;
    state.tries.clear(&account);
    names.iter().skip(1).for_each(|ip| state.tries.right(ip));
    Ok(answer)
}
