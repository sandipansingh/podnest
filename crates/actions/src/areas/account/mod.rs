//! A person's own name and email, a password that they forgot, and which email connection Podnest
//! writes to people with.

mod help;
mod sign_in_length;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{members, notification_targets, scim_users, sessions, settings, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use podnest_integrations::{notifications::Notifier, providers};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    notifications::{is_secret, notifier, read_settings},
    password::{AccountRef, account, find_user, needs_company_login},
    sso::check_cannot_join_again,
};
use crate::{
    Action, Change, Cx, GIVE_ACCESS, ROLE_OWNER, Risk, Target, Undo, instance_team, mark,
    register_action,
};

pub use help::{HelpWithLostPhone, HelpWithPassword};
pub use sign_in_length::{
    SetSignInDays, sign_in_days, sign_in_days_target, sign_in_lasts_ms, signed_in_at,
};

/// The row in `settings` that names the connection.
const KEY: &str = "account_mail";
/// The kinds of notification targets that can write to any address.
const EMAIL_KINDS: [&str; 2] = ["email", "resend"];

// --- Which connection writes to people ---------------------------------------------------------

/// What `settings` holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Chosen {
    target_id: String,
    /// Of the connection's settings at that time. Whoever may only change notifications could
    /// otherwise lead the links for new passwords to a mail server of their own.
    mark: String,
}

#[derive(Clone, Debug)]
pub enum AccountMail {
    Off,
    /// The connection is another one than the Owner chose, or it is gone.
    Changed {
        target_id: String,
    },
    On(notification_targets::Model),
}

/// The email connections of the first team. Those of other teams never write to people, because
/// their mail server could read everything.
pub async fn email_connections(
    db: &impl ConnectionTrait,
) -> Result<Vec<notification_targets::Model>> {
    let all = notification_targets::Entity::find()
        .filter(notification_targets::Column::TeamId.eq(instance_team(db).await?))
        .filter(notification_targets::Column::Provider.is_in(EMAIL_KINDS));
    Ok(all.all(db).await?)
}

async fn chosen(db: &impl ConnectionTrait) -> Result<Option<Chosen>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(KEY)).one(db).await?;
    let Some(Json(value)) = row.and_then(|row| row.value) else { return Ok(None) };
    Ok(Some(serde_json::from_value(value).internal()?))
}

pub async fn account_mail(db: &impl ConnectionTrait) -> Result<AccountMail> {
    let Some(chosen) = chosen(db).await? else { return Ok(AccountMail::Off) };
    let mut all = email_connections(db).await?.into_iter();
    let found = all.find(|row| row.id == chosen.target_id);
    Ok(match found.filter(|row| mark(&row.settings_sealed) == chosen.mark) {
        Some(row) => AccountMail::On(row),
        None => AccountMail::Changed { target_id: chosen.target_id },
    })
}

/// What an Owner looks at before they trust a connection: where it sends emails, and as whom.
#[derive(Debug, Serialize)]
pub struct EmailConnection {
    pub id: String,
    pub name: String,
    /// The settings that are not secret, with the names that people know.
    pub settings: Vec<(String, String)>,
    /// Changes with the settings, also with the secret ones.
    pub mark: String,
}

pub fn look_at(secrets: &SecretBox, row: notification_targets::Model) -> Result<EmailConnection> {
    let mut saved = read_settings(secrets, &row)?;
    // Whom it writes to is about alerts only.
    saved.remove("to");
    let provider = providers::<dyn Notifier>().find(|known| known.id == row.provider);
    let kind = provider.map(|known| ("Kind".to_owned(), known.name.to_owned()));
    let fields = provider.iter().flat_map(|known| known.fields);
    let settings = fields.filter(|field| !is_secret(&row.provider, field.id)).filter_map(|field| {
        let value = saved.get(field.id)?.as_ref()?.expose().to_owned();
        Some((field.name.to_owned(), value))
    });
    let settings = kind.into_iter().chain(settings).collect();
    Ok(EmailConnection { settings, mark: mark(&row.settings_sealed), id: row.id, name: row.name })
}

/// The connection, but it writes only to this address.
pub fn write_to(
    secrets: &SecretBox,
    row: &notification_targets::Model,
    email: &str,
) -> Result<Box<dyn Notifier>> {
    // The field takes several addresses with commas between them.
    if email.contains([',', '<', '>', '"', '\r', '\n']) {
        return Err(Error::invalid("email", "This is not an email address."));
    }
    let mut settings = read_settings(secrets, row)?;
    settings.insert("to".to_owned(), Some(Secret::from(email)));
    notifier(&row.provider, settings, true)
}

pub async fn account_mail_target(db: &impl ConnectionTrait) -> Result<Target> {
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "setting",
        id: Some(KEY.to_owned()),
    })
}

#[derive(Debug, Serialize)]
pub struct AccountMailRef {
    pub target_id: Option<String>,
}

/// Chooses the connection that writes to people about their account, or none.
#[derive(Serialize, Deserialize)]
pub struct SetAccountMail {
    target_id: Option<String>,
    /// Of the settings that the Owner has seen.
    mark: Option<String>,
    /// Takes the old mark back as it was. Then a connection that was changed since stays off.
    undo: bool,
}

impl SetAccountMail {
    pub fn new(target_id: Option<String>, mark: Option<String>) -> Self {
        Self { target_id, mark, undo: false }
    }

    async fn plan(&self, tx: &WriteTx) -> Result<Option<Chosen>> {
        let Some(id) = &self.target_id else { return Ok(None) };
        let Some(seen) = &self.mark else {
            return Err(Error::invalid("mark", "Send the mark from GET /account-mail too."));
        };
        if self.undo {
            return Ok(Some(Chosen { target_id: id.clone(), mark: seen.clone() }));
        }
        let mut all = email_connections(&**tx).await?.into_iter();
        let row = all.find(|row| row.id == *id).ok_or_else(|| {
            Error::invalid("target_id", "Choose an email connection of the first team.")
        })?;
        let mark = mark(&row.settings_sealed);
        if mark != *seen {
            return Err(Error::conflict(
                "This connection was changed in the meantime. Look at it again before you choose \
                 it.",
            ));
        }
        Ok(Some(Chosen { target_id: row.id, mark }))
    }
}

register_action!(SetAccountMail);

#[async_trait]
impl Action for SetAccountMail {
    const NAME: &'static str = "account_mail.set";
    const PERMISSION: &'static str = "settings.update";
    const RISK: Risk = Risk::Risky;
    type Output = AccountMailRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account_mail_target(&**tx).await
    }

    /// Whoever chooses the mail server can read the links for new passwords, so can be anyone.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = self.target(tx).await?;
        Ok(vec![("*".to_owned(), target.clone()), (GIVE_ACCESS.to_owned(), target)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let after = self.plan(tx).await?;
        let warning = "Whoever can read what this connection sends can set new passwords for the \
                       people of this install.";
        Ok(Change {
            before: json!(chosen(&**tx).await?),
            warnings: after.iter().map(|_| warning.to_owned()).collect(),
            after: json!(after),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(AccountMailRef, Undo)> {
        let before = chosen(&**tx).await?;
        let after = self.plan(tx).await?;
        settings::Entity::delete_many().filter(settings::Column::Key.eq(KEY)).exec(&**tx).await?;
        if let Some(after) = &after {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(KEY.to_owned()),
                value: Set(Some(Json(json!(after)))),
                value_sealed: Set(None),
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        let (target_id, mark) = before.map(|old| (old.target_id, old.mark)).unzip();
        let args = json!(Self { target_id, mark, undo: true });
        let undo = Undo::Run { action: Self::NAME, args, expects: json!(after) };
        Ok((AccountMailRef { target_id: self.target_id.clone() }, undo))
    }
}

// --- Whose account it is -----------------------------------------------------------------------

/// Whether a company decides about this account. Then the person changes neither email nor password
/// with an email.
///
/// SCIM may change the email of an account that it made. With a link to that address, a stolen SCIM
/// token would lead into the account. It cannot change the one of an Owner
/// who stays.
pub async fn is_run_by_company(db: &impl ConnectionTrait, user_id: &str) -> Result<bool> {
    if needs_company_login(db, user_id).await? {
        return Ok(true);
    }
    let made = scim_users::Entity::find()
        .filter(scim_users::Column::UserId.eq(user_id))
        .filter(scim_users::Column::CreatedAccount.eq(true))
        .all(db)
        .await?;
    if made.is_empty() {
        return Ok(false);
    }
    let owns = members::Entity::find()
        .filter(members::Column::UserId.eq(user_id))
        .filter(members::Column::RoleId.eq(ROLE_OWNER))
        .filter(members::Column::ProjectId.is_null())
        .filter(members::Column::EndsAt.is_null())
        .all(db)
        .await?;
    Ok(made.iter().any(|person| !owns.iter().any(|member| member.team_id == person.team_id)))
}

async fn check_is_own(tx: &WriteTx, user_id: &str) -> Result<()> {
    if is_run_by_company(&**tx, user_id).await? {
        return Err(Error::conflict("Your company manages this account. Ask them to change it."));
    }
    Ok(())
}

// --- Name --------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
pub struct ChangeOwnName {
    pub user_id: String,
    pub name: String,
}

register_action!(ChangeOwnName);

#[async_trait]
impl Action for ChangeOwnName {
    const NAME: &'static str = "me.change_name";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Safe;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = json!({ "name": find_user(tx, &self.user_id).await?.name });
        Ok(Change { before, after: json!({ "name": clean_name(&self.name)? }), warnings: vec![] })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        let user = find_user(tx, &self.user_id).await?;
        let (old, new) = (user.name.clone(), clean_name(&self.name)?);
        let mut user = user.into_active_model();
        user.name = Set(new.clone());
        user.update(&**tx).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "user_id": self.user_id, "name": old }),
            expects: json!({ "name": new }),
        };
        Ok((AccountRef { id: self.user_id.clone() }, undo))
    }
}

// --- Email -------------------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct NewEmailAsked {
    /// The person's ID.
    pub id: String,
    /// Goes back with the code from the email.
    pub ticket: String,
}

/// The first step of a new email: only writes down that somebody asked. The caller sends the code.
#[derive(Serialize, Deserialize)]
pub struct AskForNewEmail {
    user_id: String,
    email: String,
    /// The caller made it. It can be opened only by the server.
    #[serde(with = "podnest_core::secret::for_sealing")]
    ticket: Secret,
}

impl AskForNewEmail {
    pub fn new(user_id: String, email: String, ticket: String) -> Self {
        Self { user_id, email, ticket: ticket.into() }
    }
}

register_action!(AskForNewEmail);

#[async_trait]
impl Action for AskForNewEmail {
    const NAME: &'static str = "me.ask_new_email";
    const PERMISSION: &'static str = "me.update";
    // It writes to an address that may belong to somebody else.
    const RISK: Risk = Risk::Risky;
    type Output = NewEmailAsked;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    /// Says nothing about whether another account has the address. Only its mailbox learns that.
    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_is_own(tx, &self.user_id).await?;
        let user = find_user(tx, &self.user_id).await?;
        if user.email == self.email {
            return Err(Error::invalid("email", "This is your email already."));
        }
        Ok(Change { after: json!({ "code_sent_to": self.email }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(NewEmailAsked, Undo)> {
        check_cannot_join_again(cx, tx, &find_user(tx, &self.user_id).await?.email).await?;
        let asked =
            NewEmailAsked { id: self.user_id.clone(), ticket: self.ticket.expose().to_owned() };
        let reason = "Nothing has changed yet, and a sent email cannot be taken back.".to_owned();
        Ok((asked, Undo::Impossible { reason }))
    }
}

/// The caller has checked that the person can read what is sent to the new address.
#[derive(Serialize, Deserialize)]
pub struct ChangeOwnEmail {
    pub user_id: String,
    /// The one from when the person asked.
    pub old: String,
    pub new: String,
}

register_action!(ChangeOwnEmail);

#[async_trait]
impl Action for ChangeOwnEmail {
    const NAME: &'static str = "me.change_email";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_is_own(tx, &self.user_id).await?;
        if find_user(tx, &self.user_id).await?.email != self.old {
            return Err(Error::conflict("Your email was changed in the meantime."));
        }
        let taken = users::Entity::find().filter(users::Column::Email.eq(&self.new));
        if taken.one(&**tx).await?.is_some() {
            return Err(Error::conflict("Another account has this email already."));
        }
        Ok(Change {
            before: json!({ "email": self.old }),
            after: json!({ "email": self.new }),
            warnings: vec!["From now on you sign in with the new email.".to_owned()],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        check_cannot_join_again(cx, tx, &self.old).await?;
        let mut user = find_user(tx, &self.user_id).await?.into_active_model();
        user.email = Set(self.new.clone());
        user.update(&**tx).await?;
        // Undo is open to Owners, and the address could belong to somebody else by then.
        let reason = "Change it again instead, so that the address is checked.".to_owned();
        Ok((AccountRef { id: self.user_id.clone() }, Undo::Impossible { reason }))
    }
}

// --- A forgotten password ----------------------------------------------------------------------

/// Sets a new password for whoever has the link from the email. It signs nobody in: a two-factor
/// code and every other rule of signing in still count.
#[derive(Serialize, Deserialize)]
pub struct ResetForgottenPassword {
    user_id: String,
    /// Where the link went.
    email: String,
    #[serde(with = "podnest_core::secret::for_sealing")]
    new_hash: Secret,
    /// The one from when the link was made, so that it works only once.
    #[serde(with = "podnest_core::secret::for_sealing")]
    old_hash: Secret,
    /// Who made the link, if it was not sent by email.
    #[serde(default)]
    made_by: Option<String>,
}

impl ResetForgottenPassword {
    pub fn new(
        user: users::Model,
        old_hash: String,
        new_hash: String,
        made_by: Option<String>,
    ) -> Self {
        Self {
            made_by,
            user_id: user.id,
            email: user.email,
            new_hash: new_hash.into(),
            old_hash: old_hash.into(),
        }
    }
}

register_action!(ResetForgottenPassword);

#[async_trait]
impl Action for ResetForgottenPassword {
    const NAME: &'static str = "me.reset_forgotten_password";
    const PERMISSION: &'static str = "me.update";
    const RISK: Risk = Risk::Risky;
    type Output = AccountRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        account(tx, &self.user_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_is_own(tx, &self.user_id).await?;
        let user = find_user(tx, &self.user_id).await?;
        // Empty for an account without a password, which only an Owner can help.
        let hash = user.password_hash.as_ref().map(|hash| hash.as_str()).unwrap_or_default();
        if user.email != self.email || hash != self.old_hash.expose() {
            return Err(Error::conflict("This link was used already. Ask for a new one."));
        }
        if let Some(maker) = &self.made_by {
            help::check_may_still_help(tx, maker, &self.user_id, 0).await?;
        }
        Ok(Change {
            after: json!({ "password": "changed", "with": "a link" }),
            warnings: vec!["You are signed out everywhere.".to_owned()],
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(AccountRef, Undo)> {
        // A preview knows no time. So only this finds out that the maker's access has ended.
        if let Some(maker) = &self.made_by {
            help::check_may_still_help(tx, maker, &self.user_id, cx.clock.now_ms()).await?;
        }
        let mut user = find_user(tx, &self.user_id).await?.into_active_model();
        user.password_hash = Set(Some(self.new_hash.expose().to_owned().into()));
        user.update(&**tx).await?;
        sessions::Entity::delete_many()
            .filter(sessions::Column::UserId.eq(&*self.user_id))
            .exec(&**tx)
            .await?;
        let reason = "The old password is not kept. Change it again instead.".to_owned();
        Ok((AccountRef { id: self.user_id.clone() }, Undo::Impossible { reason }))
    }
}
