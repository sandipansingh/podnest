//! Who is asking, and whether the request may be served at all.

use std::{
    collections::{HashMap, VecDeque},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{LazyLock, Mutex},
    time::Duration,
};

use axum::{
    extract::{ConnectInfo, FromRequestParts, OptionalFromRequestParts, Request},
    http::{HeaderMap, Method, header, request::Parts},
    middleware::Next,
    response::Response,
};
use podnest_actions::{Access, Action, Actor, ActorKind, Target};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{api_keys, sessions},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use utoipa::openapi::path::{Operation, PathItem};

use crate::{ApiError, AppState, answer::ChangeAnswer};

/// Browsers take a cookie with `__Host-` only from this exact address. Otherwise an app on a domain
/// below ours could sign a visitor in to somebody else's account.
pub const SESSION_COOKIE: &str = "__Host-podnest_session";

/// Changes that no action makes, with the reason. Each one writes its own audit record. A test
/// fails for every other changing route that has no action.
pub const EXEMPT: &[(&str, &str)] = &[
    ("/setup", "nobody has an account yet"),
    ("/sign-in", "the person is not known yet"),
    ("/sign-in/", "the steps of a sign-in with a passkey or a second factor"),
    ("/me/two-factor", "only makes up a new secret and saves nothing"),
    ("/me/passkeys/start", "only makes up a question for the browser and saves nothing"),
    ("/me/linked-accounts", "only sends the person to the provider and saves nothing"),
    ("/sign-out", "ends only the caller's own session"),
    ("/sso/", "the steps of a company sign-in"),
    ("/hooks/", "from outside, checked by its own signature or token"),
    ("/audit-events/{id}/undo", "runs an action through podnest_actions::undo"),
    ("/bin/{id}/restore", "runs an action through podnest_actions::undo"),
    ("/plans/{id}/approve", "runs an action through podnest_actions::approve"),
    ("/plans/{id}/reject", "podnest_actions::reject"),
    ("/plans/{id}/reveal", "podnest_actions::reveal"),
];

/// Who sent the request. A handler that has this as an argument answers 401 without a valid
/// session or key. `Option<Caller>` lets everyone in.
#[derive(Clone, Debug)]
pub struct Caller {
    pub actor: Actor,
    pub access: Access,
    /// Only with a session, not with a key.
    pub session_id: Option<String>,
}

impl Caller {
    /// For reading. Answers "not found" to someone from another team.
    pub fn require(&self, permission: &str, target: &Target) -> Result<()> {
        if self.access.allows(permission, target) {
            Ok(())
        } else if self.access.sees_team(&target.team_id) {
            Err(Error::Forbidden { permission: permission.to_owned() })
        } else {
            Err(Error::not_found(target.kind))
        }
    }

    /// The person's ID. A key cannot stand in for a person where this is used.
    pub fn person(&self) -> Result<&str> {
        match self.actor.kind {
            ActorKind::Person => Ok(&self.actor.id),
            _ => Err(Error::conflict("Only a signed-in person can do this, not a key.")),
        }
    }

    /// Makes a change, or only shows it if the request has `?plan=true`.
    pub async fn change<A: Action>(
        &self,
        state: &AppState,
        plan: PlanOnly,
        action: A,
    ) -> Result<ChangeAnswer<A::Output>, ApiError> {
        if plan.plan {
            let change = podnest_actions::preview(&state.cx, &self.actor, action).await?;
            return Ok(ChangeAnswer::Preview(change));
        }
        let outcome = podnest_actions::run(&state.cx, &self.actor, action).await?;
        // The change may have saved a job.
        state.engine.wake();
        Ok(outcome.into())
    }
}

/// `?plan=true`. Take it as `Query(plan): Query<PlanOnly>` and pass it to `change`.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct PlanOnly {
    #[serde(default)]
    pub plan: bool,
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let caller =
            <Self as OptionalFromRequestParts<_>>::from_request_parts(parts, state).await?;
        caller.ok_or(ApiError(Error::SignedOut))
    }
}

impl OptionalFromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Option<Self>, ApiError> {
        let db = state.cx.db.read();
        let now = state.cx.clock.now_ms();
        let ip = Some(address(parts)).filter(|ip| !ip.is_unspecified());

        let (actor, session_id) = if let Some(token) = bearer(&parts.headers) {
            let key = api_keys::Entity::find()
                .filter(api_keys::Column::TokenHash.eq(hash_token(token)))
                .one(db)
                .await?;
            let key = key.filter(|key| key.expires_at.is_none_or(|end| end > now));
            let Some(key) = key else { return Ok(None) };
            // The key itself says so, because an AI could leave out a header. The header, which
            // Podnest's own MCP server sends, can only make things stricter.
            let mcp = parts.headers.get("x-podnest-client").is_some_and(|name| name == "mcp");
            let kind = if mcp || key.for_ai { ActorKind::Mcp } else { ActorKind::ApiKey };
            (Actor { kind, id: key.id, ip }, None)
        } else if let Some(token) = cookie(&parts.headers, SESSION_COOKIE) {
            let session = sessions::Entity::find()
                .filter(sessions::Column::TokenHash.eq(hash_token(token)))
                .filter(sessions::Column::ExpiresAt.gt(now))
                .one(db)
                .await?;
            let Some(session) = session else { return Ok(None) };
            (Actor::person(session.user_id, ip), Some(session.id))
        } else {
            return Ok(None);
        };
        let access = Access::load(db, &actor, now).await?;
        if !access.is_active() {
            return Ok(None); // The person was disabled, or left the team of the key.
        }
        if session_id.is_none() {
            crate::routes::keys::save_use(state, &actor.id);
        }
        Ok(Some(Self { actor, access, session_id }))
    }
}

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('='))
}

/// Tokens of sessions, keys, invites and hooks are kept only as this. They are long and random, so
/// a fast hash is enough.
pub fn hash_token(token: &str) -> String {
    Sha256::digest(token).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A new secret token with 256 random bits.
pub fn new_token(prefix: &str) -> Result<String> {
    use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
    use podnest_core::OrInternal;

    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).internal()?;
    Ok(format!("{prefix}{}", BASE64_URL_SAFE_NO_PAD.encode(bytes)))
}

/// The visitor's address. `0.0.0.0` if it is not known, as in tests.
///
/// Caddy passes it on in `X-Forwarded-For` and is in the same private network. A header from
/// anywhere else is not believed.
pub fn address(parts: &Parts) -> IpAddr {
    let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|info| info.0.ip());
    let private = match peer {
        Some(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback(),
        Some(IpAddr::V6(ip)) => ip.is_unique_local() || ip.is_loopback(),
        None => true,
    };
    let forwarded = || {
        let last = parts.headers.get_all("x-forwarded-for").iter().next_back()?;
        last.to_str().ok()?.rsplit(',').next()?.trim().parse().ok()
    };
    private.then(forwarded).flatten().or(peer).unwrap_or(IpAddr::from([0, 0, 0, 0]))
}

/// The address that stands for many visitors, if there is one.
///
/// Docker passes on some of them with the address of its own gateway, which is also the way out of
/// `web`'s network. Nothing can tell them apart, so what one of them does must not count for all.
pub fn shared_address() -> Option<IpAddr> {
    static FOUND: LazyLock<Option<IpAddr>> = LazyLock::new(|| {
        let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
        gateway(&routes)
    });
    *FOUND
}

/// The way out in Linux's list of routes. It holds addresses as numbers in the processor's order.
fn gateway(routes: &str) -> Option<IpAddr> {
    routes.lines().skip(1).find_map(|line| {
        let mut parts = line.split_whitespace().skip(1);
        let (to, through) = (parts.next()?, parts.next()?);
        let through = u32::from_str_radix(through, 16).ok().filter(|ip| *ip != 0)?;
        (to == "00000000").then(|| Ipv4Addr::from(through.to_ne_bytes()).into())
    })
}

/// What tries from this address are counted under. With IPv6, one person has a whole /64.
pub fn counted_address(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("{:x}/64", ip.to_bits() >> 64),
    }
}

/// Refuses changes that another website sends through the visitor's browser.
///
/// The session cookie is `SameSite=Lax`, but that still lets in other apps on the same domain,
/// and on Podnest those belong to other people. Browsers always send `Origin` with a change.
pub(crate) async fn same_site(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let reads = matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let path = request.uri().path();
    let from_outside = path.starts_with("/hooks/")
        || bearer(headers).is_some()
        || request.method() == Method::POST && is_sso_callback(path);
    if !reads && !from_outside {
        let host = headers.get(header::HOST).and_then(|host| host.to_str().ok());
        let origin = headers.get(header::ORIGIN).map(|origin| {
            origin.to_str().ok().and_then(|origin| origin.split_once("://")).map(|(_, host)| host)
        });
        if origin.is_some_and(|origin| origin.is_none() || origin != host) {
            let message = "This request came from another website, so it was refused.";
            return crate::answer::error(403, "forbidden", message, None);
        }
    }
    next.run(request).await
}

/// A SAML provider sends the person back with a form on its own website. The answer in it is signed,
/// and the handler must not trust the session cookie that comes with it. Only `/sso/<ID>/callback`,
/// written exactly like this.
fn is_sso_callback(path: &str) -> bool {
    let id = path.strip_prefix("/sso/").and_then(|rest| rest.strip_suffix("/callback"));
    let fine = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    id.is_some_and(|id| !id.is_empty() && id.chars().all(fine))
}

/// Every operation of an address in the API description.
pub fn operations_mut(item: &mut PathItem) -> impl Iterator<Item = &mut Operation> {
    [
        &mut item.get,
        &mut item.post,
        &mut item.put,
        &mut item.patch,
        &mut item.delete,
        &mut item.head,
        &mut item.options,
        &mut item.trace,
    ]
    .into_iter()
    .flatten()
}

const TRIES: usize = 10;
/// What tries from the shared address are counted under, see [`shared_address`].
pub const SHARED: &str = "shared address";
/// For all visitors of the shared address together.
const SHARED_TRIES: usize = 1000;
const TRIES_WITHIN: Duration = Duration::from_secs(15 * 60);
/// About 1 MB. Whoever sends more names than this is attacking.
const MOST_NAMES: usize = 10_000;

fn most(name: &str) -> usize {
    if name.ends_with(SHARED) { SHARED_TRIES } else { TRIES }
}

/// Counts wrong passwords and codes. After 10 in 15 minutes for one email or one address, every
/// try is refused, also with the right password.
#[derive(Debug, Default)]
pub struct Tries(Mutex<HashMap<String, VecDeque<i64>>>);

impl Tries {
    /// Call it before checking a password, with everything the try is counted under.
    pub fn check(&self, names: &[&str], now_ms: i64) -> Result<()> {
        let tries = self.lock();
        let start = now_ms - TRIES_WITHIN.as_millis() as i64;
        let full = |name: &&&str| {
            let recent = |times: &VecDeque<i64>| times.iter().filter(|at| **at > start).count();
            tries.get(**name).is_some_and(|times| recent(times) >= most(name))
        };
        if names.iter().any(|name| full(&name)) { Err(Error::TooMany) } else { Ok(()) }
    }

    pub fn wrong(&self, names: &[&str], now_ms: i64) {
        let mut tries = self.lock();
        if tries.len() + names.len() > MOST_NAMES {
            let start = now_ms - TRIES_WITHIN.as_millis() as i64;
            tries.retain(|_, times| times.back().is_some_and(|at| *at > start));
        }
        if tries.len() + names.len() > MOST_NAMES {
            // Forgets names with few tries first, so filling the list does not free one that is
            // under attack.
            let mut counts: Vec<_> = tries
                .iter()
                .map(|(name, times)| (times.len(), times.back().copied(), name))
                .collect();
            counts.sort_unstable();
            let few: Vec<_> =
                counts.iter().take(MOST_NAMES / 10).map(|(_, _, name)| (*name).clone()).collect();
            few.iter().for_each(|name| drop(tries.remove(name)));
        }
        for name in names {
            let times = tries.entry((*name).to_owned()).or_default();
            times.push_back(now_ms);
            if times.len() > most(name) {
                times.pop_front();
            }
        }
    }

    /// Takes back the last count of a try that was right. The wrong ones before it still count, so
    /// nobody can start again by signing in to an account of their own in between.
    pub fn right(&self, name: &str) {
        if let Some(times) = self.lock().get_mut(name) {
            times.pop_back();
        }
    }

    /// Forgets all tries, after a sign-in that worked.
    pub fn clear(&self, name: &str) {
        self.lock().remove(name);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, VecDeque<i64>>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_person_has_one_ipv6_network() {
        let name = |ip: &str| counted_address(ip.parse().unwrap());
        assert_eq!(name("2001:db8:1:2::1"), name("2001:db8:1:2:ffff::9"));
        assert_ne!(name("2001:db8:1:2::1"), name("2001:db8:1:3::1"));
        assert_eq!(name("::ffff:203.0.113.7"), name("203.0.113.7"));
        assert_ne!(name("203.0.113.7"), name("203.0.113.8"));
    }

    #[test]
    fn the_way_out_is_found() {
        let head = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n";
        let number = |ip: [u8; 4]| format!("{:08X}", u32::from_ne_bytes(ip));
        let near = format!("eth1\t{}\t00000000\t0001\t0\t0\t0\n", number([172, 19, 0, 0]));
        let out = format!("eth0\t00000000\t{}\t0003\t0\t0\t0\n", number([172, 18, 0, 1]));
        let found = gateway(&format!("{head}{near}{out}"));
        assert_eq!(found, Some(IpAddr::from([172, 18, 0, 1])));
        assert_eq!(gateway(&format!("{head}{near}")), None);
        assert_eq!(gateway(""), None);
    }

    #[test]
    fn many_names_do_not_free_the_one_under_attack() {
        let tries = Tries::default();
        (0..TRIES).for_each(|_| tries.wrong(&["ada@example.com"], 0));
        for number in 0..3 * MOST_NAMES {
            tries.wrong(&[&format!("{number}@example.com")], 1);
        }
        assert!(tries.check(&["ada@example.com"], 1).is_err());
        assert!(tries.lock().len() <= MOST_NAMES);
        // New names are counted too, although the list was full.
        (0..TRIES).for_each(|_| tries.wrong(&["bob@example.com"], 1));
        assert!(tries.check(&["bob@example.com"], 1).is_err());
        assert!(tries.check(&["ada@example.com"], TRIES_WITHIN.as_millis() as i64).is_ok());
    }
}
