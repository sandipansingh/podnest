//! Going to the company's page and coming back.
//!
//! Anyone on the internet can call these routes, and whoever owns a team chooses its provider. So
//! an answer counts only
//! - in the browser that started, at the same connection, once and within 10 minutes, and
//! - for people of the connection's own team.
//!
//! After the first time a person is known by the provider's own id for them, not by their email.

use std::net::IpAddr;

use axum::{
    Form, Json,
    extract::{FromRequestParts, Path, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
    response::{AppendHeaders, IntoResponse, Response},
};
use podnest_actions::{
    Actor, ActorKind, Change, Target,
    areas::{
        password::strict_teams,
        sso::{JOIN_ROLE, Settings, account_names, join_role, open, target},
        teams::ends::still_ahead,
        two_factor::team::{before_joining, required_of},
    },
    instance_team, record,
};
use podnest_core::{Error, Result, Secret, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{
        invites, linked_accounts, members, roles, scim_users, sessions, sso_connections, users,
    },
    kinds::SsoKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
};
use podnest_integrations::sign_in::{Callback, Kept, SignInProvider};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, ToSchema};

use super::{
    domain_of, domains, find_row, oidc,
    saml::{self, Failure},
    waiting::{self, Purpose, Step, Waiting},
};
use crate::{
    ApiError, AppState, Query, guard,
    routes::auth::{
        password::{Fresh, Visitor, clean_email, start_session},
        two_factor::after_company_login,
    },
};

/// `__Host-` stops the apps on other subdomains, which belong to other people, from setting it.
const COOKIE: &str = "__Host-podnest_sso";

/// Why nobody was signed in. The sign-in page shows a text for each: `/sign-in?problem=<code>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    /// The connection does not exist or is switched off.
    Off,
    /// The provider or the SAML helper cannot be reached, or the settings are wrong.
    Unavailable,
    TooMany,
    /// It took too long, was used already, or started in another browser.
    Expired,
    /// The provider refused, or its answer is not valid.
    Refused,
    /// No person of this team and no invite fits.
    Unknown,
    /// The provider gave no email that it has checked. Connect the account while signed in, or
    /// use the invite link.
    Unverified,
    /// Another account at the provider was used before with this email.
    Changed,
    /// The person has other teams too. They have to connect the account while signed in.
    OtherTeams,
    /// The invite was used, is too old, or is for another team.
    Invite,
    /// The invited person has an account. They have to sign in to it.
    HasAccount,
    /// The company account already belongs to somebody else here.
    Taken,
    /// Another team of the person allows only its own company login.
    CompanyLoginNeeded,
}

impl Problem {
    fn code(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Unavailable => "unavailable",
            Self::TooMany => "too_many",
            Self::Expired => "expired",
            Self::Refused => "refused",
            Self::Unknown => "unknown",
            Self::Unverified => "unverified",
            Self::Changed => "changed",
            Self::OtherTeams => "other_teams",
            Self::Invite => "invite",
            Self::HasAccount => "has_account",
            Self::Taken => "taken",
            Self::CompanyLoginNeeded => "company_login_needed",
        }
    }
}

/// Goes back to the sign-in page. A browser is asking here, so JSON would not help the person.
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        go_to(&format!("/sign-in?problem={}", self.code()), Vec::new())
    }
}

/// Something that is broken here, and not the person's fault.
impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        tracing::error!("company login: {error}");
        Self::Unavailable
    }
}

impl From<podnest_db::sea_orm::DbErr> for Problem {
    fn from(error: podnest_db::sea_orm::DbErr) -> Self {
        Error::from(error).into()
    }
}

fn go_to(place: &str, cookies: Vec<String>) -> Response {
    let cookies = cookies.into_iter().map(|cookie| (header::SET_COOKIE, cookie));
    let place = [(header::LOCATION, place), (header::CACHE_CONTROL, "no-store")];
    (StatusCode::SEE_OTHER, place, AppendHeaders(cookies)).into_response()
}

/// The browser needs `None` for SAML, where the provider's page sends a form. That is safe, because
/// the cookie alone does nothing: it fits one answer of the provider, once.
fn cookie(kind: SsoKind, token: &str) -> String {
    let same_site = match kind {
        SsoKind::Oidc => "Lax",
        SsoKind::Saml => "None",
    };
    let seconds = if token.is_empty() { 0 } else { waiting::MINUTES * 60 };
    format!("{COOKIE}={token}; Path=/; Max-Age={seconds}; HttpOnly; Secure; SameSite={same_site}")
}

/// The visitor's address.
pub(super) struct Ip(IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for Ip {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(guard::address(parts)))
    }
}

impl Ip {
    fn known(&self) -> Option<IpAddr> {
        Some(self.0).filter(|ip| !ip.is_unspecified())
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct StartQuery {
    /// The token of an invite, if the person came from its link.
    invite: Option<String>,
}

/// Go to the company's login page
#[utoipa::path(get, path = "/sso/{connection}/start", operation_id = "start_sso",
    params(("connection" = String, Path), StartQuery),
    responses((status = 303, description = "To the provider, or to `/sign-in?problem=…`")))]
pub(super) async fn start(
    State(state): State<AppState>,
    ip: Ip,
    Path(id): Path<String>,
    Query(query): Query<StartQuery>,
) -> Response {
    let invite = query.invite.filter(|token| !token.is_empty());
    let purpose = Purpose::SignIn { invite: invite.map(|token| guard::hash_token(&token)) };
    match begin(&state, &id, ip.0, purpose).await {
        Ok((url, cookie)) => go_to(&url, vec![cookie]),
        Err(problem) => problem.into_response(),
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Redirect {
    pub url: String,
}

/// Connect your company account
///
/// Go to the address in the answer. From then on you can sign in with that account, also if you
/// have other teams. It is not a `GET`, so that another website cannot start it for you.
#[utoipa::path(post, path = "/sso/{connection}/link", operation_id = "link_sso",
    params(("connection" = String, Path)), responses((status = 200, body = Redirect)))]
pub(super) async fn link(
    State(state): State<AppState>,
    ip: Ip,
    Fresh(caller): Fresh,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let user_id = caller.person()?.to_owned();
    let session_id = caller.session_id.clone().ok_or(Error::SignedOut)?;
    let row = find_row(&state, &id).await?;
    if !caller.access.sees_team(&row.team_id) {
        return Err(Error::not_found("company login").into());
    }
    let (url, cookie) = begin(&state, &id, ip.0, Purpose::Link { user_id, session_id })
        .await
        .map_err(|problem| match problem {
            Problem::TooMany => Error::TooMany,
            Problem::Off => Error::conflict("This company login is switched off."),
            _ => Error::conflict("The company's login page cannot be reached right now."),
        })?;
    Ok(([(header::SET_COOKIE, cookie)], Json(Redirect { url })).into_response())
}

/// Returns the provider's page and our cookie.
async fn begin(
    state: &AppState,
    id: &str,
    ip: IpAddr,
    purpose: Purpose,
) -> Result<(String, String), Problem> {
    let (row, settings) = enabled(state, id).await?;
    let now = state.cx.clock.now_ms();
    if waiting::is_full_for(ip, now) {
        return Err(Problem::TooMany);
    }
    let (url, step) = match row.kind {
        SsoKind::Oidc => {
            let redirect = super::address(&state.config, &row.id, "callback")
                .ok_or_else(|| Error::conflict("Podnest has no domain of its own."))?;
            let provider = provider(state, &row, &settings).await?;
            let start = provider.start(&redirect).await.map_err(|error| away(&row, error))?;
            (start.url, Step::Oidc(Box::new(start.kept)))
        }
        SsoKind::Saml => {
            let start = saml::start(&state.config, &row, &settings).await;
            let start = start.map_err(|failure| match failure {
                Failure::Refused(message) => away(&row, Error::conflict(message)),
                Failure::Other(error) => away(&row, error),
            })?;
            (start.url, Step::Saml { request_id: start.request_id })
        }
    };
    let waiting = Waiting { connection_id: row.id, purpose, step, ip, started_at: now };
    Ok((url, cookie(row.kind, &waiting::add(waiting)?)))
}

/// The reason goes only into Podnest's log. It can hold a part of what another server answered, and
/// the owner of a team decides which server that is.
fn away(row: &sso_connections::Model, error: Error) -> Problem {
    tracing::warn!("the company login {} does not work: {error}", row.id);
    Problem::Unavailable
}

async fn provider(
    state: &AppState,
    row: &sso_connections::Model,
    settings: &Settings,
) -> Result<Box<dyn SignInProvider>> {
    let first_team = instance_team(state.cx.db.read()).await? == row.team_id;
    oidc(settings, first_team)
}

async fn enabled(
    state: &AppState,
    id: &str,
) -> Result<(sso_connections::Model, Settings), Problem> {
    let row = sso_connections::Entity::find_by_id(id).one(state.cx.db.read()).await?;
    let row = row.filter(|row| row.enabled).ok_or(Problem::Off)?;
    let settings = open(&state.cx.secrets, &row)?;
    Ok((row, settings))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct Answered {
    #[param(value_type = Option<String>)]
    code: Option<Secret>,
    #[param(value_type = Option<String>)]
    state: Option<Secret>,
}

/// Come back from OpenID Connect
#[utoipa::path(get, path = "/sso/{connection}/callback", operation_id = "finish_sso",
    params(("connection" = String, Path), Answered),
    responses((status = 303, description = "To `/`, or to `/sign-in?problem=…`")))]
pub(super) async fn callback(
    State(state): State<AppState>,
    ip: Ip,
    visitor: Visitor,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<Answered>,
) -> Response {
    finish(&state, &id, ip, &visitor, &headers, Said::Oidc(query)).await
}

#[derive(Deserialize, ToSchema)]
pub(super) struct SamlForm {
    #[serde(rename = "SAMLResponse")]
    saml_response: String,
}

/// Come back from SAML
#[utoipa::path(post, path = "/sso/{connection}/callback", operation_id = "finish_sso_with_form",
    params(("connection" = String, Path)),
    request_body(content = SamlForm, content_type = "application/x-www-form-urlencoded"),
    responses((status = 303, description = "To `/`, or to `/sign-in?problem=…`")))]
pub(super) async fn callback_with_form(
    State(state): State<AppState>,
    ip: Ip,
    visitor: Visitor,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<SamlForm>,
) -> Response {
    finish(&state, &id, ip, &visitor, &headers, Said::Saml(form.saml_response)).await
}

/// What came back through the browser.
enum Said {
    Oidc(Answered),
    Saml(String),
}

impl Said {
    /// Whether it can be the answer to this start. For SAML only the helper can tell, later.
    fn fits(&self, step: &Step) -> bool {
        match (step, self) {
            (Step::Oidc(kept), Self::Oidc(Answered { state: Some(state), .. })) => {
                Callback::new(Secret::from(""), state, (**kept).clone()).is_ok()
            }
            (Step::Saml { .. }, Self::Saml(_)) => true,
            _ => false,
        }
    }
}

/// Who signed in at the provider.
struct Who {
    /// Together with the provider's name, because a new provider can use the same ids for others.
    subject: String,
    /// Only if the provider checked it.
    email: Option<String>,
    name: Option<String>,
}

async fn finish(
    state: &AppState,
    id: &str,
    ip: Ip,
    visitor: &Visitor,
    headers: &HeaderMap,
    said: Said,
) -> Response {
    let now = state.cx.clock.now_ms();
    // Taking it first makes every answer count once, also one that is refused below. An answer to
    // another tab, or one that another website made up, takes nothing and leaves the cookie.
    let fits = |waiting: &Waiting| waiting.connection_id == id && said.fits(&waiting.step);
    let waiting = guard::cookie(headers, COOKIE).and_then(|token| waiting::take(token, now, fits));
    let Some(waiting) = waiting else {
        return Problem::Expired.into_response();
    };
    let (row, settings) = match enabled(state, id).await {
        Ok(found) => found,
        Err(problem) => return problem.into_response(),
    };
    let done_with_it = cookie(row.kind, "");
    let result = async {
        let who = ask_provider(state, &row, &settings, waiting.step, said).await?;
        let admitted =
            admit(state, &row, &settings, &who, waiting.purpose, ip.known(), visitor).await;
        admitted.map_err(|problem| (problem, None))
    };
    let (problem, reason) = match result.await {
        Ok(Admitted::Connected) => return go_to("/", vec![done_with_it]),
        Ok(Admitted::In(session)) => return go_to("/", vec![session, done_with_it]),
        Ok(Admitted::NeedsCode(ticket)) => {
            // After the #, so that it does not get into the log of any server.
            return go_to(&format!("/sign-in#ticket={ticket}"), vec![done_with_it]);
        }
        Err(failed) => failed,
    };
    let nobody = Actor { kind: ActorKind::Person, id: String::new(), ip: ip.known() };
    let after = json!({ "problem": problem.code(), "reason": reason });
    let written = async {
        let tx = state.cx.db.begin_write().await?;
        let change = Change { after, ..Default::default() };
        record(&tx, &nobody, "sign_in.failed", &target(&row), &change).await?;
        tx.commit().await
    };
    if let Err(error) = written.await {
        tracing::error!("could not write down a failed company login: {error}");
    }
    go_to(&format!("/sign-in?problem={}", problem.code()), vec![done_with_it])
}

/// With a problem, there can be a reason for the owner of the connection.
async fn ask_provider(
    state: &AppState,
    row: &sso_connections::Model,
    settings: &Settings,
    step: Step,
    said: Said,
) -> Result<Who, (Problem, Option<String>)> {
    match (step, said) {
        (Step::Oidc(kept), Said::Oidc(answer)) => {
            ask_oidc(state, row, settings, *kept, answer).await.map_err(|problem| (problem, None))
        }
        (Step::Saml { request_id }, Said::Saml(response)) => {
            let person = saml::finish(&state.config, row, settings, &request_id, &response);
            let person = person.await.map_err(|failure| match failure {
                // This text is the helper's own.
                Failure::Refused(reason) => (Problem::Refused, Some(reason)),
                Failure::Other(error) => (away(row, error), None),
            })?;
            Ok(Who {
                subject: subject(settings, "idp_issuer", &person.name_id),
                // SAML has no word for a checked address. It is the company's own directory, and
                // `admit` believes it only for the people and domains of that company.
                email: person.email,
                name: person.name,
            })
        }
        _ => Err((Problem::Refused, None)),
    }
}

async fn ask_oidc(
    state: &AppState,
    row: &sso_connections::Model,
    settings: &Settings,
    kept: Kept,
    answer: Answered,
) -> Result<Who, Problem> {
    let (Some(code), Some(returned)) = (answer.code, answer.state) else {
        return Err(Problem::Refused);
    };
    let callback = Callback::new(code, &returned, kept).map_err(|_| Problem::Refused)?;
    let provider = provider(state, row, settings).await?;
    let profile = provider.finish(&callback).await.map_err(|error| {
        away(row, error);
        Problem::Refused
    })?;
    Ok(Who {
        subject: subject(settings, "issuer", &profile.subject),
        email: profile.email.filter(|_| profile.email_verified),
        name: profile.name,
    })
}

fn subject(settings: &Settings, issuer: &str, id: &str) -> String {
    format!("{} {id}", settings.get(issuer).map(Secret::expose).unwrap_or_default())
}

enum Admitted {
    /// The account of a signed-in person.
    Connected,
    /// With the cookie of a new session.
    In(String),
    /// A team of the person requires two-factor codes, and they have them. This is the ticket for
    /// the second step.
    NeedsCode(String),
}

/// Lets the person in, or connects their account.
async fn admit(
    state: &AppState,
    row: &sso_connections::Model,
    settings: &Settings,
    who: &Who,
    purpose: Purpose,
    ip: Option<IpAddr>,
    visitor: &Visitor,
) -> Result<Admitted, Problem> {
    let now = state.cx.clock.now_ms();
    let tx = state.cx.db.begin_write().await?;
    let session = match purpose {
        Purpose::Link { user_id, session_id } => {
            let session = sessions::Entity::find_by_id(session_id)
                .filter(sessions::Column::UserId.eq(&user_id))
                .filter(sessions::Column::ExpiresAt.gt(now))
                .one(&*tx)
                .await?;
            session.ok_or(Problem::Expired)?;
            connect(&tx, row, who, &user_id).await?;
            let actor = Actor::person(&user_id, ip);
            let change = Change { after: json!({ "connection": row.name }), ..Default::default() };
            record(&tx, &actor, "sso.link", &about(row, &user_id), &change).await?;
            Admitted::Connected
        }
        Purpose::SignIn { invite } => {
            let user_id = recognize(&tx, row, settings, who, invite, ip, now).await?;
            let actor = Actor::person(&user_id, ip);
            let change = Change { after: json!({ "connection": row.name }), ..Default::default() };
            let strict = strict_teams(&*tx, &user_id).await?;
            if !strict.is_empty() && !strict.contains(&row.team_id) {
                // Nothing else of this sign-in counts.
                drop(tx);
                let tx = state.cx.db.begin_write().await?;
                record(&tx, &actor, "sign_in.refused", &about(row, &user_id), &change).await?;
                tx.commit().await?;
                return Err(Problem::CompanyLoginNeeded);
            }
            let user = users::Entity::find_by_id(&user_id).one(&*tx).await?;
            let user = user.ok_or(Problem::Unknown)?;
            // Without codes they get in, but only as far as setting them up.
            if user.totp_sealed.is_some() && !required_of(&*tx, &user_id).await?.is_empty() {
                Admitted::NeedsCode(after_company_login(state, &user, &row.team_id)?)
            } else {
                record(&tx, &actor, "sign_in", &about(row, &user_id), &change).await?;
                Admitted::In(start_session(&tx, &user_id, visitor, now).await?)
            }
        }
    };
    tx.commit().await?;
    Ok(session)
}

fn about(row: &sso_connections::Model, user_id: &str) -> Target {
    Target { kind: "user", id: Some(user_id.to_owned()), ..target(row) }
}

/// A signed-in person connects this company account. It takes the place of an older one.
async fn connect(
    tx: &WriteTx,
    row: &sso_connections::Model,
    who: &Who,
    user_id: &str,
) -> Result<(), Problem> {
    let user = users::Entity::find_by_id(user_id).one(&**tx).await?;
    if user.is_none_or(|user| user.disabled_at.is_some()) || !is_member(tx, row, user_id).await? {
        return Err(Problem::Unknown);
    }
    let known = linked(tx, row, who).await?;
    if known.is_some_and(|known| known.user_id != user_id) {
        return Err(Problem::Taken);
    }
    let [_, confirmed] = account_names(&row.id);
    save_link(tx, row, user_id, confirmed, who).await
}

/// Finds out who of Podnest's people this is. Nobody else gets in.
async fn recognize(
    tx: &WriteTx,
    row: &sso_connections::Model,
    settings: &Settings,
    who: &Who,
    invite: Option<String>,
    ip: Option<IpAddr>,
    now: i64,
) -> Result<String, Problem> {
    let known = linked(tx, row, who).await?;
    let given = match invite {
        None => None,
        // Having the token proves as much as an email would.
        Some(hash) => {
            let found = open_invites(row, now).filter(invites::Column::TokenHash.eq(hash));
            Some(found.one(&**tx).await?.ok_or(Problem::Invite)?)
        }
    };
    if let Some(known) = &known
        && is_member(tx, row, &known.user_id).await?
    {
        let user = users::Entity::find_by_id(&known.user_id).one(&**tx).await?;
        let user = user.filter(|user| user.disabled_at.is_none()).ok_or(Problem::Unknown)?;
        let [_, confirmed] = account_names(&row.id);
        if known.provider != confirmed {
            has_no_other_team(tx, row, &user.id).await?;
        }
        return Ok(user.id);
    }

    // The first time, or the first time since the person left the team.
    let email = who.email.as_deref().and_then(|email| clean_email(email).ok());
    let inside = |email: &String| domain_of(email).is_some_and(|d| domains(row).contains(&d));
    if given.is_none() && email.is_none() {
        return Err(Problem::Unverified);
    }
    let by_token = given.is_some();
    let email = match &given {
        Some(invite) => clean_email(&invite.email)?,
        None => email.filter(inside).ok_or(Problem::Unknown)?,
    };
    let invite = match given {
        Some(invite) => Some(invite),
        None => {
            // SCIM and people write emails in their own way.
            let found = open_invites(row, now).all(&**tx).await?;
            found.into_iter().find(|invite| clean_email(&invite.email).is_ok_and(|e| e == email))
        }
    };
    let user =
        users::Entity::find().filter(users::Column::Email.eq(email.as_str())).one(&**tx).await?;
    let user_id = match user {
        Some(user) => {
            if by_token && known.as_ref().is_none_or(|known| known.user_id != user.id) {
                return Err(Problem::HasAccount);
            }
            if user.disabled_at.is_some() {
                return Err(Problem::Unknown);
            }
            let connected = known.is_some();
            if known.is_some_and(|known| known.user_id != user.id) {
                return Err(Problem::Taken);
            }
            has_no_other_team(tx, row, &user.id).await?;
            if !is_member(tx, row, &user.id).await? {
                let invite = invite.ok_or(Problem::Unknown)?;
                is_not_switched_off(tx, row, &user.id).await?;
                // Its email does not prove whose account it is. Somebody else could have made it,
                // with a password of their own.
                if !connected {
                    return Err(Problem::HasAccount);
                }
                join(tx, &invite, &user.id, ip, now).await?;
            } else if has_link(tx, row, &user.id).await? {
                return Err(Problem::Changed);
            }
            user.id
        }
        None => {
            // Only for an email that has no account yet. With one, it could be somebody whom the
            // team has removed, or somebody else who made the account.
            let role = match (&invite, settings.get(JOIN_ROLE)) {
                (None, Some(role)) => join_role(tx, &row.team_id, role.expose()).await?,
                _ => None,
            };
            if invite.is_none() && role.is_none() {
                return Err(Problem::Unknown);
            }
            if known.is_some() {
                return Err(Problem::Taken);
            }
            let user_id = new_id("usr");
            let name = who.name.as_deref().and_then(|name| clean_name(name).ok());
            users::Entity::insert(users::ActiveModel {
                id: Set(user_id.clone()),
                name: Set(name.unwrap_or_else(|| email.clone())),
                email: Set(email),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
            match (&invite, role) {
                (Some(invite), _) => join(tx, invite, &user_id, ip, now).await?,
                (None, Some(role)) => join_without_invite(tx, row, &role, &user_id, ip).await?,
                (None, None) => return Err(Problem::Unknown),
            }
            user_id
        }
    };
    let [name, _] = account_names(&row.id);
    save_link(tx, row, &user_id, name, who).await?;
    Ok(user_id)
}

fn open_invites(
    row: &sso_connections::Model,
    now: i64,
) -> podnest_db::sea_orm::Select<invites::Entity> {
    invites::Entity::find()
        .filter(invites::Column::TeamId.eq(&row.team_id))
        .filter(invites::Column::UsedAt.is_null())
        .filter(invites::Column::ExpiresAt.gt(now))
        .filter(still_ahead(invites::Column::EndsAt, now))
}

async fn join(
    tx: &WriteTx,
    invite: &invites::Model,
    user_id: &str,
    ip: Option<IpAddr>,
    now: i64,
) -> Result<(), Problem> {
    before_joining(tx, &invite.team_id, user_id).await?;
    members::Entity::insert(members::ActiveModel {
        id: Set(new_id("mbr")),
        team_id: Set(invite.team_id.clone()),
        user_id: Set(user_id.to_owned()),
        role_id: Set(invite.role_id.clone()),
        project_id: Set(invite.project_id.clone()),
        environment_id: Set(invite.environment_id.clone()),
        ends_at: Set(invite.ends_at),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    let mut used = invite.clone().into_active_model();
    used.used_at = Set(Some(now));
    used.update(&**tx).await?;
    let target = Target {
        team_id: invite.team_id.clone(),
        project_id: None,
        environment_id: None,
        kind: "invite",
        id: Some(invite.id.clone()),
    };
    let after = json!({ "email": invite.email, "role_id": invite.role_id });
    let change = Change { after, ..Default::default() };
    record(tx, &Actor::person(user_id, ip), "invites.accept", &target, &change).await?;
    Ok(())
}

async fn join_without_invite(
    tx: &WriteTx,
    row: &sso_connections::Model,
    role: &roles::Model,
    user_id: &str,
    ip: Option<IpAddr>,
) -> Result<(), Problem> {
    before_joining(tx, &row.team_id, user_id).await?;
    members::Entity::insert(members::ActiveModel {
        id: Set(new_id("mbr")),
        team_id: Set(row.team_id.clone()),
        user_id: Set(user_id.to_owned()),
        role_id: Set(role.id.clone()),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    let after = json!({ "connection": row.name, "role": role.name, "role_id": role.id });
    let change = Change { after, ..Default::default() };
    record(tx, &Actor::person(user_id, ip), "sso.join", &about(row, user_id), &change).await?;
    Ok(())
}

async fn linked(
    tx: &WriteTx,
    row: &sso_connections::Model,
    who: &Who,
) -> Result<Option<linked_accounts::Model>> {
    let found = linked_accounts::Entity::find()
        .filter(linked_accounts::Column::Provider.is_in(account_names(&row.id)))
        .filter(linked_accounts::Column::Subject.eq(&who.subject));
    Ok(found.one(&**tx).await?)
}

async fn has_link(tx: &WriteTx, row: &sso_connections::Model, user_id: &str) -> Result<bool> {
    let found = linked_accounts::Entity::find()
        .filter(linked_accounts::Column::Provider.is_in(account_names(&row.id)))
        .filter(linked_accounts::Column::UserId.eq(user_id));
    Ok(found.count(&**tx).await? > 0)
}

async fn save_link(
    tx: &WriteTx,
    row: &sso_connections::Model,
    user_id: &str,
    name: String,
    who: &Who,
) -> Result<(), Problem> {
    linked_accounts::Entity::delete_many()
        .filter(linked_accounts::Column::Provider.is_in(account_names(&row.id)))
        .filter(linked_accounts::Column::UserId.eq(user_id))
        .exec(&**tx)
        .await?;
    linked_accounts::Entity::insert(linked_accounts::ActiveModel {
        id: Set(new_id("lnk")),
        user_id: Set(user_id.to_owned()),
        provider: Set(name),
        subject: Set(who.subject.clone()),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

async fn is_member(tx: &WriteTx, row: &sso_connections::Model, user_id: &str) -> Result<bool> {
    let found = members::Entity::find()
        .filter(members::Column::TeamId.eq(&row.team_id))
        .filter(members::Column::UserId.eq(user_id));
    Ok(found.count(&**tx).await? > 0)
}

/// SCIM keeps a row for everyone the company sent. Without a place in the team, the company has
/// switched that person off, and only the company can bring them back.
async fn is_not_switched_off(
    tx: &WriteTx,
    row: &sso_connections::Model,
    user_id: &str,
) -> Result<(), Problem> {
    let sent = scim_users::Entity::find()
        .filter(scim_users::Column::TeamId.eq(&row.team_id))
        .filter(scim_users::Column::UserId.eq(user_id));
    if sent.count(&**tx).await? > 0 { Err(Problem::Unknown) } else { Ok(()) }
}

/// Whoever owns a team chooses its provider, and could sign in as anyone in it. A session opens all
/// teams of a person, so for somebody with other teams that is not enough. The first team's Owner
/// owns the whole server anyway, so nothing is gained there by refusing.
async fn has_no_other_team(
    tx: &WriteTx,
    row: &sso_connections::Model,
    user_id: &str,
) -> Result<(), Problem> {
    if row.team_id == instance_team(&**tx).await? {
        return Ok(());
    }
    let others = members::Entity::find()
        .filter(members::Column::UserId.eq(user_id))
        .filter(members::Column::TeamId.ne(&row.team_id));
    if others.count(&**tx).await? > 0 { Err(Problem::OtherTeams) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use podnest_actions::testing::Team;
    use podnest_core::Config;
    use podnest_db::{testing::both, values::Json};

    use super::*;
    use crate::EngineClient;

    #[tokio::test]
    async fn only_the_first_teams_provider_may_be_in_a_private_network() {
        both(|db| async move {
            let (cx, first) = Team::new(db).await;
            let second = Team::add(&cx, "second").await;
            let config = Config::default();
            let state = AppState::new(cx, EngineClient::new(&config.engine_socket), &config);
            let settings: Settings = [
                ("issuer", "http://10.255.255.1:1"),
                ("client_id", "podnest"),
                ("client_secret", "hunter2"),
            ]
            .map(|(name, value)| (name.to_owned(), Secret::from(value)))
            .into();
            let refused = async |team: &Team| {
                let row = sso_connections::Model {
                    id: "sso_test".into(),
                    team_id: team.id.clone(),
                    kind: SsoKind::Oidc,
                    name: "Acme".into(),
                    settings_sealed: String::new().into(),
                    domains: Json(json!([])),
                    enabled: true,
                };
                let provider = provider(&state, &row, &settings).await.unwrap();
                let start = provider.start("https://deploy.example.com/callback");
                // Nobody answers there. Some networks say so at once, and others never do.
                match tokio::time::timeout(Duration::from_secs(1), start).await {
                    Ok(answer) => {
                        answer.err().unwrap().public_message().contains("private network")
                    }
                    Err(_) => false,
                }
            };
            assert!(refused(&second).await);
            assert!(!refused(&first).await);
        })
        .await;
    }
}
