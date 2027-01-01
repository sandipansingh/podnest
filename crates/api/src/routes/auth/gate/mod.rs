//! The login gate: a sign-in in front of an app.
//!
//! Caddy asks [`check`] before it passes a request on to a gated app. The app has another address
//! than the dashboard, so the browser never sends the dashboard's session there, and the app must
//! never get it. A visitor therefore gets a separate pass for that one address:
//!
//! 1. `check` finds no pass. It leaves a random cookie in the browser and sends it to the dashboard
//!    with a sealed ticket.
//! 2. [`start`], at the dashboard, knows who the visitor is. It sends the browser back with a
//!    sealed code that lasts one minute.
//! 3. [`enter`], at the app's address, takes the code only from the browser with the cookie of step
//!    1, so that nobody can sign someone else in with a link. It gives the browser the pass.
//!
//! The pass only names the session. Each check reads the session and the person's permissions
//! again, so signing out or leaving the team closes every app at once. Nothing needs to be stored.
//!
//! Caddy names the service in the header [`SERVICE`]. It replaces what a visitor sends under that
//! name, and removes it from requests to the dashboard.
//!
//! All addresses of single deploys share one route in Caddy, because each change to its config can
//! cost a visitor a request. There Caddy names no service but [`BY_ADDRESS`]. `check` finds the
//! deploy, and tells Caddy where it runs. If it does not answer there, Caddy asks [`waking`].

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Access, Actor, Target,
    areas::{
        app_sleep,
        deploys::{Addresses, Waking, can_open, is_https, is_stopped, port, wake},
        gate::{self, GateState, SetLoginGate},
        outside_sites,
        services::Found,
        system,
    },
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{deploys, sessions},
    kinds::DeployState,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, BASE, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    guard,
};

/// The header in which Caddy names the service that a visitor wants.
const SERVICE: &str = "x-podnest-service";
/// Stands for the service in [`SERVICE`] at the addresses of single deploys.
const BY_ADDRESS: &str = "by-address";
/// The path that Caddy sends to [`enter`] at every gated address, instead of to the app.
const ENTER: &str = "/.podnest/gate";

// Browsers accept `__Host-` only from the address itself, so an app cannot set these for another.
const PASS_COOKIE: &str = "__Host-podnest_gate";
const BROWSER_COOKIE: &str = "__Host-podnest_gate_browser";

/// Long enough to sign in with a second factor or a new password.
const TICKET_MS: i64 = 60 * 60 * 1000;
const CODE_MS: i64 = 60 * 1000;
/// A longer address would not fit into the redirects, so the visitor starts at `/` instead.
const LONGEST_PATH: usize = 2000;

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(check))
        .read(routes!(start))
        .read(routes!(enter))
        .read(routes!(waking))
        .read(routes!(read))
        .change::<SetLoginGate>(routes!(change))
}

/// What is sealed and given to the browser. `KIND` keeps one from being used as another.
trait Token: Serialize + DeserializeOwned {
    const KIND: &'static str;

    fn seal(&self, state: &AppState) -> Result<String> {
        state.cx.secrets.seal(&serde_json::to_vec(self).internal()?, Self::KIND)
    }

    /// Nothing if it is damaged, made up or of another kind.
    fn open(state: &AppState, sealed: &str) -> Option<Self> {
        let plain = state.cx.secrets.open(sealed, Self::KIND).ok()?;
        serde_json::from_slice(&plain).ok()
    }
}

/// One app at one address.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Door {
    service_id: String,
    host: String,
}

/// Where the visitor wanted to go, and from which browser.
#[derive(Serialize, Deserialize)]
struct Ticket {
    door: Door,
    /// The hash of the browser's cookie.
    browser: String,
    path: String,
    until: i64,
}

/// A ticket after the sign-in.
#[derive(Serialize, Deserialize)]
struct Code {
    ticket: Ticket,
    session_id: String,
}

#[derive(Serialize, Deserialize)]
struct Pass {
    door: Door,
    session_id: String,
}

impl Token for Ticket {
    const KIND: &'static str = "gate:ticket";
}

impl Token for Code {
    const KIND: &'static str = "gate:code";
}

impl Token for Pass {
    const KIND: &'static str = "gate:pass";
}

/// Whether a visitor may open an app. Caddy asks this before every request
#[utoipa::path(get, path = "/gate/check", operation_id = "check_gate",
    responses((status = 204, description = "Yes"), (status = 302, description = "Sign in first"),
        (status = 401, description = "Sign in first"), (status = 403, description = "No"),
        (status = 404, description = "There is no deploy at this address"),
        (status = 410, description = "This deploy is expired")))]
async fn check(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let Some((door, deploy)) = place(&state, &headers).await? else { return Ok(nothing_here()) };
    let db = state.cx.db.read();
    let (target, on) = behind(db, &door.service_id).await?;
    if !on {
        return Ok(go_on(deploy));
    }
    let pass = guard::cookie(&headers, PASS_COOKIE).and_then(|pass| Pass::open(&state, pass));
    if let Some(pass) = pass.filter(|pass| pass.door == door)
        && let Some((_, access)) = session(&state, &pass.session_id).await?
    {
        return Ok(if access.allows(gate::PERMISSION, &target) {
            go_on(deploy)
        } else {
            not_yours()
        });
    }
    if !wants_page(&headers) {
        return Ok(no_store((StatusCode::UNAUTHORIZED, "Sign in to open this app.\n")));
    }

    // The same cookie as before, if there is one, so that two tabs can sign in at once.
    let browser = match guard::cookie(&headers, BROWSER_COOKIE).filter(|value| value.len() == 43) {
        Some(browser) => browser.to_owned(),
        None => guard::new_token("")?,
    };
    let ticket = Ticket {
        door,
        browser: guard::hash_token(&browser),
        path: clean_path(text(&headers, "x-forwarded-uri")),
        until: state.cx.clock.now_ms() + TICKET_MS,
    };
    let to = format!("https://{}{}", dashboard(&state)?, start_path(&ticket.seal(&state)?));
    redirect(&to, Some(cookie(BROWSER_COOKIE, &browser, TICKET_MS)))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct StartQuery {
    ticket: String,
}

/// Go back to an app after signing in
#[utoipa::path(get, path = "/gate/start", operation_id = "start_gate",
    params(("ticket" = String, Query)),
    responses((status = 302, description = "On to the app, or to the sign-in page")))]
async fn start(
    State(state): State<AppState>,
    caller: Option<Caller>,
    Query(query): Query<StartQuery>,
) -> Result<Response, ApiError> {
    let now = state.cx.clock.now_ms();
    let ticket = Ticket::open(&state, &query.ticket).filter(|ticket| ticket.until > now);
    let Some(mut ticket) = ticket else { return Ok(too_old()) };
    // A key is no person in front of a browser, so only a session counts.
    let Some((caller, session_id)) = caller.and_then(|caller| {
        let session_id = caller.session_id.clone()?;
        Some((caller, session_id))
    }) else {
        let next = start_path(&query.ticket);
        return redirect(&format!("/sign-in?next={}", encode(&next)), None);
    };
    let allowed = match behind(state.cx.db.read(), &ticket.door.service_id).await {
        Ok((target, _)) => caller.access.allows(gate::PERMISSION, &target),
        Err(Error::NotFound { .. }) => false,
        Err(error) => return Err(error.into()),
    };
    if !allowed {
        return Ok(not_yours());
    }
    ticket.until = now + CODE_MS;
    let host = ticket.door.host.clone();
    let code = Code { ticket, session_id }.seal(&state)?;
    redirect(&format!("https://{host}{ENTER}?code={}", encode(&code)), None)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct EnterQuery {
    code: String,
}

/// Get the pass for an app. Caddy sends `/.podnest/gate` of every gated app here
#[utoipa::path(get, path = "/gate/enter", operation_id = "enter_gate",
    params(("code" = String, Query)),
    responses((status = 302, description = "On to the page the visitor wanted")))]
async fn enter(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EnterQuery>,
) -> Result<Response, ApiError> {
    let Some((door, _)) = place(&state, &headers).await? else { return Ok(nothing_here()) };
    let now = state.cx.clock.now_ms();
    let browser = guard::cookie(&headers, BROWSER_COOKIE).map(guard::hash_token);
    let code = Code::open(&state, &query.code).filter(|code| {
        let ticket = &code.ticket;
        ticket.until > now && ticket.door == door && Some(&ticket.browser) == browser.as_ref()
    });
    let Some(Code { ticket, session_id }) = code else { return Ok(too_old()) };
    let Some((session, _)) = session(&state, &session_id).await? else { return Ok(too_old()) };
    let pass = Pass { door, session_id }.seal(&state)?;
    let to = format!("https://{}{}", ticket.door.host, ticket.path);
    redirect(&to, Some(cookie(PASS_COOKIE, &pass, session.expires_at - now)))
}

/// Wake up a deploy that sleeps. Caddy asks this when the deploy at an address does not answer
///
/// Always after `check` let the same request through, so it does not ask who the visitor is.
#[utoipa::path(get, path = "/gate/waking", operation_id = "wake_deploy",
    responses((status = 503, description = "It wakes up, or it cannot start"),
        (status = 502, description = "It is live and does not answer"),
        (status = 404, description = "There is no deploy at this address")))]
async fn waking(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let Some((_, Some(deploy))) = place(&state, &headers).await? else {
        return Ok(nothing_here());
    };
    let (service, row) = (&deploy.found.service, &deploy.row);
    if deploy.stopped || !can_open(row) {
        return Ok(go_on(Some(deploy)));
    }
    if app_sleep::is_asleep(state.cx.db.read(), &service.id).await? {
        app_sleep::wake(&state.cx, service).await?;
        state.engine.wake();
        return Ok(waking_up("This app was asleep, because nobody visited it for a while."));
    }
    if service.live_deploy_id.as_ref() == Some(&row.id) {
        let message = "This app does not answer right now. Please try again in a moment.";
        return Ok(page(StatusCode::BAD_GATEWAY, "No answer", message));
    }
    if wake(&state.cx, service, &row.id).await? == Waking::Failed {
        let message = "This version did not start. Its log in Podnest says why.";
        return Ok(page(StatusCode::SERVICE_UNAVAILABLE, "It could not start", message));
    }
    state.engine.wake();
    Ok(waking_up("This version was asleep."))
}

/// For a person in front of a browser.
pub(crate) fn waking_up(why: &str) -> Response {
    let message = format!("{why} The page opens by itself in a few seconds.");
    let mut answer = page(StatusCode::SERVICE_UNAVAILABLE, "Waking up", &message);
    // Browsers load the page again after this time, and programs know when to try again.
    answer.headers_mut().insert("refresh", HeaderValue::from_static("2"));
    answer.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
    answer
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct LoginGate {
    /// Only signed-in people who may see the service can open it. This is its own choice. What its
    /// environment or project asks for is at `/services/{id}/visitor-access`
    pub on: bool,
}

/// Whether visitors of a service have to sign in
#[utoipa::path(get, path = "/services/{id}/login-gate", operation_id = "read_login_gate",
    params(("id" = String, Path)), responses((status = 200, body = LoginGate)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<LoginGate> {
    let db = state.cx.db.read();
    caller.require("services.read", &Found::find_active(db, &id).await?.target())?;
    Ok(Json(LoginGate { on: gate::is_own_on(db, &id).await? }))
}

/// Make visitors of a service sign in, or stop it
#[utoipa::path(put, path = "/services/{id}/login-gate", operation_id = "change_login_gate",
    params(("id" = String, Path)), request_body = LoginGate,
    responses((status = 200, body = Changed<LoginGate>)))]
async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path(service_id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(gate): Body<LoginGate>,
) -> Result<ChangeAnswer<GateState>, ApiError> {
    caller.change(&state, plan, SetLoginGate { service_id, on: gate.on }).await
}

/// Whom a person must be allowed to see to get through, and whether the gate is on. Behind it is a
/// service, or a program outside of Podnest, which belongs to the install.
async fn behind(db: &impl ConnectionTrait, id: &str) -> Result<(Target, bool)> {
    if outside_sites::is_one(id) {
        let site = outside_sites::read(db, id).await?;
        let site = site.ok_or_else(|| Error::not_found("outside site"))?;
        return Ok((system::target(db).await?, site.gate));
    }
    Ok((Found::find_active(db, id).await?.target(), gate::is_on(db, id).await?))
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

/// The deploy at its own address.
struct AtAddress {
    found: Found,
    /// A person stopped the app, and so all its versions.
    stopped: bool,
    row: deploys::Model,
}

/// Which app the visitor is at, and which deploy if it has the address for itself. `None` if there
/// is no deploy at the address.
async fn place(state: &AppState, headers: &HeaderMap) -> Result<Option<(Door, Option<AtAddress>)>> {
    let door = door(state, headers)?;
    if door.service_id != BY_ADDRESS {
        return Ok(Some((door, None)));
    }
    let name = door.host.split(':').next().unwrap_or_default();
    let db = state.cx.db.read();
    let found = Addresses::load(db, &state.config, state.cx.clock.now_ms(), [])
        .await?
        .find(db, name)
        .await?;
    let Some((found, row)) = found else { return Ok(None) };
    let door = Door { service_id: found.service.id.clone(), ..door };
    let stopped = is_stopped(db, &door.service_id).await?;
    Ok(Some((door, Some(AtAddress { found, stopped, row }))))
}

/// The visitor may go on. Caddy knows by itself where, or it is told which deploy.
fn go_on(deploy: Option<AtAddress>) -> Response {
    let Some(AtAddress { found, stopped, row }) = deploy else {
        return StatusCode::NO_CONTENT.into_response();
    };
    if stopped {
        let message = "Its owner can start it again.";
        return page(StatusCode::SERVICE_UNAVAILABLE, "This site is stopped", message);
    }
    if can_open(&row) {
        let port = port(&row).to_string();
        let scheme = if is_https(&row) { "https" } else { "http" };
        let to = [
            ("x-podnest-deploy", row.id),
            ("x-podnest-environment", found.service.environment_id),
            ("x-podnest-port", port),
            ("x-podnest-scheme", scheme.to_owned()),
        ];
        return (StatusCode::NO_CONTENT, to).into_response();
    }
    if row.state == DeployState::Ready {
        let message = "This version is too old to open. It can be deployed again in Podnest.";
        return page(StatusCode::GONE, "Expired", message);
    }
    page(StatusCode::NOT_FOUND, "Not ready", "This version is not ready, or it never was.")
}

/// The service whose visitor waits, for a question that is not about a single deploy.
pub(crate) fn service_of(state: &AppState, headers: &HeaderMap) -> Result<String> {
    Ok(door(state, headers)?.service_id)
}

/// Which app the visitor is at. Only Caddy may ask, and only for an app: what comes in through the
/// dashboard's own address is from a visitor.
fn door(state: &AppState, headers: &HeaderMap) -> Result<Door> {
    let missing = || Error::not_found("address");
    let host = text(headers, "host").to_ascii_lowercase();
    let odd = |b: u8| !b.is_ascii_alphanumeric() && !b"-.:".contains(&b);
    let name = host.split(':').next().unwrap_or_default().trim_end_matches('.');
    let own = state.config.dashboard_domain.as_deref();
    let is_own = own.is_some_and(|own| own.eq_ignore_ascii_case(name));
    if name.is_empty() || host.bytes().any(odd) || is_own {
        return Err(missing());
    }
    let service_id = text(headers, SERVICE).to_owned();
    if service_id.is_empty() { Err(missing()) } else { Ok(Door { service_id, host }) }
}

fn dashboard(state: &AppState) -> Result<&str> {
    let missing = || Error::conflict("The login gate needs PODNEST_DASHBOARD_DOMAIN.");
    state.config.dashboard_domain.as_deref().ok_or_else(missing)
}

/// The session and what its person may do now. Nothing if it ended or the person was disabled.
async fn session(state: &AppState, id: &str) -> Result<Option<(sessions::Model, Access)>> {
    let (db, now) = (state.cx.db.read(), state.cx.clock.now_ms());
    let session = sessions::Entity::find_by_id(id)
        .filter(sessions::Column::ExpiresAt.gt(now))
        .one(db)
        .await?;
    let Some(session) = session else { return Ok(None) };
    let access = Access::load(db, &Actor::person(&session.user_id, None), now).await?;
    Ok(access.is_active().then_some((session, access)))
}

/// Whether a person opens a page. Anything else, such as a script or a WebSocket, could not follow
/// a redirect to a sign-in page.
pub(crate) fn wants_page(headers: &HeaderMap) -> bool {
    let reads = matches!(text(headers, "x-forwarded-method"), "GET" | "HEAD");
    reads
        && match text(headers, "sec-fetch-mode") {
            // Browsers send this only over HTTPS, and old ones never.
            "" => text(headers, "accept").contains("text/html"),
            mode => mode == "navigate",
        }
}

/// A path of the app, or `/`. A browser reads `//` and `/\` as the start of another address.
fn clean_path(path: &str) -> String {
    let fine = path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && path.len() <= LONGEST_PATH
        && path.bytes().all(|b| b.is_ascii_graphic());
    if fine { path.to_owned() } else { "/".to_owned() }
}

fn start_path(ticket: &str) -> String {
    format!("{BASE}/gate/start?ticket={}", encode(ticket))
}

fn encode(value: &str) -> String {
    form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn cookie(name: &str, value: &str, ms: i64) -> String {
    format!("{name}={value}; Path=/; Max-Age={}; HttpOnly; Secure; SameSite=Lax", ms / 1000)
}

fn redirect(to: &str, cookie: Option<String>) -> Result<Response, ApiError> {
    let value = |text: &str| HeaderValue::from_str(text).internal();
    let mut response = no_store(StatusCode::FOUND);
    response.headers_mut().insert(header::LOCATION, value(to)?);
    if let Some(cookie) = cookie {
        response.headers_mut().insert(header::SET_COOKIE, value(&cookie)?);
    }
    Ok(response)
}

/// For answers that hold a code, or that change once the visitor signs in.
pub(crate) fn no_store(response: impl IntoResponse) -> Response {
    let headers = [(header::CACHE_CONTROL, "no-store"), (header::REFERRER_POLICY, "no-referrer")];
    (headers, response).into_response()
}

/// The same for an app that does not exist, so that nobody learns which ones do.
fn not_yours() -> Response {
    let message = "Your account may not open this app. Ask the team that runs it for access.";
    page(StatusCode::FORBIDDEN, "No access", message)
}

fn too_old() -> Response {
    let message = "This link is no longer valid, or it was made for another browser. Open the \
                   app again.";
    page(StatusCode::BAD_REQUEST, "Please try again", message)
}

pub(crate) fn nothing_here() -> Response {
    page(StatusCode::NOT_FOUND, "Nothing here", "There is no site at this address.")
}

/// Like the pages that Caddy shows by itself.
fn page(status: StatusCode, title: &str, message: &str) -> Response {
    let body = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <meta name=\"color-scheme\" content=\"light dark\"><title>{title}</title>\
         <body style=\"font:16px system-ui;max-width:32rem;margin:20vh auto;padding:0 1rem\">\
         <h1>{title}</h1><p>{message}</p></body></html>"
    );
    let kind = [(header::CONTENT_TYPE, "text/html; charset=utf-8")];
    no_store((status, kind, body))
}
