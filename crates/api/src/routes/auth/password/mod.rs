//! First setup, signing in with a password, changing it, and signing out.

mod own_sessions;
pub mod ticket;

use std::sync::LazyLock;

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Actor, ActorKind, Change, ROLE_OWNER, Target,
    areas::{
        account::sign_in_lasts_ms,
        password::{AccountRef, ChangePassword, account, strict_teams},
        two_factor::team::required_of,
    },
    record, set_instance_team,
};
use podnest_core::{Error, OrInternal, Result, Secret, clean_name, new_id, slug};
use podnest_db::{
    WriteTx,
    entities::{members, roles, sessions, teams, users},
    sea_orm::{ActiveValue::Set, ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Semaphore;
use utoipa::ToSchema;
use utoipa_axum::routes;

pub use own_sessions::{Fresh, Session};

use super::two_factor;
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    guard, later::Id,
};

const SHORTEST_PASSWORD: usize = 10;
/// Hashing a very long password would keep the server busy.
const LONGEST_PASSWORD: usize = 1000;

pub fn routes() -> Routes {
    own_sessions::routes()
        .read(routes!(setup))
        .read(routes!(sign_in))
        .read(routes!(sign_out))
        .read(routes!(me))
        .change::<ChangePassword>(routes!(change_password))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct Setup {
    /// From the link that the installer showed.
    pub token: String,
    pub email: String,
    pub name: String,
    #[schema(value_type = String)]
    pub password: Secret,
    /// The first team. Empty means your name.
    pub team_name: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SignIn {
    pub email: String,
    #[schema(value_type = String)]
    pub password: Secret,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SignedIn {
    pub user_id: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Me {
    pub id: String,
    pub email: String,
    pub name: String,
    pub two_factor: bool,
    pub teams: Vec<MyTeam>,
}

/// One role you have. There can be several for one team, each for another project.
#[derive(Debug, Serialize, ToSchema)]
pub struct MyTeam {
    pub id: String,
    pub name: String,
    pub role: String,
    /// None while `needs_two_factor` is true.
    pub permissions: Vec<String>,
    /// The team requires two-factor codes, and you have none. You reach nothing of the team until
    /// you set them up.
    #[schema(required = false)]
    pub needs_two_factor: bool,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = NewOwnPassword)]
pub struct NewPassword {
    #[schema(value_type = String)]
    pub current: Secret,
    #[schema(value_type = String)]
    pub new: Secret,
}

/// The password was right, but a two-factor code is needed too.
#[derive(Debug, Serialize, ToSchema)]
pub struct CodeNeeded {
    /// For `POST /sign-in/two-factor`. It works for 5 minutes.
    pub ticket: String,
}

/// Where a sign-in comes from.
pub struct Visitor {
    ip: std::net::IpAddr,
    user_agent: Option<String>,
    /// The hash of the session that this browser had until now.
    old_session: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for Visitor {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let agent = parts.headers.get(header::USER_AGENT).and_then(|agent| agent.to_str().ok());
        Ok(Self {
            ip: guard::address(parts),
            user_agent: agent.map(|agent| agent.chars().take(300).collect()),
            old_session: guard::cookie(&parts.headers, guard::SESSION_COOKIE)
                .map(guard::hash_token),
        })
    }
}

/// Create the first account. Works once, with the link that the installer showed
#[utoipa::path(post, path = "/setup", operation_id = "setup", request_body = Setup,
    responses((status = 201, body = SignedIn)))]
async fn setup(
    State(state): State<AppState>,
    visitor: Visitor,
    Body(new): Body<Setup>,
) -> Result<Response, ApiError> {
    let now = state.cx.clock.now_ms();
    let names = counted_names(&visitor, None);
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    state.tries.check(&names, now)?;
    let done = || Error::conflict("Podnest is already set up. Sign in instead.");
    if users::Entity::find().count(state.cx.db.read()).await? > 0 {
        return Err(done().into());
    }
    let file = state.config.setup_token_file();
    let token = tokio::fs::read_to_string(&file).await.unwrap_or_default();
    let token = token.trim();
    // Comparing hashes takes the same time however much of the token is right.
    if token.is_empty() || guard::hash_token(token) != guard::hash_token(&new.token) {
        state.tries.wrong(&names, now);
        let message = "This setup link is not valid. Use the one that the installer showed.";
        return Ok(crate::answer::error(403, "forbidden", message, Some("token")));
    }
    let email = clean_email(&new.email)?;
    let name = clean_name(&new.name)?;
    let team_name = match new.team_name.as_deref().map(str::trim) {
        None | Some("") => name.clone(),
        Some(team_name) => clean_name(team_name)?,
    };
    let password_hash = hash_password(new.password).await?;

    let tx = state.cx.db.begin_write().await?;
    if users::Entity::find().count(&*tx).await? > 0 {
        return Err(done().into());
    }
    let (user_id, team_id) = (new_id("usr"), new_id("team"));
    users::Entity::insert(users::ActiveModel {
        id: Set(user_id.clone()),
        email: Set(email.clone()),
        name: Set(name),
        password_hash: Set(Some(password_hash.into())),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await?;
    teams::Entity::insert(teams::ActiveModel {
        id: Set(team_id.clone()),
        slug: Set(slug(&team_name, |_| false)),
        name: Set(team_name),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await?;
    members::Entity::insert(members::ActiveModel {
        id: Set(new_id("mbr")),
        team_id: Set(team_id.clone()),
        user_id: Set(user_id.clone()),
        role_id: Set(ROLE_OWNER.to_owned()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await?;
    set_instance_team(&tx, &team_id).await?;
    let actor = Actor::person(&user_id, known(&visitor));
    let change = Change { after: json!({ "email": email }), ..Default::default() };
    record(&tx, &actor, "setup", &account(&tx, &user_id).await?, &change).await?;
    let cookie = start_session(&tx, &user_id, &visitor, now).await?;
    tx.commit().await?;
    if let Err(error) = tokio::fs::remove_file(&file).await {
        // Harmless, because setup is refused from now on.
        tracing::warn!("could not delete {}: {error}", file.display());
    }
    Ok((StatusCode::CREATED, session_answer(cookie, user_id)).into_response())
}

/// Sign in with a password
#[utoipa::path(post, path = "/sign-in", operation_id = "sign_in", request_body = SignIn,
    responses((status = 200, body = SignedIn), (status = 202, body = CodeNeeded)))]
async fn sign_in(
    State(state): State<AppState>,
    visitor: Visitor,
    Body(given): Body<SignIn>,
) -> Result<Response, ApiError> {
    let now = state.cx.clock.now_ms();
    let email = given.email.trim().to_lowercase();
    let names = counted_names(&visitor, Some(&email));
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    state.tries.check(&names, now)?;
    // Counted before the slow check, so that many tries at once cannot slip through.
    state.tries.wrong(&names, now);

    let user = users::Entity::find()
        .filter(users::Column::Email.eq(email.as_str()))
        .one(state.cx.db.read())
        .await?;
    let hash = user.as_ref().and_then(|user| user.password_hash.as_ref());
    let right = check_password(given.password, hash.map(|hash| hash.as_str().to_owned())).await?;

    let tx = state.cx.db.begin_write().await?;
    // Read again, because the password may have been changed during the slow check.
    let user = match user.filter(|_| right) {
        Some(checked) => users::Entity::find_by_id(&checked.id)
            .one(&*tx)
            .await?
            .filter(|now| now.password_hash == checked.password_hash && now.disabled_at.is_none()),
        None => None,
    };
    let Some(user) = user else {
        // Says the same, and does the same work, whether or not the account exists.
        record_failed(&tx, &visitor, "sign_in.failed", None).await?;
        tx.commit().await?;
        return Ok(refused("The email or the password is wrong."));
    };
    let answer = if user.totp_sealed.is_some() {
        let ticket = two_factor::first_step(&state, &user, "password")?;
        (StatusCode::ACCEPTED, Json(CodeNeeded { ticket })).into_response()
    } else {
        sign_in_done(&tx, &user.id, &visitor, "password", now).await?
    };
    tx.commit().await?;
    state.tries.clear(&email);
    names.iter().skip(1).for_each(|ip| state.tries.right(ip));
    Ok(answer)
}

/// Change your password
///
/// It ends your other sessions.
#[utoipa::path(post, path = "/me/password", operation_id = "change_my_password",
    request_body = NewPassword, responses((status = 200, body = Changed<Id>)))]
async fn change_password(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(given): Body<NewPassword>,
) -> Result<ChangeAnswer<AccountRef>, ApiError> {
    let user_id = caller.person()?.to_owned();
    let user = users::Entity::find_by_id(&user_id).one(state.cx.db.read()).await?;
    let Some(hash) = user.and_then(|user| user.password_hash) else {
        return Err(Error::conflict("Your account has no password.").into());
    };
    let hash = hash.as_str().to_owned();
    let now = state.cx.clock.now_ms();
    let name = format!("password:{user_id}");
    state.tries.check(&[&name], now)?;
    state.tries.wrong(&[&name], now);
    if !check_password(given.current, Some(hash.clone())).await? {
        return Err(Error::invalid("current", "This is not your current password.").into());
    }
    state.tries.clear(&name);
    let new = hash_password(given.new).await.map_err(|error| match error {
        Error::Invalid { message, .. } => Error::invalid("new", message),
        other => other,
    })?;
    let keep = caller.session_id.clone();
    caller.change(&state, plan, ChangePassword::new(user_id, new, hash, keep)).await
}

/// Sign out here
#[utoipa::path(post, path = "/sign-out", operation_id = "sign_out",
    responses((status = 204)))]
async fn sign_out(State(state): State<AppState>, caller: Caller) -> Result<Response, ApiError> {
    if let Some(session_id) = &caller.session_id {
        let tx = state.cx.db.begin_write().await?;
        sessions::Entity::delete_by_id(session_id).exec(&*tx).await?;
        let target = account(&tx, caller.person()?).await?;
        record(&tx, &caller.actor, "sign_out", &target, &Change::default()).await?;
        tx.commit().await?;
    }
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, session_cookie("", 0))]).into_response())
}

/// Who you are and what you may do
#[utoipa::path(get, path = "/me", operation_id = "read_me", responses((status = 200, body = Me)))]
async fn me(State(state): State<AppState>, caller: Caller) -> Answer<Me> {
    own_sessions::seen(&state, &caller).await?;
    let db = state.cx.db.read();
    let user = users::Entity::find_by_id(caller.person()?).one(db).await?;
    let user = user.ok_or(Error::SignedOut)?;
    let joined = members::Entity::find()
        .filter(members::Column::UserId.eq(user.id.as_str()))
        .all(db)
        .await?;
    let ids = joined.iter().map(|member| member.team_id.as_str());
    let teams = teams::Entity::find().filter(teams::Column::Id.is_in(ids)).all(db).await?;
    let ids = joined.iter().map(|member| member.role_id.as_str());
    let roles = roles::Entity::find().filter(roles::Column::Id.is_in(ids)).all(db).await?;
    let closed = match user.totp_sealed {
        Some(_) => Vec::new(),
        None => required_of(db, &user.id).await?,
    };
    let teams = joined.into_iter().filter_map(|member| {
        let needs_two_factor = closed.contains(&member.team_id);
        let team = teams.iter().find(|team| team.id == member.team_id)?;
        let role = roles.iter().find(|role| role.id == member.role_id)?;
        Some(MyTeam {
            id: team.id.clone(),
            name: team.name.clone(),
            role: role.name.clone(),
            permissions: match needs_two_factor {
                true => Vec::new(),
                false => serde_json::from_value(role.permissions.0.clone()).unwrap_or_default(),
            },
            needs_two_factor,
            project_id: member.project_id,
            environment_id: member.environment_id,
        })
    });
    Ok(Json(Me {
        teams: teams.collect(),
        id: user.id,
        email: user.email,
        name: user.name,
        two_factor: user.totp_sealed.is_some(),
    }))
}

/// What the tries of a sign-in are counted under: the account if it is known, then the address if it
/// stands for one visitor.
///
/// Whoever comes with the shared address can try one password on many accounts. Each account still
/// has its own limit, and a limit for the address would let one visitor lock out all the others.
pub(super) fn counted_names(visitor: &Visitor, account: Option<&str>) -> Vec<String> {
    let mut names: Vec<_> = account.map(str::to_owned).into_iter().collect();
    // Without an address, as in tests, only the account counts.
    let own = known(visitor).filter(|ip| Some(*ip) != guard::shared_address());
    names.extend(own.map(guard::counted_address));
    names
}

/// The answer to a sign-in that did not work.
pub(super) fn refused(message: &str) -> Response {
    crate::answer::error(401, "signed_out", message, None)
}

/// Records a sign-in that did not work. `user_id` only if the first step was right, because the
/// record goes to that person's team.
pub(super) async fn record_failed(
    tx: &WriteTx,
    visitor: &Visitor,
    event: &str,
    user_id: Option<&str>,
) -> Result<()> {
    let nobody = Actor { kind: ActorKind::Person, id: String::new(), ip: known(visitor) };
    let target = match user_id {
        Some(user_id) => account(tx, user_id).await?,
        None => Target {
            team_id: String::new(),
            project_id: None,
            environment_id: None,
            kind: "user",
            id: None,
        },
    };
    record(tx, &nobody, event, &target, &Change::default()).await?;
    Ok(())
}

/// Ends every sign-in that is not a company login: starts the session, or refuses because a team of
/// the person allows only company login. `with` says how, such as "passkey". Commit in both cases,
/// so that it is recorded.
///
/// Check before it that the person is not disabled. After a password it needs a two-factor code
/// if they are on.
pub async fn sign_in_done(
    tx: &WriteTx,
    user_id: &str,
    visitor: &Visitor,
    with: &str,
    now_ms: i64,
) -> Result<Response> {
    let session = let_in(tx, user_id, visitor, with, now_ms).await?;
    Ok(signed_in(session, user_id))
}

/// Also for the code after a company login, which counts for the teams of that company.
pub(super) fn signed_in(session: Option<String>, user_id: &str) -> Response {
    let Some(cookie) = session else {
        let message = "Your team allows only company login. Sign in with your company account.";
        return crate::answer::error(403, "company_login_needed", message, None);
    };
    session_answer(cookie, user_id.to_owned()).into_response()
}

/// Like [`sign_in_done`], for a page that answers in its own way. Gives the `Set-Cookie` header, or
/// nothing if the person needs their company login.
pub(super) async fn let_in(
    tx: &WriteTx,
    user_id: &str,
    visitor: &Visitor,
    with: &str,
    now_ms: i64,
) -> Result<Option<String>> {
    let_in_from(tx, user_id, visitor, with, None, now_ms).await
}

/// `company` is the team whose company login was the first step.
pub(super) async fn let_in_from(
    tx: &WriteTx,
    user_id: &str,
    visitor: &Visitor,
    with: &str,
    company: Option<&str>,
    now_ms: i64,
) -> Result<Option<String>> {
    let actor = Actor::person(user_id, known(visitor));
    let change = Change { after: json!({ "with": with }), ..Default::default() };
    let target = account(tx, user_id).await?;
    let strict = strict_teams(&**tx, user_id).await?;
    if !strict.is_empty() && !strict.iter().any(|team| Some(team.as_str()) == company) {
        record(tx, &actor, "sign_in.refused", &target, &change).await?;
        return Ok(None);
    }
    record(tx, &actor, "sign_in", &target, &change).await?;
    start_session(tx, user_id, visitor, now_ms).await.map(Some)
}

/// The answer to a sign-in that worked.
pub fn session_answer(cookie: String, user_id: String) -> impl IntoResponse {
    ([(header::SET_COOKIE, cookie)], Json(SignedIn { user_id }))
}

/// Makes a session and returns the `Set-Cookie` header for it. Only setup and company login call this
/// themselves. Every other way to sign in ends in [`sign_in_done`].
///
/// It replaces the session that this browser had for the same person.
pub async fn start_session(
    tx: &WriteTx,
    user_id: &str,
    visitor: &Visitor,
    now_ms: i64,
) -> Result<String> {
    let mut done = Condition::any().add(sessions::Column::ExpiresAt.lte(now_ms));
    if let Some(old) = &visitor.old_session {
        done = done.add(sessions::Column::TokenHash.eq(old.as_str()));
    }
    sessions::Entity::delete_many()
        .filter(sessions::Column::UserId.eq(user_id))
        .filter(done)
        .exec(&**tx)
        .await?;
    let token = guard::new_token("")?;
    let lasts_ms = sign_in_lasts_ms(&**tx).await?;
    sessions::Entity::insert(sessions::ActiveModel {
        id: Set(new_id("ses")),
        user_id: Set(user_id.to_owned()),
        token_hash: Set(guard::hash_token(&token)),
        ip: Set(known(visitor).map(|ip| ip.to_string())),
        user_agent: Set(visitor.user_agent.clone()),
        last_seen_at: Set(now_ms),
        expires_at: Set(now_ms + lasts_ms),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(session_cookie(&token, lasts_ms / 1000))
}

fn session_cookie(token: &str, seconds: i64) -> String {
    let name = guard::SESSION_COOKIE;
    format!("{name}={token}; Path=/; Max-Age={seconds}; HttpOnly; Secure; SameSite=Lax")
}

pub(super) fn known(visitor: &Visitor) -> Option<std::net::IpAddr> {
    Some(visitor.ip).filter(|ip| !ip.is_unspecified())
}

pub fn clean_email(email: &str) -> Result<String> {
    let email = email.trim().to_lowercase();
    let (name, domain) = email.split_once('@').unwrap_or_default();
    let odd = |c: char| c.is_whitespace() || c.is_control() || c == '@';
    if name.is_empty() || domain.is_empty() || domain.contains(odd) || email.len() > 254 {
        return Err(Error::invalid("email", "This is not an email address."));
    }
    Ok(email)
}

/// Each check needs 19 MB for a moment, so only two run at once.
static HASHING: Semaphore = Semaphore::const_new(2);

/// Checks the length and returns the Argon2id hash.
pub async fn hash_password(password: Secret) -> Result<String> {
    let length = password.expose().chars().count();
    if length < SHORTEST_PASSWORD {
        let message = format!("The password needs at least {SHORTEST_PASSWORD} characters.");
        return Err(Error::invalid("password", message));
    }
    if length > LONGEST_PASSWORD {
        return Err(Error::invalid("password", "The password is too long."));
    }
    let _turn = HASHING.acquire().await.internal()?;
    tokio::task::spawn_blocking(move || {
        let hash = Argon2::default().hash_password(password.expose().as_bytes());
        hash.map(|hash| hash.to_string()).map_err(|error| anyhow::anyhow!("{error}").into())
    })
    .await
    .internal()?
}

/// Takes the same time without a hash, so that nobody can measure whether an account exists.
pub async fn check_password(password: Secret, hash: Option<String>) -> Result<bool> {
    static NOBODY: LazyLock<String> = LazyLock::new(|| {
        Argon2::default().hash_password(b"nobody").map(|hash| hash.to_string()).unwrap_or_default()
    });
    if password.expose().chars().count() > LONGEST_PASSWORD {
        return Ok(false);
    }
    let _turn = HASHING.acquire().await.internal()?;
    tokio::task::spawn_blocking(move || {
        let known = hash.is_some();
        let hash = hash.unwrap_or_else(|| NOBODY.clone());
        let right = PasswordHash::new(&hash).is_ok_and(|hash| {
            Argon2::default().verify_password(password.expose().as_bytes(), &hash).is_ok()
        });
        right && known
    })
    .await
    .internal()
}
