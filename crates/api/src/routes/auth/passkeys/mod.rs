//! Passkeys of the signed-in person, and signing in with one.
//!
//! A passkey proves two things at once, having the device and a finger, face or PIN, so no
//! two-factor code is asked for after it.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
};

use axum::{
    Json,
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use podnest_actions::areas::passkeys::{AddPasskey, PasskeyRef, RemovePasskey};
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    entities::{passkeys, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;
use utoipa_axum::routes;
use webauthn_rs::prelude::{
    DiscoverableAuthentication, PasskeyRegistration, PublicKeyCredential,
    RegisterPublicKeyCredential, Url, Uuid, Webauthn, WebauthnBuilder,
};

use super::password::{
    Fresh, SignedIn, Visitor, counted_names, record_failed, refused, session_answer, sign_in_done,
    ticket,
};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

const LASTS_MS: i64 = 5 * 60 * 1000;
const ADD: &str = "passkey_add";
const SIGN_IN: &str = "passkey_sign_in";

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(start_adding))
        .read(routes!(start_sign_in))
        .read(routes!(sign_in))
        .change::<AddPasskey>(routes!(add))
        .change::<RemovePasskey>(routes!(remove))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Passkey {
    pub id: String,
    pub name: String,
    pub last_used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Challenge {
    /// Send it back with the browser's answer, within 5 minutes.
    pub id: String,
    /// For `navigator.credentials` in the browser. The binary fields are base64url text.
    pub options: Value,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct NewPasskey {
    pub challenge_id: String,
    pub name: String,
    /// What `navigator.credentials.create` gave.
    pub credential: Value,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct PasskeyAnswer {
    pub challenge_id: String,
    /// What `navigator.credentials.get` gave.
    pub credential: Value,
}

/// Passkeys belong to the dashboard's exact address.
fn webauthn(state: &AppState) -> Result<Webauthn> {
    let build = || {
        let home = Url::parse(&format!("https://{}", state.config.dashboard_domain.as_ref()?));
        let home = home.ok()?;
        let builder = WebauthnBuilder::new(home.domain()?, &home).ok()?;
        builder.rp_name("Podnest").build().ok()
    };
    build().ok_or_else(|| Error::conflict("Passkeys need a domain for the dashboard."))
}

/// The passkey remembers whose it is with this. It must stay the same for a person, and must not
/// say who they are.
fn handle(user_id: &str) -> Uuid {
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&Sha256::digest(user_id)[..16]);
    Uuid::from_bytes(bytes)
}

fn parse<T: DeserializeOwned>(credential: Value) -> Option<T> {
    serde_json::from_value(credential).ok()
}

/// Your passkeys
#[utoipa::path(get, path = "/me/passkeys", operation_id = "list_my_passkeys", params(PageQuery),
    responses((status = 200, body = Page<Passkey>)))]
async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Passkey>> {
    let rows = passkeys::Entity::find().filter(passkeys::Column::UserId.eq(caller.person()?));
    let show = |row: passkeys::Model| {
        Some(Passkey { id: row.id, name: row.name, last_used_at: row.last_used_at })
    };
    let db = state.cx.db.read();
    let id_of = |row: &passkeys::Model| row.id.clone();
    let page = page.read(db, rows, passkeys::Column::Id, Order::OldestFirst, id_of, show).await?;
    Ok(Json(page))
}

#[derive(Serialize, Deserialize)]
struct Adding {
    user_id: String,
    state: PasskeyRegistration,
}

/// Start adding a passkey
#[utoipa::path(post, path = "/me/passkeys/start", operation_id = "start_adding_passkey",
    responses((status = 200, body = Challenge)))]
async fn start_adding(State(state): State<AppState>, Fresh(caller): Fresh) -> Answer<Challenge> {
    let db = state.cx.db.read();
    let user = users::Entity::find_by_id(caller.person()?).one(db).await?;
    let user = user.ok_or(Error::SignedOut)?;
    let known = passkeys::Entity::find()
        .filter(passkeys::Column::UserId.eq(user.id.as_str()))
        .all(db)
        .await?;
    // So that the same device is not added twice.
    let known = known
        .into_iter()
        .filter_map(|row| Some(BASE64_URL_SAFE_NO_PAD.decode(row.credential_id).ok()?.into()))
        .collect();
    let webauthn = webauthn(&state)?;
    let started =
        webauthn.start_passkey_registration(handle(&user.id), &user.email, &user.name, Some(known));
    let (options, registration) = started.internal()?;
    let mut options = serde_json::to_value(options).internal()?;
    // Signing in does not ask for an email, so the device has to remember whose passkey it is.
    let wanted = &mut options["publicKey"]["authenticatorSelection"];
    wanted["residentKey"] = json!("required");
    wanted["requireResidentKey"] = json!(true);
    let adding = Adding { user_id: user.id, state: registration };
    let id = ticket::seal(&state.cx, ADD, adding, LASTS_MS)?;
    Ok(Json(Challenge { id, options }))
}

/// Add a passkey
#[utoipa::path(post, path = "/me/passkeys", operation_id = "add_passkey",
    request_body = NewPasskey, responses((status = 200, body = Changed<Id>)))]
async fn add(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewPasskey>,
) -> Result<ChangeAnswer<PasskeyRef>, ApiError> {
    let user_id = caller.person()?.to_owned();
    let adding = ticket::open::<Adding>(&state.cx, ADD, &new.challenge_id);
    let adding = adding.filter(|adding| adding.user_id == user_id).ok_or_else(|| {
        Error::invalid("challenge_id", "This took too long. Start adding the passkey again.")
    })?;
    let webauthn = webauthn(&state)?;
    let passkey = parse::<RegisterPublicKeyCredential>(new.credential)
        .and_then(|given| webauthn.finish_passkey_registration(&given, &adding.state).ok())
        .ok_or_else(|| Error::invalid("credential", "This passkey could not be checked."))?;
    let credential_id = BASE64_URL_SAFE_NO_PAD.encode(passkey.cred_id());
    let public_key = serde_json::to_string(&passkey).internal()?;
    let action = AddPasskey::new(user_id, new.name, credential_id, public_key);
    caller.change(&state, plan, action).await
}

/// Remove a passkey
#[utoipa::path(delete, path = "/me/passkeys/{id}", operation_id = "remove_passkey",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn remove(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<PasskeyRef>, ApiError> {
    let user_id = caller.person()?.to_owned();
    caller.change(&state, plan, RemovePasskey { user_id, id }).await
}

/// Changes with every start of the program. An answer from before is refused, because the list of
/// used ones is gone then.
static THIS_START: LazyLock<String> = LazyLock::new(|| new_id("start"));

/// Challenges that were answered right, and when they end. Only a real passkey can add one, so
/// strangers cannot fill it.
static USED: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

/// False if the challenge was already used.
fn use_up(challenge: &str, now_ms: i64) -> bool {
    let mut used = USED.lock().unwrap_or_else(PoisonError::into_inner);
    let used = used.get_or_insert_default();
    used.retain(|_, ends_at| *ends_at > now_ms);
    used.insert(challenge.to_owned(), now_ms + LASTS_MS).is_none()
}

#[derive(Serialize, Deserialize)]
struct SigningIn {
    id: String,
    start: String,
    state: DiscoverableAuthentication,
}

/// Start signing in with a passkey
#[utoipa::path(post, path = "/sign-in/passkey/start", operation_id = "start_passkey_sign_in",
    responses((status = 200, body = Challenge)))]
async fn start_sign_in(State(state): State<AppState>) -> Answer<Challenge> {
    let (options, started) = webauthn(&state)?.start_discoverable_authentication().internal()?;
    let mut options = serde_json::to_value(options).internal()?;
    // Whether to show a window or suggest passkeys in the email field is up to the page.
    if let Some(options) = options.as_object_mut() {
        options.remove("mediation");
    }
    let signing_in = SigningIn { id: new_id("chl"), start: THIS_START.clone(), state: started };
    let id = ticket::seal(&state.cx, SIGN_IN, signing_in, LASTS_MS)?;
    Ok(Json(Challenge { id, options }))
}

/// Sign in with a passkey
#[utoipa::path(post, path = "/sign-in/passkey", operation_id = "sign_in_passkey",
    request_body = PasskeyAnswer, responses((status = 200, body = SignedIn)))]
async fn sign_in(
    State(state): State<AppState>,
    visitor: Visitor,
    Body(given): Body<PasskeyAnswer>,
) -> Result<Response, ApiError> {
    let now = state.cx.clock.now_ms();
    let names = counted_names(&visitor, None);
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    state.tries.check(&names, now)?;
    state.tries.wrong(&names, now);

    let webauthn = webauthn(&state)?;
    let tx = state.cx.db.begin_write().await?;
    let checked = check(&webauthn, &state, &tx, given, now).await?;
    let Some((user_id, passkey)) = checked else {
        record_failed(&tx, &visitor, "sign_in.failed", None).await?;
        tx.commit().await?;
        return Ok(refused("This passkey was not accepted. Try again."));
    };
    passkey.update(&*tx).await?;
    let cookie = sign_in_done(&tx, &user_id, &visitor, "passkey", now).await?;
    tx.commit().await?;
    names.iter().for_each(|ip| state.tries.right(ip));
    Ok(session_answer(cookie, user_id).into_response())
}

/// Whose passkey it is, and what to save about its use. Empty if anything is not right.
async fn check(
    webauthn: &Webauthn,
    state: &AppState,
    tx: &podnest_db::WriteTx,
    given: PasskeyAnswer,
    now_ms: i64,
) -> Result<Option<(String, passkeys::ActiveModel)>> {
    let signing_in = ticket::open::<SigningIn>(&state.cx, SIGN_IN, &given.challenge_id);
    let Some(signing_in) = signing_in.filter(|step| step.start == *THIS_START) else {
        return Ok(None);
    };
    let Some(answer) = parse::<PublicKeyCredential>(given.credential) else { return Ok(None) };
    let Ok((owner, credential_id)) = webauthn.identify_discoverable_authentication(&answer) else {
        return Ok(None);
    };
    let row = passkeys::Entity::find()
        .filter(passkeys::Column::CredentialId.eq(BASE64_URL_SAFE_NO_PAD.encode(credential_id)))
        .one(&**tx)
        .await?;
    let Some(row) = row.filter(|row| handle(&row.user_id) == owner) else { return Ok(None) };
    let user = users::Entity::find_by_id(&row.user_id).one(&**tx).await?;
    if user.is_none_or(|user| user.disabled_at.is_some()) {
        return Ok(None);
    }
    let mut passkey: webauthn_rs::prelude::Passkey =
        serde_json::from_str(&row.public_key).internal()?;
    let result =
        webauthn.finish_discoverable_authentication_v2(&answer, signing_in.state, &passkey);
    let Some(result) = result.ok().filter(|result| result.user_verified()) else {
        return Ok(None);
    };
    if !use_up(&signing_in.id, now_ms) {
        return Ok(None);
    }
    passkey.update_credential(&result);
    let user_id = row.user_id.clone();
    let mut row = row.into_active_model();
    row.public_key = Set(serde_json::to_string(&passkey).internal()?);
    row.last_used_at = Set(Some(now_ms));
    Ok(Some((user_id, row)))
}
