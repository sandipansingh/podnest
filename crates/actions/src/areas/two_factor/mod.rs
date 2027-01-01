//! Codes from an authenticator app (TOTP, RFC 6238), and the recovery codes for a lost phone.
//!
//! `users.totp_sealed` is filled only while they are on. It holds the secret, the last code that was
//! used and the hashes of the recovery codes.

pub mod team;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_db::{
    WriteTx,
    entities::{sessions, teams, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use totp_rs::Totp;

use super::password::{AccountRef, account, find_user};
use crate::{Action, Change, Cx, Risk, Target, Undo, register_action};

const RECOVERY_CODES: usize = 10;

#[derive(Serialize, Deserialize)]
struct Saved {
    secret: String,
    /// The 30 seconds that the last used code was for. It and older ones are not taken again.
    last_step: u64,
    /// Hashes. Each code is removed when it is used.
    recovery: Vec<String>,
}

/// What authenticator apps call the entry.
const NAME: &str = "Podnest";

/// A new secret, in the form that authenticator apps take.
pub fn new_secret() -> Secret {
    totp_rs::Secret::generate().to_base32().into()
}

/// The address behind the QR code. Without the domain, somebody with two Podnests could not tell
/// their entries apart. It only changes what the app shows, never the codes.
pub fn url(secret: &Secret, email: &str, domain: Option<&str>) -> Result<String> {
    let name = domain.map_or_else(|| NAME.to_owned(), |domain| format!("{NAME} ({domain})"));
    // The standard does not allow a colon in either name.
    let totp = build(secret.expose(), &email.replace(':', " "), &name.replace(':', " "))?;
    totp.to_url().internal()
}

fn build(secret: &str, email: &str, name: &str) -> Result<Totp> {
    let secret = totp_rs::Secret::try_from_base32(secret);
    // Its text could hold the secret.
    let secret = secret.map_err(|_| anyhow::anyhow!("a two-factor secret is damaged"))?;
    let totp = totp_rs::Builder::new()
        .with_secret(secret)
        .with_account_name(email)
        .with_issuer(Some(name));
    totp.build().map_err(|_| anyhow::anyhow!("a two-factor secret is not usable").into())
}

/// The step of a right code. The one before and after count too, for clocks that are a bit off.
fn step(secret: &str, code: &str, now_ms: i64) -> Result<Option<u64>> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    Ok(build(secret, "account", NAME)?.check(&code, now_ms.max(0) as u64 / 1000))
}

fn place(user_id: &str) -> String {
    format!("users.totp:{user_id}")
}

fn open(cx: &Cx, user: &users::Model) -> Result<Option<Saved>> {
    let Some(sealed) = &user.totp_sealed else { return Ok(None) };
    let saved = cx.secrets.open(sealed.as_str(), &place(&user.id))?;
    serde_json::from_slice(&saved).map(Some).internal()
}

async fn save(cx: &Cx, tx: &WriteTx, user: users::Model, saved: Option<&Saved>) -> Result<()> {
    let sealed = match saved {
        Some(saved) => {
            let text = serde_json::to_vec(saved).internal()?;
            Some(cx.secrets.seal(&text, &place(&user.id))?.into())
        }
        None => None,
    };
    let mut user = user.into_active_model();
    user.totp_sealed = Set(sealed);
    user.update(&**tx).await?;
    Ok(())
}

/// Which kind of code was right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Used {
    App,
    Recovery,
}

/// Checks a code during a sign-in and uses it up, so that it works only once. The caller counts
/// the tries, and must commit `tx` when a code was right.
pub async fn use_code(cx: &Cx, tx: &WriteTx, user_id: &str, code: &str) -> Result<Option<Used>> {
    // Read inside the transaction, so that two sign-ins at once cannot use the same code.
    let user = find_user(tx, user_id).await?;
    let Some(mut saved) = open(cx, &user)? else { return Ok(None) };
    let used = if let Some(step) = step(&saved.secret, code, cx.clock.now_ms())? {
        if step <= saved.last_step {
            return Ok(None);
        }
        saved.last_step = step;
        Used::App
    } else {
        let hash = recovery_hash(code);
        let Some(place) = saved.recovery.iter().position(|saved| *saved == hash) else {
            return Ok(None);
        };
        saved.recovery.remove(place);
        Used::Recovery
    };
    save(cx, tx, user, Some(&saved)).await?;
    Ok(Some(used))
}

/// Without what people add or change when they type it in. The codes are random and long enough for
/// a fast hash.
fn recovery_hash(code: &str) -> String {
    let code: String = code.chars().filter(char::is_ascii_alphanumeric).collect();
    let hash = Sha256::digest(code.to_ascii_lowercase());
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Codes like `k3x9q-2mf7a-p4wtn`, each with 75 random bits.
fn new_recovery_codes() -> Vec<String> {
    let code = || {
        let text = new_secret().expose().to_ascii_lowercase();
        format!("{}-{}-{}", &text[..5], &text[5..10], &text[10..15])
    };
    (0..RECOVERY_CODES).map(|_| code()).collect()
}

/// Shown only this once.
#[derive(Serialize)]
pub struct RecoveryCodes {
    pub recovery_codes: Vec<String>,
}

impl RecoveryCodes {
    fn new() -> (Self, Vec<String>) {
        let codes = new_recovery_codes();
        let hashes = codes.iter().map(|code| recovery_hash(code)).collect();
        (Self { recovery_codes: codes }, hashes)
    }
}

/// Switches the codes on, once the person has shown that their app knows the secret.
#[derive(Serialize, Deserialize)]
pub struct EnableTwoFactor {
    pub user_id: String,
    #[serde(with = "podnest_core::secret::for_sealing")]
    pub secret: Secret,
    #[serde(with = "podnest_core::secret::for_sealing")]
    pub code: Secret,
    /// Every other session ends. It may belong to someone who knows only the password.
    pub keep_session: Option<String>,
}

register_action!(EnableTwoFactor);

#[async_trait]
impl Action for EnableTwoFactor {
    const NAME: &'static str = "me.enable_two_factor";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = RecoveryCodes;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if find_user(tx, &self.user_id).await?.totp_sealed.is_some() {
            return Err(already_on());
        }
        let warnings = vec!["You are signed out everywhere else.".to_owned()];
        Ok(Change { warnings, ..switched(false, true) })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(RecoveryCodes, Undo)> {
        let user = find_user(tx, &self.user_id).await?;
        let step = step(self.secret.expose(), self.code.expose(), cx.clock.now_ms())?;
        let wrong = "This code is wrong. Check that the clock of your phone is right.";
        let last_step = step.ok_or_else(|| Error::invalid("code", wrong))?;
        let (codes, recovery) = RecoveryCodes::new();
        let secret = self.secret.expose().to_owned();
        save(cx, tx, user, Some(&Saved { secret, last_step, recovery })).await?;
        let mut others =
            sessions::Entity::delete_many().filter(sessions::Column::UserId.eq(&*self.user_id));
        if let Some(keep) = &self.keep_session {
            others = others.filter(sessions::Column::Id.ne(keep.as_str()));
        }
        others.exec(&**tx).await?;
        let reason = "Switch two-factor codes off instead.".to_owned();
        Ok((codes, Undo::Impossible { reason }))
    }
}

pub fn already_on() -> Error {
    Error::conflict("Two-factor codes are already on. Switch them off first.")
}

fn switched(before: bool, after: bool) -> Change {
    Change {
        before: json!({ "two_factor": before }),
        after: json!({ "two_factor": after }),
        warnings: Vec::new(),
    }
}

/// Also for a lost phone, by the command on the server as `Actor::system`.
#[derive(Serialize, Deserialize)]
pub struct DisableTwoFactor {
    pub user_id: String,
}

register_action!(DisableTwoFactor);

#[async_trait]
impl Action for DisableTwoFactor {
    const NAME: &'static str = "me.disable_two_factor";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        must_be_on(tx, &self.user_id).await?;
        let mut warnings = vec!["Only the password is needed to sign in then.".to_owned()];
        let strict = team::required_of(&**tx, &self.user_id).await?;
        let strict = teams::Entity::find().filter(teams::Column::Id.is_in(strict));
        for team in strict.all(&**tx).await? {
            warnings.push(format!(
                "The team {} requires codes. You cannot reach it until you set them up again.",
                team.name
            ));
        }
        Ok(Change { warnings, ..switched(true, false) })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        let user = must_be_on(tx, &self.user_id).await?;
        save(cx, tx, user, None).await?;
        let reason = "The secret is deleted. Set two-factor codes up again instead.".to_owned();
        Ok((AccountRef { id: self.user_id.clone() }, Undo::Impossible { reason }))
    }
}

async fn must_be_on(tx: &WriteTx, user_id: &str) -> Result<users::Model> {
    let user = find_user(tx, user_id).await?;
    if user.totp_sealed.is_none() {
        return Err(Error::conflict("Two-factor codes are not on."));
    }
    Ok(user)
}

/// Makes new recovery codes. The old ones stop working.
#[derive(Serialize, Deserialize)]
pub struct RenewRecoveryCodes {
    pub user_id: String,
}

register_action!(RenewRecoveryCodes);

#[async_trait]
impl Action for RenewRecoveryCodes {
    const NAME: &'static str = "me.renew_recovery_codes";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = RecoveryCodes;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        must_be_on(tx, &self.user_id).await?;
        Ok(Change {
            after: json!({ "recovery_codes": "new" }),
            warnings: vec!["The old recovery codes stop working.".to_owned()],
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(RecoveryCodes, Undo)> {
        let user = must_be_on(tx, &self.user_id).await?;
        let mut saved = open(cx, &user)?.ok_or_else(|| Error::not_found("secret"))?;
        let (codes, recovery) = RecoveryCodes::new();
        saved.recovery = recovery;
        save(cx, tx, user, Some(&saved)).await?;
        let reason = "The old recovery codes are not kept.".to_owned();
        Ok((codes, Undo::Impossible { reason }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test values of RFC 6238, appendix B, cut to the last six digits.
    #[test]
    fn codes_are_the_ones_of_the_standard() {
        let secret = totp_rs::Secret::from("12345678901234567890".as_bytes()).to_base32();
        for (seconds, code) in [(59, "287082"), (1111111109, "081804"), (2000000000, "279037")] {
            let now = seconds * 1000;
            assert_eq!(step(&secret, code, now).unwrap(), Some(seconds as u64 / 30));
            assert_eq!(
                step(&secret, &format!(" {} {}", &code[..3], &code[3..]), now).unwrap(),
                Some(seconds as u64 / 30)
            );
            // Half a minute off is fine, a minute and a half is not.
            assert!(step(&secret, code, now + 30_000).unwrap().is_some());
            assert!(step(&secret, code, now + 90_000).unwrap().is_none());
        }
        for wrong in ["", "28708", "2870822", "२८७०८२", "abcdef"] {
            assert_eq!(step(&secret, wrong, 59_000).unwrap(), None, "{wrong}");
        }
    }

    #[test]
    fn recovery_codes_differ() {
        let codes = new_recovery_codes();
        let different: std::collections::BTreeSet<_> = codes.iter().collect();
        assert_eq!(different.len(), RECOVERY_CODES);
        assert!(codes.iter().all(|code| code.len() == 17), "{codes:?}");
    }
}
