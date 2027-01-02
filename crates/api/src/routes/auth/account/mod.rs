//! A person's own name and email, and a password that they forgot.
//!
//! Emails go out from here and not through the job queue, because they hold a secret link or code.
//! If one gets lost in a restart, the person asks again.

pub mod mail;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use podnest_actions::{
    Actor,
    areas::{
        account::{
            AccountMail, AccountMailRef, AskForNewEmail, ChangeOwnEmail, ChangeOwnName,
            HelpWithLostPhone, HelpWithPassword, NewEmailAsked, ResetForgottenPassword,
            SetAccountMail, SetSignInDays, account_mail, account_mail_target, email_connections,
            is_run_by_company, look_at, sign_in_days, sign_in_days_target,
        },
        password::AccountRef,
    },
};
use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::users,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::routes;

use super::password::{
    Fresh, Visitor, clean_email, counted_names, hash_password, known, record_failed, ticket,
};
use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes,
    guard::hash_token, later::Id,
};

const MINUTE_MS: i64 = 60 * 1000;
const LINK_LASTS_MS: i64 = 30 * MINUTE_MS;
/// Longer than the one in an email, because it takes a detour through the Owner.
const OWNERS_LINK_LASTS_MS: i64 = 24 * 60 * MINUTE_MS;
const CODE_LASTS_MS: i64 = 15 * MINUTE_MS;

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(can_reset))
        .read(routes!(forgot_password))
        .read(routes!(new_password))
        .change::<ChangeOwnName>(routes!(change_name))
        .change::<AskForNewEmail>(routes!(ask_new_email))
        .change::<ChangeOwnEmail>(routes!(change_email))
        .read(routes!(read_account_mail))
        .change::<SetAccountMail>(routes!(set_account_mail))
        .change::<HelpWithPassword>(routes!(help_with_password))
        .change::<HelpWithLostPhone>(routes!(help_with_lost_phone))
        .read(routes!(read_sign_in_days))
        .change::<SetSignInDays>(routes!(set_sign_in_days))
}

// --- A forgotten password ----------------------------------------------------------------------

/// What the link in the email holds.
#[derive(Serialize, Deserialize)]
struct Link {
    user_id: String,
    email: String,
    /// A hash of the password's hash. So the link ends when the password changes.
    of_password: String,
    /// The Owner who made it, if it was not sent by email. It is checked again then whether they
    /// may help this person.
    #[serde(default)]
    made_by: Option<String>,
}

/// An account without a password counts as one with an empty hash.
fn mark_of(user: &users::Model) -> String {
    hash_token(user.password_hash.as_ref().map(|hash| hash.as_str()).unwrap_or_default())
}

/// The address with the link in it.
fn with_ticket(state: &AppState, page: &str, link: Link, lasts_ms: i64) -> Result<String> {
    let ticket = ticket::seal(&state.cx, LINK, link, lasts_ms)?;
    let ticket: String = form_urlencoded::byte_serialize(ticket.as_bytes()).collect();
    // After the #, so the browser sends it to no server and it is in no log.
    Ok(format!("{page}#ticket={ticket}"))
}

const LINK: &str = "forgotten_password";

/// Where the link leads. Never from the request, or a stranger could have it sent with an address
/// of their own. Empty if there is no domain, and then nobody can reset.
fn link_page(state: &AppState) -> Option<String> {
    let domain = state.config.dashboard_domain.as_ref()?;
    Some(format!("https://{domain}/sign-in/new-password"))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ForgotPasswordChoice {
    /// Whether Podnest can send an email with a link for a new password
    pub available: bool,
}

/// Whether the sign-in page offers "Forgot password"
#[utoipa::path(get, path = "/sign-in/forgot-password", operation_id = "can_reset_password",
    responses((status = 200, body = ForgotPasswordChoice)))]
async fn can_reset(State(state): State<AppState>) -> Answer<ForgotPasswordChoice> {
    let mail = account_mail(state.cx.db.read()).await?;
    let available = matches!(mail, AccountMail::On(_)) && link_page(&state).is_some();
    Ok(Json(ForgotPasswordChoice { available }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ForgotPassword {
    pub email: String,
}

/// Ask for an email with a link for a new password
///
/// The answer is the same whether or not there is an account.
#[utoipa::path(post, path = "/sign-in/forgot-password", operation_id = "forgot_password",
    request_body = ForgotPassword, responses((status = 202)))]
async fn forgot_password(
    State(state): State<AppState>,
    visitor: Visitor,
    Body(given): Body<ForgotPassword>,
) -> Result<StatusCode, ApiError> {
    let email = clean_email(&given.email)?;
    let AccountMail::On(connection) = account_mail(state.cx.db.read()).await? else {
        return Err(mail::not_set_up().into());
    };
    let page = link_page(&state).ok_or_else(mail::not_set_up)?;
    mail::count(&state, &email, &counted_names(&visitor, None))?;
    // Everything that depends on the account happens after the answer. So nobody can measure
    // whether it exists.
    let started = mail::later(async move {
        let user = users::Entity::find()
            .filter(users::Column::Email.eq(&email))
            .one(state.cx.db.read())
            .await?;
        let Some(user) = user.filter(|user| user.disabled_at.is_none()) else { return Ok(()) };
        let tx = state.cx.db.begin_write().await?;
        record_failed(&tx, &visitor, "sign_in.forgot_password", Some(&user.id)).await?;
        tx.commit().await?;
        let company = is_run_by_company(state.cx.db.read(), &user.id).await?;
        let notice = match &user.password_hash {
            _ if company => mail::company_account(),
            None => mail::no_password(),
            Some(_) => {
                let of_password = mark_of(&user);
                let (user_id, email) = (user.id, user.email.clone());
                let link = Link { user_id, email, of_password, made_by: None };
                mail::new_password(with_ticket(&state, &page, link, LINK_LASTS_MS)?)
            }
        };
        mail::send(&state, &connection, &user.email, notice).await
    });
    if started.is_err() {
        // Saying so would tell which accounts exist: only they keep a place until the mail server
        // has answered.
        tracing::warn!("too many emails at once, so one for a new password was not sent");
    }
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ResetPassword {
    /// The part of the link after `#ticket=`
    #[schema(value_type = String)]
    pub ticket: Secret,
    #[schema(value_type = String)]
    pub password: Secret,
}

/// Set a new password with the link from the email
///
/// It signs the person out everywhere, and in nowhere: sign in with the new password afterwards.
#[utoipa::path(post, path = "/sign-in/new-password", operation_id = "reset_forgotten_password",
    request_body = ResetPassword, responses((status = 204)))]
async fn new_password(
    State(state): State<AppState>,
    visitor: Visitor,
    Body(given): Body<ResetPassword>,
) -> Result<Response, ApiError> {
    let now = state.cx.clock.now_ms();
    let names = counted_names(&visitor, None);
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    state.tries.check(&names, now)?;
    // Counted before the slow hash, also for a link that is good. Sent often at once, it would
    // otherwise keep everybody from signing in.
    state.tries.wrong(&names, now);
    let old = || {
        let message = "This link is too old or was used already. Ask for a new one.";
        crate::answer::error(403, "forbidden", message, Some("ticket"))
    };
    let link = ticket::open::<Link>(&state.cx, LINK, given.ticket.expose());
    let Some(link) = link else { return Ok(old()) };
    let user = users::Entity::find_by_id(&link.user_id).one(state.cx.db.read()).await?;
    let fits = |user: &users::Model| {
        user.disabled_at.is_none() && user.email == link.email && mark_of(user) == link.of_password
    };
    let Some(user) = user.filter(fits) else { return Ok(old()) };
    // Also for the account, because an address can stand for many visitors, and then none counts. Under
    // a name of its own, so that it never keeps the person from signing in.
    let account = format!("new password of {}", user.id);
    state.tries.check(&[&account], now)?;
    state.tries.wrong(&[&account], now);
    let hash = user.password_hash.as_ref().map(|hash| hash.as_str().to_owned()).unwrap_or_default();
    let new = hash_password(given.password).await?;
    let (actor, email) = (Actor::person(&user.id, known(&visitor)), user.email.clone());
    // It checks the hash again, so that of two at once only one works.
    podnest_actions::run(
        &state.cx,
        &actor,
        ResetForgottenPassword::new(user, hash, new, link.made_by),
    )
    .await?;
    // Wrong tries before this were probably the person's own.
    state.tries.clear(&email);
    state.tries.clear(&account);
    names.iter().for_each(|name| state.tries.right(name));
    mail::tell(&state, email, mail::password_changed()).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// --- Help from the Owner of the install --------------------------------------------------------

#[derive(Debug, Serialize, ToSchema)]
pub struct PasswordLink {
    /// The person's ID.
    pub id: String,
    /// Send it to the person. It is shown only this once, and works once, for a day
    pub url: String,
}

/// Make a link with which someone chooses a new password
///
/// For a person who forgot theirs, where Podnest sends no emails. It needs every right in the first
/// team and in each team of that person, and a sign-in from the last 10 minutes. It is refused for
/// Owners, yourself included, and for accounts that a company manages.
#[utoipa::path(post, path = "/people/{user_id}/password-link", operation_id = "help_with_password",
    params(("user_id" = String, Path)), responses((status = 200, body = Changed<PasswordLink>)))]
async fn help_with_password(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Path(user_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<PasswordLink>, ApiError> {
    let answer = caller.change(&state, plan, HelpWithPassword { user_id: user_id.clone() }).await?;
    let done = match answer {
        ChangeAnswer::Done(done) => done,
        ChangeAnswer::Preview(change) => return Ok(ChangeAnswer::Preview(change)),
        ChangeAnswer::Waiting { plan_id, change } => {
            return Ok(ChangeAnswer::Waiting { plan_id, change });
        }
    };
    let user = users::Entity::find_by_id(&user_id).one(state.cx.db.read()).await?;
    let user = user.ok_or_else(|| Error::not_found("user"))?;
    let (email, of_password) = (user.email.clone(), mark_of(&user));
    let link =
        Link { user_id, email: user.email, of_password, made_by: Some(caller.actor.id.clone()) };
    // Without a domain, as on a developer's machine, the address of the dashboard goes in front.
    let page = link_page(&state).unwrap_or_else(|| "/sign-in/new-password".to_owned());
    let url = with_ticket(&state, &page, link, OWNERS_LINK_LASTS_MS)?;
    mail::tell(&state, email, mail::owner_made_a_link()).await?;
    let value = PasswordLink { id: done.value.id, url };
    Ok(ChangeAnswer::Done(Changed { value, audit_event_id: done.audit_event_id }))
}

/// Switch off the two-factor codes and passkeys of someone who lost their phone
///
/// They are signed out everywhere, and sign in with their password. It needs the same as
/// `POST /people/{user_id}/password-link`.
#[utoipa::path(post, path = "/people/{user_id}/reset-two-factor",
    operation_id = "help_with_lost_phone", params(("user_id" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
async fn help_with_lost_phone(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Path(user_id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<AccountRef>, ApiError> {
    let answer =
        caller.change(&state, plan, HelpWithLostPhone { user_id: user_id.clone() }).await?;
    if matches!(answer, ChangeAnswer::Done(_)) {
        let user = users::Entity::find_by_id(&user_id).one(state.cx.db.read()).await?;
        if let Some(user) = user {
            mail::tell(&state, user.email, mail::owner_reset_codes()).await?;
        }
    }
    Ok(answer)
}

// --- Name and email ----------------------------------------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
pub struct ChangeMe {
    pub name: String,
}

/// Change your name
#[utoipa::path(patch, path = "/me", operation_id = "change_my_name", request_body = ChangeMe,
    responses((status = 200, body = Changed<Id>)))]
async fn change_name(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(given): Body<ChangeMe>,
) -> Result<ChangeAnswer<AccountRef>, ApiError> {
    let user_id = caller.person()?.to_owned();
    caller.change(&state, plan, ChangeOwnName { user_id, name: given.name }).await
}

/// What the ticket between the two steps of a new email holds.
#[derive(Serialize, Deserialize)]
struct NewEmailTicket {
    user_id: String,
    old: String,
    new: String,
    code: String,
}

const NEW_EMAIL: &str = "new_email";

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewEmail {
    pub email: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CodeSent {
    pub id: String,
    /// For `POST /me/email/confirm`, with the code. It works for 15 minutes
    pub ticket: String,
}

/// Ask for a code to change your email
///
/// The code goes to the new address, to show that it is yours. Nothing changes before
/// `POST /me/email/confirm`. It needs a sign-in from the last 10 minutes.
#[utoipa::path(post, path = "/me/email", operation_id = "ask_for_new_email",
    request_body = NewEmail, responses((status = 200, body = Changed<CodeSent>)))]
async fn ask_new_email(
    State(state): State<AppState>,
    Fresh(caller): Fresh,
    Query(plan): Query<PlanOnly>,
    Body(given): Body<NewEmail>,
) -> Result<ChangeAnswer<NewEmailAsked>, ApiError> {
    let user_id = caller.person()?.to_owned();
    let email = clean_email(&given.email)?;
    let db = state.cx.db.read();
    let AccountMail::On(connection) = account_mail(db).await? else {
        return Err(mail::not_set_up().into());
    };
    let user = users::Entity::find_by_id(&user_id).one(db).await?.ok_or(Error::SignedOut)?;
    let code = mail::new_code()?;
    let ticket = NewEmailTicket {
        user_id: user_id.clone(),
        old: user.email,
        new: email.clone(),
        code: code.clone(),
    };
    let ticket = ticket::seal(&state.cx, NEW_EMAIL, ticket, CODE_LASTS_MS)?;
    if !plan.plan {
        mail::count(&state, &email, std::slice::from_ref(&user_id))?;
    }
    let answer = caller.change(&state, plan, AskForNewEmail::new(user_id, email.clone(), ticket));
    let answer = answer.await?;
    if matches!(answer, ChangeAnswer::Done(_)) {
        mail::later(async move {
            let taken = users::Entity::find().filter(users::Column::Email.eq(&email));
            // Only whoever reads this mailbox learns that there is an account.
            let notice = match taken.one(state.cx.db.read()).await? {
                Some(_) => mail::has_account(),
                None => mail::code(&code),
            };
            mail::send(&state, &connection, &email, notice).await
        })?;
    }
    Ok(answer)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ConfirmEmail {
    #[schema(value_type = String)]
    pub ticket: Secret,
    /// From the email
    #[schema(value_type = String)]
    pub code: Secret,
}

/// Change your email, with the code that was sent to the new address
#[utoipa::path(post, path = "/me/email/confirm", operation_id = "change_my_email",
    request_body = ConfirmEmail, responses((status = 200, body = Changed<Id>)))]
async fn change_email(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(given): Body<ConfirmEmail>,
) -> Result<ChangeAnswer<AccountRef>, ApiError> {
    let user_id = caller.person()?.to_owned();
    let now = state.cx.clock.now_ms();
    let name = format!("email-code:{user_id}");
    state.tries.check(&[&name], now)?;
    let ticket = ticket::open::<NewEmailTicket>(&state.cx, NEW_EMAIL, given.ticket.expose())
        .filter(|ticket| ticket.user_id == user_id)
        .ok_or_else(|| Error::invalid("code", "This took too long. Ask for a new code."))?;
    // Comparing hashes takes the same time however much of the code is right.
    if hash_token(&mail::clean_code(given.code.expose())) != hash_token(&ticket.code) {
        state.tries.wrong(&[&name], now);
        return Err(Error::invalid("code", "This is not the code from the email.").into());
    }
    let old = ticket.old.clone();
    let action = ChangeOwnEmail { user_id, old: ticket.old, new: ticket.new };
    let answer = caller.change(&state, plan, action).await?;
    if matches!(answer, ChangeAnswer::Done(_)) {
        // To the old address, in case it was somebody else.
        mail::tell(&state, old, mail::email_changed()).await?;
    }
    Ok(answer)
}

// --- The setting -------------------------------------------------------------------------------

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountMailState {
    Off,
    On,
    /// The connection was changed or removed since. Nothing is sent until somebody chooses again
    Changed,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct EmailConnection {
    pub id: String,
    pub name: String,
    /// Where it sends emails and as whom. Without the secret settings
    pub settings: Vec<EmailConnectionSetting>,
    /// For `PUT /account-mail`. It changes with the settings, also with the secret ones
    pub mark: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct EmailConnectionSetting {
    /// Such as "Server"
    pub name: String,
    pub value: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountMailSettings {
    pub state: AccountMailState,
    /// The notification target that was chosen
    pub target_id: Option<String>,
    /// The email connections of the first team
    pub choices: Vec<EmailConnection>,
}

/// Which email connection writes to people about their account
#[utoipa::path(get, path = "/account-mail", operation_id = "read_account_mail",
    responses((status = 200, body = AccountMailSettings)))]
async fn read_account_mail(
    State(state): State<AppState>,
    caller: Caller,
) -> Answer<AccountMailSettings> {
    let db = state.cx.db.read();
    caller.require("settings.read", &account_mail_target(db).await?)?;
    let look = |row| {
        let seen = look_at(&state.cx.secrets, row)?;
        let settings = seen.settings.into_iter();
        let settings = settings.map(|(name, value)| EmailConnectionSetting { name, value });
        let settings = settings.collect();
        Ok(EmailConnection { id: seen.id, name: seen.name, settings, mark: seen.mark })
    };
    let choices = email_connections(db).await?.into_iter().map(look).collect::<Result<_>>()?;
    let (state, target_id) = match account_mail(db).await? {
        AccountMail::Off => (AccountMailState::Off, None),
        AccountMail::Changed { target_id } => (AccountMailState::Changed, Some(target_id)),
        AccountMail::On(row) => (AccountMailState::On, Some(row.id)),
    };
    Ok(Json(AccountMailSettings { state, target_id, choices }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetAccountMailTo {
    /// An email connection of the first team. Empty switches it off
    pub target_id: Option<String>,
    /// The mark of that connection from `GET /account-mail`. If somebody changed the connection
    /// since you looked, the answer is 409
    pub mark: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountMailId {
    pub target_id: Option<String>,
}

/// Choose which email connection writes to people about their account
///
/// It switches on "Forgot password", changing one's own email and invites by email. It needs every right in the first
/// team. If the connection is changed later, choose it again.
#[utoipa::path(put, path = "/account-mail", operation_id = "set_account_mail",
    request_body = SetAccountMailTo, responses((status = 200, body = Changed<AccountMailId>)))]
async fn set_account_mail(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(given): Body<SetAccountMailTo>,
) -> Result<ChangeAnswer<AccountMailRef>, ApiError> {
    caller.change(&state, plan, SetAccountMail::new(given.target_id, given.mark)).await
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct SignInDays {
    /// 1, 7, 30 or 90
    pub days: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SignInDaysChanged {
    /// Pass it to `POST /audit-events/{id}/undo` to take the change back.
    pub audit_event_id: String,
}

/// How many days people stay signed in
#[utoipa::path(get, path = "/sign-in-days", operation_id = "read_sign_in_days",
    responses((status = 200, body = SignInDays)))]
async fn read_sign_in_days(State(state): State<AppState>, caller: Caller) -> Answer<SignInDays> {
    let db = state.cx.db.read();
    caller.require("settings.read", &sign_in_days_target(db).await?)?;
    Ok(Json(SignInDays { days: sign_in_days(db).await? }))
}

/// Choose how many days people stay signed in
///
/// For everybody here. A shorter time also counts for who is signed in now, a longer one from their
/// next sign-in on. Without this setting it is 30 days.
#[utoipa::path(put, path = "/sign-in-days", operation_id = "set_sign_in_days",
    request_body = SignInDays, responses((status = 200, body = SignInDaysChanged)))]
async fn set_sign_in_days(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(SignInDays { days }): Body<SignInDays>,
) -> Result<ChangeAnswer<()>, ApiError> {
    caller.change(&state, plan, SetSignInDays { days }).await
}
