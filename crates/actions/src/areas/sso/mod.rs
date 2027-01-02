//! Company logins of a team, with OpenID Connect or SAML.
//!
//! Whoever may change one decides who can sign in as whom, so `sso.*` belongs to the Owner.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, clean_name, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{linked_accounts, roles, sso_connections, teams},
    kinds::SsoKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, sea_query::Expr,
    },
    values::{Json, Sealed},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, instance_team, mark, register_action};

/// What the provider and Podnest know about each other, by name.
pub type Settings = BTreeMap<String, Secret>;

/// Never shown again after they were saved.
const HIDDEN: [&str; 2] = ["client_secret", "private_key"];

/// The setting with the role that people get who sign in here for the first time without an invite.
/// Without it, nobody joins like that.
pub const JOIN_ROLE: &str = "join_role_id";

/// The setting that shows a button for this login to everybody on the sign-in page. Only the first
/// team may have it: that page is everybody's, and the button can have any name.
pub const ON_SIGN_IN_PAGE: &str = "on_sign_in_page";

/// These settings are about Podnest's side. The provider is never asked with them.
pub const OURS: [&str; 2] = [JOIN_ROLE, ON_SIGN_IN_PAGE];

/// Anybody can get an email there, so everybody would be let in.
const PUBLIC_MAIL: [&str; 22] = [
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "yahoo.com",
    "ymail.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "aol.com",
    "proton.me",
    "protonmail.com",
    "gmx.com",
    "gmx.net",
    "gmx.de",
    "web.de",
    "mail.com",
    "zoho.com",
    "yandex.com",
    "qq.com",
];

/// Who the provider is. Whoever can change these decides whose answers count.
const PROVIDER: [&str; 3] = ["issuer", "idp_issuer", "idp_certificates"];

/// How `linked_accounts` names the accounts of a connection. The second name is for those that the
/// person connected while signed in. Only they open teams besides the connection's own.
pub fn account_names(id: &str) -> [String; 2] {
    [format!("sso:{id}"), format!("sso:{id}:confirmed")]
}

/// The settings that people may see.
pub fn shown(settings: &Settings) -> BTreeMap<String, String> {
    let shown = settings.iter().filter(|(name, _)| !HIDDEN.contains(&name.as_str()));
    shown.map(|(name, value)| (name.clone(), value.expose().to_owned())).collect()
}

/// Opens the settings of a saved connection.
pub fn open(secrets: &SecretBox, row: &sso_connections::Model) -> Result<Settings> {
    serde_json::from_slice(&secrets.open(row.settings_sealed.as_str(), &place(&row.id))?).internal()
}

/// All settings as one secret text, which is what the actions take.
pub fn pack(settings: &Settings) -> Secret {
    let plain: BTreeMap<_, _> = settings.iter().map(|(name, v)| (name, v.expose())).collect();
    Secret::from(json!(plain).to_string())
}

fn unpack(text: &Secret) -> Result<Settings> {
    serde_json::from_str(text.expose()).internal()
}

fn seal(cx: &Cx, id: &str, settings: &Secret) -> Result<Sealed> {
    cx.secrets.seal(settings.expose().as_bytes(), &place(id)).map(Into::into)
}

fn place(id: &str) -> String {
    format!("sso_connections:{id}")
}

pub fn target(row: &sso_connections::Model) -> Target {
    of_team(&row.team_id, &row.id)
}

fn of_team(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "company login",
        id: Some(id.to_owned()),
    }
}

/// Adds a company login.
#[derive(Serialize, Deserialize)]
pub struct CreateConnection {
    pub id: String,
    pub team_id: String,
    pub kind: SsoKind,
    pub name: String,
    pub domains: Vec<String>,
    pub enabled: bool,
    /// Made with [`pack`].
    #[serde(with = "for_sealing")]
    pub settings: Secret,
}

register_action!(CreateConnection);

#[async_trait]
impl Action for CreateConnection {
    const NAME: &'static str = "sso.create";
    const PERMISSION: &'static str = "sso.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(of_team(&self.team_id, &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        everything(self.target(tx).await?)
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        let after = json!({
            "kind": self.kind,
            "name": clean_name(&self.name)?,
            "domains": clean_domains(&self.domains)?,
            "enabled": self.enabled,
            "settings": shown(&unpack(&self.settings)?),
        });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        sso_connections::Entity::insert(sso_connections::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            kind: Set(self.kind),
            name: Set(clean_name(&self.name)?),
            settings_sealed: Set(seal(cx, &self.id, &self.settings)?),
            domains: Set(Json(json!(clean_domains(&self.domains)?))),
            enabled: Set(self.enabled),
        })
        .exec_without_returning(&**tx)
        .await?;
        let undo = Undo::Run {
            action: DeleteConnection::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&find(tx, &self.id).await?),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Holds everything as it should be afterwards, not only what is different.
#[derive(Serialize, Deserialize)]
pub struct ChangeConnection {
    pub id: String,
    pub name: String,
    pub domains: Vec<String>,
    pub enabled: bool,
    #[serde(with = "for_sealing")]
    pub settings: Secret,
    /// [`describe`] of what the new state was made from. If somebody else was faster, their change
    /// must not get lost.
    pub made_from: Option<Value>,
}

register_action!(ChangeConnection);

#[async_trait]
impl Action for ChangeConnection {
    const NAME: &'static str = "sso.update";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target(&row))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        everything(self.target(tx).await?)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let before = describe(&row);
        if self.made_from.as_ref().is_some_and(|from| *from != before) {
            return Err(Error::conflict("Somebody else changed this company login just now."));
        }
        let (settings, domains) = (unpack(&self.settings)?, clean_domains(&self.domains)?);
        let off = row.enabled && !self.enabled;
        let mut warnings = if off { without(tx, &row).await? } else { Vec::new() };
        // Not for a mere switching off, which must always work.
        if let Some(role_id) = settings.get(JOIN_ROLE)
            && !off
        {
            let role = join_role(tx, &row.team_id, role_id.expose()).await?;
            let role = role.ok_or_else(|| {
                let message = "Choose a role of this team that does not give every right.";
                Error::invalid(JOIN_ROLE, message)
            })?;
            if let Some(public) = domains.iter().find(|one| PUBLIC_MAIL.contains(&one.as_str())) {
                let message = format!(
                    "Anybody can get an email at {public}, so everybody could join. Remove this \
                     domain, or let people join only with an invite."
                );
                return Err(Error::invalid("domains", message));
            }
            warnings.push(format!(
                "Everybody whom the provider lets in with an email at {} joins this team as {}.",
                domains.join(", "),
                role.name
            ));
        }
        if settings.contains_key(ON_SIGN_IN_PAGE) && !off {
            if instance_team(&**tx).await? != row.team_id {
                let message =
                    "Only the first team of this install can show its company login there.";
                return Err(Error::invalid(ON_SIGN_IN_PAGE, message));
            }
            let name = clean_name(&self.name)?;
            warnings.push(format!("Everybody who opens the sign-in page sees the name {name}."));
        }
        let after = json!({
            "kind": row.kind,
            "name": clean_name(&self.name)?,
            "domains": domains,
            "enabled": self.enabled,
            "settings": shown(&settings),
        });
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let args = json!({
            "id": row.id,
            "name": row.name,
            "domains": row.domains.0,
            "enabled": row.enabled,
            // `Undo` is sealed when it is saved.
            "settings": pack(&open(&cx.secrets, &row)?).expose(),
            "made_from": null,
        });
        let (old, new) = (open(&cx.secrets, &row)?, unpack(&self.settings)?);
        let same = old == new;
        if PROVIDER.iter().any(|name| old.get(*name) != new.get(*name)) {
            forget_trust(tx, &row.id).await?;
        }
        let mut row = row.into_active_model();
        row.name = Set(clean_name(&self.name)?);
        row.domains = Set(Json(json!(clean_domains(&self.domains)?)));
        row.enabled = Set(self.enabled);
        if !same {
            row.settings_sealed = Set(seal(cx, &self.id, &self.settings)?);
        }
        let row = row.update(&**tx).await?;
        let undo = Undo::Run { action: Self::NAME, args, expects: describe(&row) };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Removes a company login. People stay connected to it, so that undo brings everything back.
#[derive(Serialize, Deserialize)]
pub struct DeleteConnection {
    pub id: String,
}

register_action!(DeleteConnection);

#[async_trait]
impl Action for DeleteConnection {
    const NAME: &'static str = "sso.delete";
    const PERMISSION: &'static str = "sso.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target(&row))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let warnings = if row.enabled { without(tx, &row).await? } else { Vec::new() };
        Ok(Change { before: describe(&row), after: Value::Null, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let undo = Undo::Run {
            action: CreateConnection::NAME,
            args: json!({
                "id": row.id,
                "team_id": row.team_id,
                "kind": row.kind,
                "name": row.name,
                "domains": row.domains.0,
                "enabled": row.enabled,
                "settings": pack(&open(&cx.secrets, &row)?).expose(),
            }),
            expects: Value::Null,
        };
        sso_connections::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// The role for new people, if it is one of this team and does not give every right. Asked again at
/// each sign-in, because a role can change or go.
pub async fn join_role(tx: &WriteTx, team_id: &str, id: &str) -> Result<Option<roles::Model>> {
    let role = roles::Entity::find_by_id(id).one(&**tx).await?;
    Ok(role.filter(|role| {
        let given = role.permissions.0.as_array().map(Vec::as_slice).unwrap_or_default();
        role.team_id.as_deref().is_none_or(|team| team == team_id)
            && !given.iter().any(|one| one == "*" || one == "*.*")
    }))
}

/// Refuses to give this email free. It would have no account any more, and a company login that lets
/// new people join would take its person for a new one. Somebody whom the team removed, or who has
/// a weaker role, could come back like that. Also for a login that is off, because it can be
/// switched on again.
pub async fn check_cannot_join_again(cx: &Cx, tx: &WriteTx, email: &str) -> Result<()> {
    let Some((_, domain)) = email.rsplit_once('@') else { return Ok(()) };
    let domain = json!(domain.to_ascii_lowercase());
    for row in sso_connections::Entity::find().all(&**tx).await? {
        let listed = row.domains.0.as_array().is_some_and(|all| all.contains(&domain));
        if listed && open(&cx.secrets, &row)?.contains_key(JOIN_ROLE) {
            return Err(Error::conflict(
                "Your company manages accounts with this email. Ask the owner of your team.",
            ));
        }
    }
    Ok(())
}

/// Whoever chooses the provider can let it name anyone in the team, also an Owner. So this takes
/// everything that an Owner may do, and a role with only `sso.*` cannot make itself one.
fn everything(target: Target) -> Result<Vec<(String, Target)>> {
    Ok(vec![("*".to_owned(), target)])
}

/// People who let this provider open all their teams decided that about the old one. Without this,
/// the Owner of one team could put their own key in its place and get into the others. Undo comes
/// through here too, so it never brings the trust back.
async fn forget_trust(tx: &WriteTx, id: &str) -> Result<()> {
    let [name, confirmed] = account_names(id);
    linked_accounts::Entity::update_many()
        .col_expr(linked_accounts::Column::Provider, Expr::value(name))
        .filter(linked_accounts::Column::Provider.eq(confirmed))
        .exec(&**tx)
        .await?;
    Ok(())
}

async fn find(tx: &WriteTx, id: &str) -> Result<sso_connections::Model> {
    let row = sso_connections::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found("company login"))
}

/// The state of a connection, with a mark in place of its settings.
pub fn describe(row: &sso_connections::Model) -> Value {
    json!({
        "kind": row.kind,
        "name": row.name,
        "domains": row.domains.0,
        "enabled": row.enabled,
        "settings": mark(&row.settings_sealed),
    })
}

/// What happens to people when this connection is gone. The last one cannot go while the team
/// allows only company login, because that would lock its people out.
async fn without(tx: &WriteTx, row: &sso_connections::Model) -> Result<Vec<String>> {
    let team = teams::Entity::find_by_id(&row.team_id).one(&**tx).await?;
    let others = sso_connections::Entity::find()
        .filter(sso_connections::Column::TeamId.eq(&row.team_id))
        .filter(sso_connections::Column::Enabled.eq(true))
        .filter(sso_connections::Column::Id.ne(&row.id))
        .count(&**tx)
        .await?;
    if others == 0 && team.is_some_and(|team| team.require_sso) {
        return Err(Error::conflict(
            "This team allows only company login, and this is its last one. Allow other ways to \
             sign in first.",
        ));
    }
    Ok(vec!["Nobody can sign in with it any more.".to_owned()])
}

/// In small letters, without an `@` in front, and each one once.
pub fn clean_domains(domains: &[String]) -> Result<Vec<String>> {
    let mut clean = Vec::new();
    for domain in domains {
        let domain = domain.trim().trim_start_matches('@').to_ascii_lowercase();
        let label = |part: &str| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        if domain.len() > 253 || !domain.contains('.') || !domain.split('.').all(label) {
            let message = "Each domain must be the part of an email after the @, such as acme.com.";
            return Err(Error::invalid("domains", message));
        }
        if !clean.contains(&domain) {
            clean.push(domain);
        }
    }
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_are_cleaned() {
        let clean = |domains: &[&str]| {
            clean_domains(&domains.iter().map(|domain| domain.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(clean(&[" @Acme.COM ", "acme.com", "a.b.io"]).unwrap(), ["acme.com", "a.b.io"]);
        for bad in ["", "acme", "a@acme.com", "*.acme.com", "acme..com", ".com", "-a.com", "a b.c"]
        {
            assert_eq!(clean(&[bad]).unwrap_err().code(), "invalid", "{bad}");
        }
    }
}
