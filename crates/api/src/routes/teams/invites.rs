//! Inviting someone, and joining with the link.

use axum::{
    Json,
    extract::{FromRequestParts, Path, State},
    http::{header, request::Parts},
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Actor, Ref, Target,
    areas::teams::invites::{self as actions, CreateInvite, DeleteInvite, MadeInvite as Made},
};
use podnest_core::{Error, Result, Secret, clean_name, new_id};
use podnest_db::{
    entities::{invites, roles, teams, users},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::OfTeam;
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    guard,
    later::Id,
    list::{Order, PageQuery},
    routes::auth::password::{Visitor, clean_email, hash_password, start_session},
};

pub fn add(routes: Routes) -> Routes {
    routes
        .read(routes!(list_invites))
        .change::<CreateInvite>(routes!(create_invite))
        .change::<DeleteInvite>(routes!(delete_invite))
        .read(routes!(check_invite))
        .read(routes!(accept_invite))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Invite {
    pub id: String,
    pub team_id: String,
    pub email: String,
    pub role_id: String,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
    pub expires_at: i64,
}

impl From<invites::Model> for Invite {
    fn from(row: invites::Model) -> Self {
        Self {
            id: row.id,
            team_id: row.team_id,
            email: row.email,
            role_id: row.role_id,
            project_id: row.project_id,
            environment_id: row.environment_id,
            expires_at: row.expires_at,
        }
    }
}

/// Open invites
#[utoipa::path(get, path = "/invites", operation_id = "list_invites", params(PageQuery, OfTeam),
    responses((status = 200, body = Page<Invite>)))]
async fn list_invites(
    State(state): State<AppState>,
    caller: Caller,
    Query(page): Query<PageQuery>,
    Query(OfTeam { team_id }): Query<OfTeam>,
) -> Answer<Page<Invite>> {
    let mut rows = invites::Entity::find()
        .filter(invites::Column::TeamId.is_in(caller.access.team_ids()))
        .filter(invites::Column::UsedAt.is_null())
        .filter(invites::Column::ExpiresAt.gt(state.cx.clock.now_ms()));
    if let Some(team_id) = team_id {
        rows = rows.filter(invites::Column::TeamId.eq(team_id));
    }
    let show = |row: invites::Model| {
        let target = Target {
            team_id: row.team_id.clone(),
            project_id: row.project_id.clone(),
            environment_id: row.environment_id.clone(),
            kind: "invite",
            id: None,
        };
        caller.access.allows("invites.read", &target).then(|| row.into())
    };
    let id_of = |row: &invites::Model| row.id.clone();
    let db = state.cx.db.read();
    Ok(Json(page.read(db, rows, invites::Column::Id, Order::NewestFirst, id_of, show).await?))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewInvite {
    pub team_id: String,
    pub email: String,
    pub role_id: String,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MadeInvite {
    pub id: String,
    /// Send it to the person. It is shown only this once and works for 7 days.
    pub url: String,
}

/// Invite someone
#[utoipa::path(post, path = "/invites", operation_id = "create_invite",
    request_body = NewInvite, responses((status = 200, body = Changed<MadeInvite>)))]
async fn create_invite(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewInvite>,
) -> Result<ChangeAnswer<Made>, ApiError> {
    let token = guard::new_token("")?;
    // Without a domain, as on a developer's machine, the address of the dashboard goes in front.
    let domain = state.config.dashboard_domain.as_deref();
    let start = domain.map(|domain| format!("https://{domain}")).unwrap_or_default();
    let url = format!("{start}/invite?token={token}");
    let email = clean_email(&new.email)?;
    let hash = guard::hash_token(&token);
    let mut invite = CreateInvite::new(new.team_id, email, new.role_id, url, hash);
    invite.project_id = new.project_id;
    invite.environment_id = new.environment_id;
    caller.change(&state, plan, invite).await
}

/// Take an invite back
#[utoipa::path(delete, path = "/invites/{id}", operation_id = "delete_invite",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn delete_invite(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteInvite { id }).await
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct InviteToken {
    /// The part of the link after `token=`.
    #[schema(value_type = String)]
    pub token: Secret,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct InviteDetails {
    pub team: String,
    pub email: String,
    pub role: String,
    /// Then the person signs in first. Otherwise they choose a name and a password.
    pub has_account: bool,
}

async fn find_open(state: &AppState, token: &Secret) -> Result<invites::Model> {
    let hash = guard::hash_token(token.expose());
    let invite = actions::find_open(state.cx.db.read(), &hash, state.cx.clock.now_ms()).await?;
    invite.ok_or_else(|| Error::not_found("invite"))
}

async fn has_account(db: &impl ConnectionTrait, email: &str) -> Result<bool> {
    let user = users::Entity::find().filter(users::Column::Email.eq(email)).one(db).await?;
    Ok(user.is_some())
}

/// What an invite is for. Changes nothing
#[utoipa::path(post, path = "/sign-in/invite/check", operation_id = "check_invite",
    request_body = InviteToken, responses((status = 200, body = InviteDetails)))]
async fn check_invite(
    State(state): State<AppState>,
    Body(InviteToken { token }): Body<InviteToken>,
) -> Answer<InviteDetails> {
    let invite = find_open(&state, &token).await?;
    let db = state.cx.db.read();
    let missing = || Error::not_found("invite");
    let team = teams::Entity::find_by_id(&invite.team_id).one(db).await?.ok_or_else(missing)?;
    let role = roles::Entity::find_by_id(&invite.role_id).one(db).await?.ok_or_else(missing)?;
    Ok(Json(InviteDetails {
        team: team.name,
        role: role.name,
        has_account: has_account(db, &invite.email).await?,
        email: invite.email,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AcceptInvite {
    #[schema(value_type = String)]
    pub token: Secret,
    /// Only for someone without an account.
    pub name: Option<String>,
    /// Only for someone without an account.
    #[schema(value_type = Option<String>)]
    pub password: Option<Secret>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Joined {
    pub user_id: String,
    pub team_id: String,
}

/// The visitor's address, for the audit log.
struct Address(Option<std::net::IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for Address {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(Some(guard::address(parts)).filter(|ip| !ip.is_unspecified())))
    }
}

/// Join with an invite
///
/// Someone who has an account signs in first, so an invite never replaces a password or a second
/// factor. Everyone else gets an account and is signed in.
#[utoipa::path(post, path = "/sign-in/invite", operation_id = "accept_invite",
    request_body = AcceptInvite, responses((status = 200, body = Joined)))]
async fn accept_invite(
    State(state): State<AppState>,
    caller: Option<Caller>,
    visitor: Visitor,
    Address(ip): Address,
    Body(given): Body<AcceptInvite>,
) -> Result<Response, ApiError> {
    let invite = find_open(&state, &given.token).await?;
    let hash = guard::hash_token(given.token.expose());
    let now = state.cx.clock.now_ms();
    let team_id = invite.team_id;

    if let Some(caller) = caller {
        let person = caller.person()?;
        let user = users::Entity::find_by_id(person).one(state.cx.db.read()).await?;
        if user.is_none_or(|user| user.email != invite.email) {
            let message = "This invite is for another email address. Sign in with that one.";
            return Err(Error::conflict(message).into());
        }
        let tx = state.cx.db.begin_write().await?;
        actions::accept(&tx, &caller.actor, &hash, now).await?;
        tx.commit().await?;
        return Ok(Json(Joined { user_id: person.to_owned(), team_id }).into_response());
    }

    let sign_in_first = || Error::conflict("You already have an account. Sign in first.");
    if has_account(state.cx.db.read(), &invite.email).await? {
        return Err(sign_in_first().into());
    }
    let team = teams::Entity::find_by_id(&team_id).one(state.cx.db.read()).await?;
    if team.is_none_or(|team| team.require_sso) {
        let message = "This team uses a company login. Sign in with that first.";
        return Err(Error::conflict(message).into());
    }
    let missing = |field| Error::invalid(field, format!("The field {field} is missing."));
    let name = clean_name(given.name.as_deref().ok_or_else(|| missing("name"))?)?;
    let password = hash_password(given.password.ok_or_else(|| missing("password"))?).await?;

    let user_id = new_id("usr");
    let tx = state.cx.db.begin_write().await?;
    if has_account(&*tx, &invite.email).await? {
        return Err(sign_in_first().into());
    }
    users::Entity::insert(users::ActiveModel {
        id: Set(user_id.clone()),
        email: Set(invite.email),
        name: Set(name),
        password_hash: Set(Some(password.into())),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await?;
    actions::accept(&tx, &Actor::person(&user_id, ip), &hash, now).await?;
    let cookie = start_session(&tx, &user_id, &visitor, now).await?;
    tx.commit().await?;
    Ok(([(header::SET_COOKIE, cookie)], Json(Joined { user_id, team_id })).into_response())
}
