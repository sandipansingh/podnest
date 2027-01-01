//! The emails to people about their account.

use std::future::Future;

use podnest_actions::areas::account::{AccountMail, account_mail, write_to};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::entities::notification_targets;
use podnest_integrations::notifications::{Fact, Level, Notice};
use tokio::sync::Semaphore;

use crate::AppState;

/// A mail server can take 30 seconds. More at once than this is an attack.
static SENDING: Semaphore = Semaphore::const_new(20);
/// Each email to an address counts as this many tries, so that nobody fills a stranger's mailbox.
/// Of the 10 tries in 15 minutes, 3 emails are left.
const COUNTS_AS: usize = 4;

pub fn not_set_up() -> Error {
    Error::conflict(
        "Podnest cannot write emails to people here. An Owner can switch it on in the settings \
         under Sign-in.",
    )
}

/// Refuses if too many emails were asked for, for this address or by these people or places.
pub fn count(state: &AppState, email: &str, by: &[String]) -> Result<()> {
    let now = state.cx.clock.now_ms();
    // Names of their own, so that asking for emails does not keep anybody from signing in.
    let to = format!("email-to:{email}");
    let by: Vec<_> = by.iter().map(|name| format!("email-by:{name}")).collect();
    let mut names: Vec<_> = by.iter().map(String::as_str).collect();
    names.push(&to);
    state.tries.check(&names, now)?;
    state.tries.wrong(&names, now);
    (1..COUNTS_AS).for_each(|_| state.tries.wrong(&[&to], now));
    Ok(())
}

/// Does the work after the answer. What goes wrong is only in the log of `web`.
pub fn later(work: impl Future<Output = Result<()>> + Send + 'static) -> Result<()> {
    let turn = SENDING.try_acquire().map_err(|_| Error::TooMany)?;
    tokio::spawn(async move {
        if let Err(error) = work.await {
            tracing::warn!("an email about an account was not sent: {error}");
        }
        drop(turn);
    });
    Ok(())
}

pub async fn send(
    state: &AppState,
    connection: &notification_targets::Model,
    email: &str,
    mut notice: Notice,
) -> Result<()> {
    notice.at_ms = state.cx.clock.now_ms();
    write_to(&state.cx.secrets, connection, email)?.send(&notice).await
}

/// Tells a person what happened to their account, if Podnest can. The change is done already, so
/// this must not make it fail.
pub async fn tell(state: &AppState, email: String, notice: Notice) -> Result<()> {
    let AccountMail::On(connection) = account_mail(state.cx.db.read()).await? else {
        return Ok(());
    };
    let state = state.clone();
    if later(async move { send(&state, &connection, &email, notice).await }).is_err() {
        tracing::warn!("too many emails at once, so one about an account was not sent");
    }
    Ok(())
}

/// 40 random bits, without letters that look like digits.
pub fn new_code() -> Result<String> {
    const LETTERS: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).internal()?;
    Ok(bytes.iter().map(|byte| char::from(LETTERS[usize::from(byte % 32)])).collect())
}

/// As people type it, with spaces, a line in the middle or small letters.
pub fn clean_code(code: &str) -> String {
    code.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect()
}

const NOT_YOU: &str = "If you did not ask for this, you can ignore this email.";

fn notice(title: &str, text: String) -> Notice {
    Notice {
        event: "account".to_owned(),
        level: Level::Info,
        title: title.to_owned(),
        text,
        facts: Vec::new(),
        url: None,
        at_ms: 0,
    }
}

pub fn new_password(url: String) -> Notice {
    let text = format!(
        "Open this link to choose a new password for Podnest. It works once, for 30 minutes.\n\n\
         {NOT_YOU}"
    );
    Notice { url: Some(url), ..notice("Choose a new password", text) }
}

pub fn no_password() -> Notice {
    let text = "Somebody asked for a new password for your Podnest account. It has no password. \
                Sign in the way you always do, such as with a passkey or with Google.";
    notice("Your account has no password", format!("{text}\n\n{NOT_YOU}"))
}

pub fn company_account() -> Notice {
    let text = "Somebody asked for a new password for your Podnest account. Your company manages \
                it, so Podnest cannot change the password. Use the company login on the sign-in \
                page, or ask your company.";
    notice("Your company manages your account", format!("{text}\n\n{NOT_YOU}"))
}

pub fn invite(team: &str, days: i64, url: String) -> Notice {
    let text = format!(
        "You are invited to the team \"{team}\" in Podnest. Open this link to join. It works once, \
         for {days} days.\n\nIf you did not expect this, you can ignore this email."
    );
    Notice { url: Some(url), ..notice("You are invited to Podnest", text) }
}

pub fn password_changed() -> Notice {
    let text = "The password of your Podnest account was changed with a link from an email, and \
                you were signed out everywhere.\n\nIf that was not you, tell the owner of this \
                Podnest at once.";
    notice("Your password was changed", text.to_owned())
}

pub fn owner_made_a_link() -> Notice {
    let text = "The owner of this Podnest made a link with which you can choose a new password for \
                your account. They send it to you themselves.\n\nIf you did not ask for that, talk \
                to them.";
    notice("A link for a new password was made for you", text.to_owned())
}

pub fn owner_reset_codes() -> Notice {
    let text = "The owner of this Podnest switched off the two-factor codes of your account and \
                removed its passkeys. You were signed out everywhere. Sign in with your password, \
                and set up new ones.\n\nIf you did not ask for that, talk to them.";
    notice("Your two-factor codes were switched off", text.to_owned())
}

pub fn code(code: &str) -> Notice {
    let (first, second) = code.split_at(code.len() / 2);
    let text = format!(
        "Enter this code in Podnest to use this address for your account. It works for 15 \
         minutes.\n\n{NOT_YOU}"
    );
    let code = Fact { name: "Code".to_owned(), value: format!("{first}-{second}") };
    Notice { facts: vec![code], ..notice("Your code for Podnest", text) }
}

pub fn has_account() -> Notice {
    let text = "Somebody wants to use this address for their Podnest account. Another account has \
                it already, so nothing was changed.";
    notice("This address has an account already", format!("{text}\n\n{NOT_YOU}"))
}

pub fn email_changed() -> Notice {
    let text = "Your Podnest account has another email address now, and this one does not work for \
                it any more.\n\nIf that was not you, tell the owner of this Podnest at once.";
    notice("Your email was changed", text.to_owned())
}
