//! Who is at a provider's page right now.
//!
//! It stays in memory. After a restart of `web` people start again, and nothing that was used
//! before can be used again. While nobody signs in with a company login, it holds nothing.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
};

use podnest_core::Result;
use podnest_integrations::sign_in::Kept;

use crate::guard::{counted_address, hash_token, new_token, shared_address};

/// How long a person may take at the provider.
pub const MINUTES: i64 = 10;
/// One address may stand for a whole office, but not for more sign-ins than this at once.
const MOST_FOR_ONE_ADDRESS: usize = 200;
/// About 10 MB. When it is full, the oldest one is dropped.
const MOST: usize = 10_000;
/// Many people stand behind the shared address. It still has a limit, or it could push out everybody
/// else's sign-ins.
const MOST_FOR_SHARED_ADDRESS: usize = MOST / 2;

#[derive(Clone)]
pub struct Waiting {
    /// An answer that arrives at another connection is refused.
    pub connection_id: String,
    pub purpose: Purpose,
    pub step: Step,
    pub ip: IpAddr,
    pub started_at: i64,
}

#[derive(Clone)]
pub enum Purpose {
    /// With the hash of an invite's token, if the person came from an invite link.
    SignIn { invite: Option<String> },
    /// A signed-in person connects their company account.
    Link { user_id: String, session_id: String },
}

#[derive(Clone)]
pub enum Step {
    Oidc(Box<Kept>),
    Saml { request_id: String },
}

static ALL: LazyLock<Mutex<HashMap<String, Waiting>>> = LazyLock::new(Mutex::default);

fn all() -> MutexGuard<'static, HashMap<String, Waiting>> {
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_over(waiting: &Waiting, now_ms: i64) -> bool {
    now_ms >= waiting.started_at + MINUTES * 60 * 1000
}

/// Whether this address already has too many. Asked before the provider is.
pub fn is_full_for(ip: IpAddr, now_ms: i64) -> bool {
    let mut all = all();
    all.retain(|_, waiting| !is_over(waiting, now_ms));
    let address = counted_address(ip);
    let same = all.values().filter(|waiting| counted_address(waiting.ip) == address);
    // The address is not known in tests.
    let shared = Some(ip) == shared_address();
    let most = if shared { MOST_FOR_SHARED_ADDRESS } else { MOST_FOR_ONE_ADDRESS };
    !ip.is_unspecified() && same.count() >= most
}

/// Returns the token for the browser. Only its hash stays here.
pub fn add(waiting: Waiting) -> Result<String> {
    let token = new_token("")?;
    let mut all = all();
    if all.len() >= MOST {
        let oldest = all.iter().min_by_key(|(_, waiting)| waiting.started_at);
        let oldest = oldest.map(|(token, _)| token.clone());
        oldest.and_then(|token| all.remove(&token));
    }
    all.insert(hash_token(&token), waiting);
    Ok(token)
}

/// Gives it out once, whatever becomes of the answer. If the answer does not fit, it stays: all tabs
/// of a browser share one token, so an older tab could end the sign-in of a newer one.
pub fn take(token: &str, now_ms: i64, fits: impl FnOnce(&Waiting) -> bool) -> Option<Waiting> {
    let token = hash_token(token);
    // Locked from here to the end, so that two answers at the same time do not both get it.
    let mut all = all();
    let waiting = all.get(&token)?;
    if is_over(waiting, now_ms) {
        all.remove(&token);
        return None;
    }
    if fits(waiting) { all.remove(&token) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_cannot_fill_it() {
        let ip = IpAddr::from([203, 0, 113, 9]);
        let waiting = |started_at| Waiting {
            connection_id: "sso_1".into(),
            purpose: Purpose::SignIn { invite: None },
            step: Step::Saml { request_id: "_1".into() },
            ip,
            started_at,
        };
        for number in 0..MOST_FOR_ONE_ADDRESS {
            assert!(!is_full_for(ip, 1000), "{number}");
            add(waiting(1000)).unwrap();
        }
        assert!(is_full_for(ip, 1000));
        assert!(!is_full_for(IpAddr::from([203, 0, 113, 10]), 1000));
        // A visitor with IPv6 has a whole /64 of addresses.
        let ip6 = |last| IpAddr::from([0x2001, 0xdb8, 1, 2, 0, 0, 0, last]);
        for number in 0..MOST_FOR_ONE_ADDRESS as u16 {
            add(Waiting { ip: ip6(number), ..waiting(1000) }).unwrap();
        }
        assert!(is_full_for(ip6(9999), 1000));
        assert!(!is_full_for(ip, 1000 + MINUTES * 60 * 1000), "they are over by then");
        let shared = shared_address().expect("this machine has a gateway");
        for _ in 0..=MOST_FOR_ONE_ADDRESS {
            add(Waiting { ip: shared, ..waiting(1000) }).unwrap();
        }
        assert!(!is_full_for(shared, 1000));
        let token = add(waiting(1000)).unwrap();
        assert!(take(&token, 1000, |_| false).is_none());
        assert!(take(&token, 1000, |_| true).is_some(), "what does not fit uses nothing up");
        assert!(take(&token, 1000, |_| true).is_none());
        let token = add(waiting(1000)).unwrap();
        let over = 1000 + MINUTES * 60 * 1000;
        assert!(take(&token, over, |_| true).is_none());
        assert!(take(&token, 1000, |_| true).is_none(), "it is gone");
    }
}
