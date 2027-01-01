//! Going to the provider's page and coming back.
//!
//! The provider only says who somebody is there. It lets nobody into an account here, unless the
//! person connected the two before, while signed in. An email is never enough, also not one that the
//! provider has checked: whoever gets hold of an old address would get the account too.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
};

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Response},
};
use podnest_actions::{
    Actor, Change,
    areas::{
        password::account,
        sign_in_with::{Connection, find},
        teams::invites,
    },
    record,
};
use podnest_core::{Error, Result, Secret, new_id};
use podnest_db::{
    WriteTx,
    entities::{invites::Model as Invite, linked_accounts, sessions, teams, users},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::sign_in::{Callback, Kept, SignInProvider};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::IntoParams;

use super::callback_url;
use crate::{
    AppState, Query, guard,
    routes::auth::{
        password::{Visitor, counted_names, known, let_in, record_failed, ticket},
        two_factor,
    },
};

/// `__Host-` stops the apps on other subdomains, which belong to other people, from setting it.
const COOKIE: &str = "__Host-podnest_sign_in_with";
const TICKET: &str = "sign_in_with";
const LASTS_MS: i64 = 10 * 60 * 1000;

/// One address may stand for a whole office, but nobody needs more than this in 10 minutes.
const MOST_STARTS: usize = 200;
/// Many people stand behind the shared address. Each start can still cost a question to the provider.
const MOST_SHARED_STARTS: usize = 5000;
const MOST_ADDRESSES: usize = 10_000;

/// When each address began, and how often since. Every start can ask the provider something, and
/// nobody has to be signed in for it.
static STARTS: LazyLock<Mutex<HashMap<String, (i64, usize)>>> = LazyLock::new(Mutex::default);

pub(super) fn may_start(visitor: &Visitor, now_ms: i64) -> bool {
    // Not known in tests.
    let Some(ip) = known(visitor) else { return true };
    let shared = Some(ip) == guard::shared_address();
    let (address, most) =
        (guard::counted_address(ip), if shared { MOST_SHARED_STARTS } else { MOST_STARTS });
    let mut starts = STARTS.lock().unwrap_or_else(PoisonError::into_inner);
    starts.retain(|_, (since, _)| now_ms < *since + LASTS_MS);
    if starts.len() >= MOST_ADDRESSES && !starts.contains_key(&address) {
        // Somebody has very many addresses. Counting again is better than keeping people out.
        starts.clear();
    }
    let (_, count) = starts.entry(address).or_insert((now_ms, 0));
    *count += 1;
    *count <= most
}

/// What the browser keeps while the person is at the provider's page. It is encrypted.
#[derive(Serialize, Deserialize)]
struct Away {
    once: ticket::Once,
    /// An answer that arrives at another connection is refused.
    connection_id: String,
    purpose: Purpose,
    kept: Kept,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Purpose {
    SignIn,
    /// A signed-in person connects their account.
    Link {
        user_id: String,
        session_id: String,
    },
    /// Somebody new joins with the link of an invite.
    Join {
        token_hash: String,
        name: String,
    },
}

/// Why nobody was signed in. The sign-in page shows a text for each: `/sign-in?problem=<code>`.
/// Company login uses the same names for the same problems.
#[derive(Clone, Copy)]
pub(super) enum Problem {
    /// The provider was not set up, or not any more.
    Off,
    /// The provider cannot be reached, or the settings are wrong.
    Unavailable,
    TooMany,
    /// It took too long, was used already, or started in another browser.
    Expired,
    /// The person or the provider said no, or the answer is not valid.
    Refused,
    /// Nobody has connected this account. Sign in in another way and connect it.
    Unknown,
    /// The account already belongs to somebody else here.
    Taken,
    /// The invite was used, taken back, or is too old.
    Invite,
    /// The invited person has an account. They have to sign in to it.
    HasAccount,
    CompanyLoginNeeded,
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let code = match self {
            Self::Off => "off",
            Self::Unavailable => "unavailable",
            Self::TooMany => "too_many",
            Self::Expired => "expired",
            Self::Refused => "refused",
            Self::Unknown => "unknown",
            Self::Taken => "taken",
            Self::Invite => "invite",
            Self::HasAccount => "has_account",
            Self::CompanyLoginNeeded => "company_login_needed",
        };
        go_to(&format!("/sign-in?problem={code}"), Vec::new())
    }
}

/// Something that is broken here, and not the person's fault.
impl<E: Into<Error>> From<E> for Problem {
    fn from(error: E) -> Self {
        tracing::error!("signing in with another account: {}", error.into());
        Self::Unavailable
    }
}

fn go_to(place: &str, cookies: Vec<String>) -> Response {
    let cookies = cookies.into_iter().map(|cookie| (header::SET_COOKIE, cookie));
    let place = [
        (header::LOCATION, place),
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    (StatusCode::SEE_OTHER, place, AppendHeaders(cookies)).into_response()
}

fn cookie(value: &str) -> String {
    let seconds = if value.is_empty() { 0 } else { LASTS_MS / 1000 };
    format!("{COOKIE}={value}; Path=/; Max-Age={seconds}; HttpOnly; Secure; SameSite=Lax")
}

fn open(state: &AppState, row: &Connection) -> Result<Box<dyn SignInProvider>> {
    let settings = row.open(&state.cx.secrets)?;
    // Only the first team's Owner sets a provider up, so it may be in a private network.
    podnest_integrations::open_with::<dyn SignInProvider>(&row.provider, settings.into(), true)
}

/// Returns the provider's page and our cookie.
pub(super) async fn begin(
    state: &AppState,
    row: &Connection,
    purpose: Purpose,
) -> Result<(String, String)> {
    let redirect = callback_url(&state.config, &row.provider)?;
    let start = open(state, row)?.start(&redirect).await?;
    let away = Away {
        once: ticket::Once::new(),
        connection_id: row.id.clone(),
        purpose,
        kept: start.kept,
    };
    Ok((start.url, cookie(&ticket::seal(&state.cx, TICKET, away, LASTS_MS)?)))
}

/// Go to the provider's page to sign in
#[utoipa::path(get, path = "/sign-in/with/{provider}/start", operation_id = "start_sign_in_with",
    params(("provider" = String, Path)),
    responses((status = 303, description = "To the provider, or to `/sign-in?problem=…`")))]
pub(super) async fn start(
    State(state): State<AppState>,
    visitor: Visitor,
    Path(provider): Path<String>,
) -> Response {
    if !may_start(&visitor, state.cx.clock.now_ms()) {
        return Problem::TooMany.into_response();
    }
    let row = match find(state.cx.db.read(), &provider).await {
        Ok(Some(row)) => row,
        Ok(None) => return Problem::Off.into_response(),
        Err(error) => return Problem::from(error).into_response(),
    };
    match begin(&state, &row, Purpose::SignIn).await {
        Ok((url, cookie)) => go_to(&url, vec![cookie]),
        Err(error) => Problem::from(error).into_response(),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct Answered {
    #[param(value_type = Option<String>)]
    code: Option<Secret>,
    #[param(value_type = Option<String>)]
    state: Option<Secret>,
}

/// Come back from the provider's page
#[utoipa::path(get, path = "/sign-in/with/{provider}/callback",
    operation_id = "finish_sign_in_with", params(("provider" = String, Path), Answered),
    responses((status = 303, description = "To `/`, to `/sign-in#ticket=…` if a two-factor code is \
        needed, or to `/sign-in?problem=…`")))]
pub(super) async fn callback(
    State(state): State<AppState>,
    visitor: Visitor,
    headers: HeaderMap,
    Path(provider): Path<String>,
    Query(answer): Query<Answered>,
) -> Response {
    let back = match fits(&state, &headers, &provider, answer).await {
        Ok(back) => back,
        // All tabs of a browser share the cookie. The answer to an older tab, or one that another
        // website made up, must not end the sign-in that the cookie is for.
        Err(problem) => return problem.into_response(),
    };
    let mut response = match finish(&state, &visitor, &provider, back).await {
        Ok(response) => response,
        Err(problem) => problem.into_response(),
    };
    if let Ok(done_with_it) = cookie("").parse() {
        response.headers_mut().append(header::SET_COOKIE, done_with_it);
    }
    response
}

/// An answer with the right state, in the browser and at the connection that began.
struct Back {
    once: ticket::Once,
    connection: Connection,
    purpose: Purpose,
    callback: Callback,
}

/// Whether this is the answer to the sign-in in the browser's cookie. It uses nothing up.
async fn fits(
    state: &AppState,
    headers: &HeaderMap,
    provider: &str,
    answer: Answered,
) -> Result<Back, Problem> {
    let away = guard::cookie(headers, COOKIE);
    let away = away.and_then(|sealed| ticket::open::<Away>(&state.cx, TICKET, sealed));
    let away = away.ok_or(Problem::Expired)?;
    let row = find(state.cx.db.read(), provider).await?;
    let connection = row.filter(|row| row.id == away.connection_id).ok_or(Problem::Expired)?;
    let returned = answer.state.unwrap_or_else(|| Secret::from(""));
    let code = answer.code.unwrap_or_else(|| Secret::from(""));
    // A wrong state is an answer to another start, also one in another browser.
    let callback = Callback::new(code, &returned, away.kept).map_err(|_| Problem::Expired)?;
    Ok(Back { once: away.once, connection, purpose: away.purpose, callback })
}

async fn finish(
    state: &AppState,
    visitor: &Visitor,
    provider: &str,
    back: Back,
) -> Result<Response, Problem> {
    let Back { once, connection, purpose, callback } = back;
    let now = state.cx.clock.now_ms();
    let names = counted_names(visitor, None);
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    state.tries.check(&names, now).map_err(|_| Problem::TooMany)?;
    state.tries.wrong(&names, now);
    if !once.use_up(now + LASTS_MS, now) {
        return Err(Problem::Expired);
    }
    if callback.code().expose().is_empty() {
        // The person or the provider said no.
        names.iter().for_each(|name| state.tries.right(name));
        return Err(Problem::Refused);
    }
    // The reason goes only into Podnest's log. It can hold a part of what the provider answered.
    let profile = open(state, &connection)?.finish(&callback).await.map_err(|error| {
        tracing::warn!("signing in with {provider} did not work: {error}");
        Problem::Refused
    })?;

    // Read again after the slow part, because the provider may be another one by now.
    let tx = state.cx.db.begin_write().await?;
    let row = find(&*tx, provider).await?;
    let row = row.filter(|row| row.id == connection.id).ok_or(Problem::Expired)?;
    let known = linked_accounts::Entity::find()
        .filter(linked_accounts::Column::Provider.eq(row.account_name()))
        .filter(linked_accounts::Column::Subject.eq(&profile.subject))
        .one(&*tx)
        .await?;
    let done = match purpose {
        Purpose::Link { user_id, session_id } => {
            let session = sessions::Entity::find_by_id(session_id)
                .filter(sessions::Column::UserId.eq(&user_id))
                .filter(sessions::Column::ExpiresAt.gt(now))
                .one(&*tx)
                .await?;
            session.ok_or(Problem::Expired)?;
            if known.is_some_and(|known| known.user_id != user_id) {
                return Err(Problem::Taken);
            }
            active(&tx, &user_id).await?.ok_or(Problem::Unknown)?;
            connect(&tx, &row, &user_id, profile.subject, visitor).await?;
            go_to("/", Vec::new())
        }
        Purpose::Join { token_hash, name } => {
            // Without a commit nothing is made, and the invite stays open.
            let invite = invited(&*tx, &token_hash, now).await??;
            if known.is_some() {
                return Err(Problem::Taken);
            }
            let user_id = new_id("usr");
            users::Entity::insert(users::ActiveModel {
                id: Set(user_id.clone()),
                email: Set(invite.email),
                name: Set(name),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await?;
            let actor = Actor::person(&user_id, self::known(visitor));
            invites::accept(&tx, &actor, &token_hash, now).await?;
            connect(&tx, &row, &user_id, profile.subject, visitor).await?;
            let session = let_in(&tx, &user_id, visitor, provider, now).await?;
            go_to("/", vec![session.ok_or(Problem::CompanyLoginNeeded)?])
        }
        Purpose::SignIn => {
            let user = match known {
                Some(known) => active(&tx, &known.user_id).await?,
                None => None,
            };
            let Some(user) = user else {
                record_failed(&tx, visitor, "sign_in.failed", None).await?;
                tx.commit().await?;
                return Err(Problem::Unknown);
            };
            if user.totp_sealed.is_some() {
                // After the #, so that it does not get into the log of any server.
                let ticket = two_factor::first_step(state, &user, provider)?;
                go_to(&format!("/sign-in#ticket={ticket}"), Vec::new())
            } else {
                match let_in(&tx, &user.id, visitor, provider, now).await? {
                    Some(session) => go_to("/", vec![session]),
                    None => Problem::CompanyLoginNeeded.into_response(),
                }
            }
        }
    };
    tx.commit().await?;
    names.iter().for_each(|name| state.tries.right(name));
    Ok(done)
}

/// The invite, if somebody new can join with it and an account from elsewhere.
pub(super) async fn invited(
    db: &impl ConnectionTrait,
    token_hash: &str,
    now_ms: i64,
) -> Result<Result<Invite, Problem>> {
    let Some(invite) = invites::find_open(db, token_hash, now_ms).await? else {
        return Ok(Err(Problem::Invite));
    };
    let user = users::Entity::find().filter(users::Column::Email.eq(&*invite.email)).one(db);
    if user.await?.is_some() {
        return Ok(Err(Problem::HasAccount));
    }
    let team = teams::Entity::find_by_id(&*invite.team_id).one(db).await?;
    if team.is_none_or(|team| team.require_sso) {
        return Ok(Err(Problem::CompanyLoginNeeded));
    }
    Ok(Ok(invite))
}

async fn active(tx: &WriteTx, user_id: &str) -> Result<Option<users::Model>> {
    let user = users::Entity::find_by_id(user_id).one(&**tx).await?;
    Ok(user.filter(|user| user.disabled_at.is_none()))
}

/// It takes the place of an account that the person had at this provider before.
async fn connect(
    tx: &WriteTx,
    row: &Connection,
    user_id: &str,
    subject: String,
    visitor: &Visitor,
) -> Result<()> {
    linked_accounts::Entity::delete_many()
        .filter(linked_accounts::Column::UserId.eq(user_id))
        .filter(linked_accounts::Column::Provider.starts_with(format!("with:{}:", row.provider)))
        .exec(&**tx)
        .await?;
    linked_accounts::Entity::insert(linked_accounts::ActiveModel {
        id: Set(new_id("lnk")),
        user_id: Set(user_id.to_owned()),
        provider: Set(row.account_name()),
        subject: Set(subject),
    })
    .exec_without_returning(&**tx)
    .await?;
    let change = Change { after: json!({ "with": row.provider }), ..Default::default() };
    let actor = Actor::person(user_id, known(visitor));
    record(tx, &actor, "me.link_account", &account(tx, user_id).await?, &change).await?;
    Ok(())
}
