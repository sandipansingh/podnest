//! First setup, signing in with a password, and signing out.

use std::sync::LazyLock;

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use podnest_actions::{Actor, ActorKind, Change, ROLE_OWNER, Target, record, set_instance_team};
use podnest_core::{Error, OrInternal, Result, Secret, clean_name, new_id, slug};
use podnest_db::{
    WriteTx,
    entities::{members, roles, sessions, teams, users},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Semaphore;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, Routes, guard,
    later::{self, Id},
};

const SESSION_DAYS: i64 = 30;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const SHORTEST_PASSWORD: usize = 10;
/// Hashing a very long password would keep the server busy.
const LONGEST_PASSWORD: usize = 1000;

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(setup))
        .read(routes!(sign_in))
        .read(routes!(sign_out))
        .read(routes!(me))
        .planned([
            later::change::<NewPassword, Id>(Method::POST, "/me/password", "Change your password"),
            later::list::<Session>("/me/sessions", "Where you are signed in"),
            later::act::<Id>(Method::DELETE, "/me/sessions/{id}", "Sign out somewhere else"),
            later::act::<TwoFactor>(Method::POST, "/me/two-factor", "Start using two-factor codes"),
            later::change::<Code, Id>(
                Method::POST,
                "/me/two-factor/confirm",
                "Switch them on with a first code",
            ),
            later::act::<Id>(Method::DELETE, "/me/two-factor", "Stop using two-factor codes"),
        ])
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
    pub permissions: Vec<String>,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewPassword {
    pub current: String,
    pub new: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Session {
    pub id: String,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub last_seen_at: i64,
    pub current: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TwoFactor {
    /// For the authenticator app. Shown only this once.
    pub secret: String,
    pub url: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct Code {
    pub code: String,
}

/// Where a sign-in comes from.
pub struct Visitor {
    ip: std::net::IpAddr,
    user_agent: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for Visitor {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let agent = parts.headers.get(header::USER_AGENT).and_then(|agent| agent.to_str().ok());
        Ok(Self {
            ip: guard::address(parts),
            user_agent: agent.map(|agent| agent.chars().take(300).collect()),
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
    let ip = guard::counted_address(visitor.ip);
    state.tries.check(&[&ip], now)?;
    let done = || Error::conflict("Podnest is already set up. Sign in instead.");
    if users::Entity::find().count(state.cx.db.read()).await? > 0 {
        return Err(done().into());
    }
    let file = state.config.setup_token_file();
    let token = tokio::fs::read_to_string(&file).await.unwrap_or_default();
    let token = token.trim();
    // Comparing hashes takes the same time however much of the token is right.
    if token.is_empty() || guard::hash_token(token) != guard::hash_token(&new.token) {
        state.tries.wrong(&[&ip], now);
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
    record(&tx, &actor, "setup", &user_target(Some(team_id), Some(&user_id)), &change).await?;
    let cookie = start_session(&tx, &user_id, &visitor, now).await?;
    tx.commit().await?;
    if let Err(error) = tokio::fs::remove_file(&file).await {
        // Harmless, because setup is refused from now on.
        tracing::warn!("could not delete {}: {error}", file.display());
    }
    let cookie = [(header::SET_COOKIE, cookie)];
    Ok((StatusCode::CREATED, cookie, Json(SignedIn { user_id })).into_response())
}

/// Sign in with a password
#[utoipa::path(post, path = "/sign-in", operation_id = "sign_in", request_body = SignIn,
    responses((status = 200, body = SignedIn)))]
async fn sign_in(
    State(state): State<AppState>,
    visitor: Visitor,
    Body(given): Body<SignIn>,
) -> Result<Response, ApiError> {
    let now = state.cx.clock.now_ms();
    let email = given.email.trim().to_lowercase();
    let ip = guard::counted_address(visitor.ip);
    let counted: [&str; 2] = [&email, &ip];
    // Without an address, as in tests, only the email counts.
    let counted = if visitor.ip.is_unspecified() { &counted[..1] } else { &counted[..] };
    state.tries.check(counted, now)?;
    // Counted before the slow check, so that many tries at once cannot slip through.
    state.tries.wrong(counted, now);

    let user = users::Entity::find()
        .filter(users::Column::Email.eq(email.as_str()))
        .one(state.cx.db.read())
        .await?;
    let hash = user.as_ref().and_then(|user| user.password_hash.as_ref());
    let right = check_password(given.password, hash.map(|hash| hash.as_str().to_owned())).await?;
    let user = user.filter(|user| right && user.disabled_at.is_none());

    let tx = state.cx.db.begin_write().await?;
    let Some(user) = user else {
        // Says the same, and does the same work, whether or not the account exists.
        let nobody = Actor { kind: ActorKind::Person, id: String::new(), ip: known(&visitor) };
        let target = user_target(None, None);
        record(&tx, &nobody, "sign_in.failed", &target, &Change::default()).await?;
        tx.commit().await?;
        let message = "The email or the password is wrong.";
        return Ok(crate::answer::error(401, "signed_out", message, None));
    };
    let actor = Actor::person(&user.id, known(&visitor));
    let target = user_target(first_team(&tx, &user.id).await?, Some(&user.id));
    record(&tx, &actor, "sign_in", &target, &Change::default()).await?;
    let cookie = start_session(&tx, &user.id, &visitor, now).await?;
    tx.commit().await?;
    state.tries.clear(&email);
    state.tries.right(&ip);
    Ok(([(header::SET_COOKIE, cookie)], Json(SignedIn { user_id: user.id })).into_response())
}

/// Sign out here
#[utoipa::path(post, path = "/sign-out", operation_id = "sign_out",
    responses((status = 204)))]
async fn sign_out(State(state): State<AppState>, caller: Caller) -> Result<Response, ApiError> {
    if let Some(session_id) = &caller.session_id {
        let tx = state.cx.db.begin_write().await?;
        sessions::Entity::delete_by_id(session_id).exec(&*tx).await?;
        let user_id = caller.person()?;
        let target = user_target(first_team(&tx, user_id).await?, Some(user_id));
        record(&tx, &caller.actor, "sign_out", &target, &Change::default()).await?;
        tx.commit().await?;
    }
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, session_cookie("", 0))]).into_response())
}

/// Who you are and what you may do
#[utoipa::path(get, path = "/me", operation_id = "read_me", responses((status = 200, body = Me)))]
async fn me(State(state): State<AppState>, caller: Caller) -> Answer<Me> {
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
    let teams = joined.into_iter().filter_map(|member| {
        let team = teams.iter().find(|team| team.id == member.team_id)?;
        let role = roles.iter().find(|role| role.id == member.role_id)?;
        Some(MyTeam {
            id: team.id.clone(),
            name: team.name.clone(),
            role: role.name.clone(),
            permissions: serde_json::from_value(role.permissions.0.clone()).unwrap_or_default(),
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

/// Makes a session and returns the `Set-Cookie` header for it. Every way to sign in ends here.
pub async fn start_session(
    tx: &WriteTx,
    user_id: &str,
    visitor: &Visitor,
    now_ms: i64,
) -> Result<String> {
    sessions::Entity::delete_many()
        .filter(sessions::Column::UserId.eq(user_id))
        .filter(sessions::Column::ExpiresAt.lte(now_ms))
        .exec(&**tx)
        .await?;
    let token = guard::new_token("")?;
    sessions::Entity::insert(sessions::ActiveModel {
        id: Set(new_id("ses")),
        user_id: Set(user_id.to_owned()),
        token_hash: Set(guard::hash_token(&token)),
        ip: Set(known(visitor).map(|ip| ip.to_string())),
        user_agent: Set(visitor.user_agent.clone()),
        last_seen_at: Set(now_ms),
        expires_at: Set(now_ms + SESSION_DAYS * DAY_MS),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(session_cookie(&token, SESSION_DAYS * DAY_MS / 1000))
}

fn session_cookie(token: &str, seconds: i64) -> String {
    let name = guard::SESSION_COOKIE;
    format!("{name}={token}; Path=/; Max-Age={seconds}; HttpOnly; Secure; SameSite=Lax")
}

fn known(visitor: &Visitor) -> Option<std::net::IpAddr> {
    Some(visitor.ip).filter(|ip| !ip.is_unspecified())
}

fn user_target(team_id: Option<String>, user_id: Option<&str>) -> Target {
    Target {
        team_id: team_id.unwrap_or_default(),
        project_id: None,
        environment_id: None,
        kind: "user",
        id: user_id.map(str::to_owned),
    }
}

async fn first_team(tx: &WriteTx, user_id: &str) -> Result<Option<String>> {
    let member =
        members::Entity::find().filter(members::Column::UserId.eq(user_id)).one(&**tx).await?;
    Ok(member.map(|member| member.team_id))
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
