//! What an AI app calls itself, outside `/api/v1`, because the rules of MCP and OAuth say where it is
//! and how it answers. Nothing in here changes anything: the key was made when the person said yes,
//! and every change goes through the API with that key. No cookie counts here.

use axum::{
    Form, Json, Router,
    extract::{FromRequestParts, RawQuery, Request, State},
    http::{HeaderName, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{any, get, post},
};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use podnest_core::{Error, Secret};
use podnest_db::{
    entities::api_keys,
    sea_orm::{EntityTrait, QuerySelect},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{client::Client, codes::CODES, home, name_of};
use crate::{ApiError, AppState, Caller, guard, routes::assistant::own_address};

const RESOURCE: &str = "/.well-known/oauth-protected-resource";

pub fn outside(state: AppState) -> Router {
    Router::new()
        .route(RESOURCE, get(resource))
        .route(&format!("{RESOURCE}/mcp"), get(resource))
        .route("/.well-known/oauth-authorization-server", get(server))
        .route("/mcp", any(use_tools))
        .route("/mcp/authorize", get(authorize))
        .route("/mcp/register", post(register))
        .route("/mcp/token", post(token))
        .with_state(state)
}

async fn resource(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let home = home(&state).await?;
    Ok(Json(json!({
        "resource": format!("{home}/mcp"),
        "resource_name": "Podnest",
        "authorization_servers": [home],
        "bearer_methods_supported": ["header"],
    })))
}

async fn server(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let home = home(&state).await?;
    Ok(Json(json!({
        "issuer": home,
        "authorization_endpoint": format!("{home}/mcp/authorize"),
        "token_endpoint": format!("{home}/mcp/token"),
        "registration_endpoint": format!("{home}/mcp/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "authorization_response_iss_parameter_supported": true,
    })))
}

/// Brings the browser to the page that asks the person. The question goes along as one word, because
/// the dashboard's router reads `state=1e5` as a number and would change it.
async fn authorize(
    State(state): State<AppState>,
    RawQuery(question): RawQuery,
) -> Result<Redirect, ApiError> {
    home(&state).await?;
    let ask = BASE64_URL_SAFE_NO_PAD.encode(question.unwrap_or_default());
    Ok(Redirect::to(&format!("/connect-ai?ask={ask}")))
}

/// An error as OAuth wants it.
fn wrong(error: &str, description: &str) -> Response {
    let body = json!({ "error": error, "error_description": description });
    (StatusCode::BAD_REQUEST, NO_STORE, Json(body)).into_response()
}

const NO_STORE: [(HeaderName, &str); 1] = [(header::CACHE_CONTROL, "no-store")];

#[derive(Deserialize)]
struct NewClient {
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
}

async fn register(
    State(state): State<AppState>,
    Json(new): Json<NewClient>,
) -> Result<Response, ApiError> {
    home(&state).await?;
    let Some(client) = Client::new(name_of(new.client_name), new.redirect_uris) else {
        let message =
            "Podnest sends people back only to https:// addresses, or to their own computer.";
        return Ok(wrong("invalid_redirect_uri", message));
    };
    let body = json!({
        "client_id": client.id(),
        "client_name": client.name,
        "redirect_uris": client.back,
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code"],
        "response_types": ["code"],
    });
    Ok((StatusCode::CREATED, NO_STORE, Json(body)).into_response())
}

// Without `Debug`, because of the code.
#[derive(Deserialize)]
struct Exchange {
    grant_type: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    code_verifier: String,
}

async fn token(
    State(state): State<AppState>,
    Form(ask): Form<Exchange>,
) -> Result<Response, ApiError> {
    home(&state).await?;
    if ask.grant_type != "authorization_code" {
        return Ok(wrong("unsupported_grant_type", "Only authorization_code works."));
    }
    let now = state.cx.clock.now_ms();
    let given = CODES
        .take(&ask.code, now)
        .filter(|given| given.is_for(&ask.client_id, &ask.redirect_uri, &ask.code_verifier));
    let Some(given) = given else {
        return Ok(wrong("invalid_grant", "This code is wrong, too old or was used already."));
    };
    let mut body = json!({ "access_token": given.token.expose(), "token_type": "Bearer" });
    if let Some(end) = given.expires_at {
        body["expires_in"] = json!((end - now) / 1000);
    }
    Ok((NO_STORE, Json(body)).into_response())
}

async fn use_tools(State(state): State<AppState>, request: Request) -> Result<Response, ApiError> {
    let home = home(&state).await?;
    let (mut parts, body) = request.into_parts();
    let token = guard::bearer(&parts.headers).map(Secret::from);
    // Only the key counts. Without one, a cookie would be looked at.
    let caller = match token {
        Some(_) => Option::<Caller>::from_request_parts(&mut parts, &state).await?,
        None => None,
    };
    let (Some(caller), Some(token)) = (caller, token.clone()) else {
        let about = if token.is_some() { "error=\"invalid_token\", " } else { "" };
        let about = format!("Bearer {about}resource_metadata=\"{home}{RESOURCE}/mcp\"");
        return Ok(
            ([(header::WWW_AUTHENTICATE, about)], ApiError(Error::SignedOut)).into_response()
        );
    };
    let for_ai = api_keys::Entity::find_by_id(&caller.actor.id)
        .select_only()
        .column(api_keys::Column::ForAi)
        .into_tuple::<bool>()
        .one(state.cx.db.read())
        .await?;
    if for_ai != Some(true) {
        let message =
            "This key was not made for an AI, so its changes would not wait for approval.";
        let answer = crate::answer::error(403, "forbidden", message, None);
        return Ok(answer);
    }
    let from = guard::address(&parts);
    let server = podnest_mcp::Server::connect_for(&own_address(&state), token, from).await?;
    let answer = server.answer(Request::from_parts(parts, body)).await;
    Ok(answer.map(axum::body::Body::new))
}
