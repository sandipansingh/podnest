use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{scim_users, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    ScimRef, has_owner_role, join_team, known_elsewhere, leave_team, memberships, role_from_groups,
    sent_by_the_company, target, text_or_none,
};
use crate::{Action, Change, Cx, Risk, Target, Undo, register_action};

/// What the company sent about a person. What is missing stays as it is, and an empty text takes
/// a value away. The email must already be checked and in lower case.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PersonEdit {
    pub user_name: Option<String>,
    pub email: Option<String>,
    pub external_id: Option<String>,
    pub display_name: Option<String>,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub active: Option<bool>,
}

impl PersonEdit {
    fn apply_to(&self, person: &mut scim_users::Model) -> Result<()> {
        if let Some(user_name) = &self.user_name {
            person.user_name = text_or_none(&user_name.to_lowercase())
                .ok_or_else(|| Error::invalid("userName", "The userName is empty."))?;
        }
        if let Some(email) = &self.email {
            person.email = email.clone();
        }
        for (new, old) in [
            (&self.external_id, &mut person.external_id),
            (&self.display_name, &mut person.display_name),
            (&self.given_name, &mut person.given_name),
            (&self.family_name, &mut person.family_name),
        ] {
            if let Some(new) = new {
                *old = text_or_none(new);
            }
        }
        // The names are shown to people, so they follow the same rules as every other name.
        for name in [&person.user_name, &full_name(person)] {
            clean_name(name)?;
        }
        Ok(())
    }
}

fn full_name(person: &scim_users::Model) -> String {
    let parts = [&person.given_name, &person.family_name];
    let parts: Vec<&str> = parts.into_iter().flatten().map(String::as_str).collect();
    match &person.display_name {
        Some(name) => name.clone(),
        None if parts.is_empty() => person.email.clone(),
        None => parts.join(" "),
    }
}

fn describe(person: &scim_users::Model, active: bool) -> Value {
    json!({
        "user_name": person.user_name,
        "email": person.email,
        "external_id": person.external_id,
        "display_name": person.display_name,
        "given_name": person.given_name,
        "family_name": person.family_name,
        "active": active,
    })
}

pub(super) async fn find(tx: &WriteTx, team_id: &str, id: &str) -> Result<scim_users::Model> {
    let person = scim_users::Entity::find_by_id(id)
        .filter(scim_users::Column::TeamId.eq(team_id))
        .one(&**tx)
        .await?;
    person.ok_or_else(|| Error::not_found("user"))
}

async fn check_name_is_free(tx: &WriteTx, person: &scim_users::Model) -> Result<()> {
    let same = scim_users::Entity::find()
        .filter(scim_users::Column::TeamId.eq(person.team_id.as_str()))
        .filter(scim_users::Column::UserName.eq(person.user_name.as_str()))
        .filter(scim_users::Column::Id.ne(person.id.as_str()))
        .one(&**tx)
        .await?;
    match same {
        Some(_) => Err(Error::conflict("Someone with this userName is already here.")),
        None => Ok(()),
    }
}

async fn account_of(tx: &WriteTx, email: &str) -> Result<Option<users::Model>> {
    Ok(users::Entity::find().filter(users::Column::Email.eq(email)).one(&**tx).await?)
}

/// Creates an account, or connects one that is in the team already.
#[derive(Clone, Serialize, Deserialize)]
pub struct CreateScimUser {
    pub id: String,
    user_id: String,
    pub team_id: String,
    pub person: PersonEdit,
}

impl CreateScimUser {
    pub fn new(team_id: impl Into<String>, person: PersonEdit) -> Self {
        Self { id: new_id("scu"), user_id: new_id("usr"), team_id: team_id.into(), person }
    }

    async fn plan(&self, tx: &WriteTx) -> Result<scim_users::Model> {
        let mut person = scim_users::Model {
            id: self.id.clone(),
            team_id: self.team_id.clone(),
            user_id: self.user_id.clone(),
            user_name: String::new(),
            email: String::new(),
            external_id: None,
            display_name: None,
            given_name: None,
            family_name: None,
            created_account: true,
        };
        if self.person.user_name.is_none() {
            return Err(Error::invalid("userName", "The userName is missing."));
        }
        if self.person.email.is_none() {
            return Err(Error::invalid("emails", "This person has no email address."));
        }
        self.person.apply_to(&mut person)?;
        check_name_is_free(tx, &person).await?;
        if let Some(account) = account_of(tx, &person.email).await? {
            let sent = scim_users::Entity::find()
                .filter(scim_users::Column::TeamId.eq(self.team_id.as_str()))
                .filter(scim_users::Column::UserId.eq(account.id.as_str()))
                .one(&**tx)
                .await?;
            if sent.is_some() {
                return Err(Error::conflict("Someone with this email is already here."));
            }
            // An email does not prove whose account it is. Whoever can invite could have made one
            // with this email and a password of their own, so only the team's own people count.
            if memberships(tx, &self.team_id, &account.id).await?.is_empty() {
                return Err(Error::conflict(
                    "This person already has an account here. Invite them to the team first.",
                ));
            }
            person.user_id = account.id;
            person.created_account = false;
        }
        Ok(person)
    }
}

register_action!(CreateScimUser);

#[async_trait]
impl Action for CreateScimUser {
    const NAME: &'static str = "scim.create_user";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = ScimRef;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.team_id, "user", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let person = self.plan(tx).await?;
        let after = describe(&person, self.person.active.unwrap_or(true));
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(ScimRef, Undo)> {
        let person = self.plan(tx).await?;
        if person.created_account {
            users::Entity::insert(users::ActiveModel {
                id: Set(person.user_id.clone()),
                email: Set(person.email.clone()),
                name: Set(full_name(&person)),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        scim_users::Entity::insert(person.clone().into_active_model())
            .exec_without_returning(&**tx)
            .await?;
        if self.person.active.unwrap_or(true) {
            join_team(tx, &self.team_id, &person.user_id, None).await?;
        } else if !person.created_account {
            leave_team(tx, &person).await?;
        }
        Ok((ScimRef { id: person.id }, sent_by_the_company()))
    }
}

/// Changes a person, and switches them off or on again.
#[derive(Clone, Serialize, Deserialize)]
pub struct UpdateScimUser {
    pub id: String,
    pub team_id: String,
    pub person: PersonEdit,
}

struct Update {
    old: scim_users::Model,
    new: scim_users::Model,
    was_active: bool,
    active: bool,
    /// The account, if it changes with the person.
    account: Option<users::Model>,
}

impl UpdateScimUser {
    async fn plan(&self, tx: &WriteTx) -> Result<Update> {
        let old = find(tx, &self.team_id, &self.id).await?;
        let mut new = old.clone();
        self.person.apply_to(&mut new)?;
        check_name_is_free(tx, &new).await?;
        let rows = memberships(tx, &self.team_id, &old.user_id).await?;
        let was_active = !rows.is_empty();

        let mut account = None;
        let changed = (&old.email, full_name(&old)) != (&new.email, full_name(&new));
        // An Owner's account stays as it is. Otherwise a stolen token could change its email, and
        // lead to an Owner by the next sign-in with that email.
        let ours = old.created_account
            && !has_owner_role(tx, &rows).await?
            && !known_elsewhere(tx, &self.team_id, &old.user_id).await?;
        if changed && ours {
            let taken = account_of(tx, &new.email).await?;
            if taken.is_some_and(|taken| taken.id != old.user_id) {
                return Err(Error::conflict("Someone else has this email already."));
            }
            account = users::Entity::find_by_id(&old.user_id).one(&**tx).await?;
        }
        let active = self.person.active.unwrap_or(was_active);
        Ok(Update { old, new, was_active, active, account })
    }
}

register_action!(UpdateScimUser);

#[async_trait]
impl Action for UpdateScimUser {
    const NAME: &'static str = "scim.update_user";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = ScimRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.team_id, &self.id).await?;
        Ok(target(&self.team_id, "user", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let Update { old, new, was_active, active, .. } = self.plan(tx).await?;
        Ok(Change {
            before: describe(&old, was_active),
            after: describe(&new, active),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(ScimRef, Undo)> {
        let Update { new, was_active, active, account, .. } = self.plan(tx).await?;
        if let Some(account) = account {
            let mut account = account.into_active_model();
            account.email = Set(new.email.clone());
            account.name = Set(full_name(&new));
            account.update(&**tx).await?;
        }
        new.clone().into_active_model().reset_all().update(&**tx).await?;
        if active && !was_active {
            let role = role_from_groups(tx, &new.id).await?;
            join_team(tx, &self.team_id, &new.user_id, role.as_deref()).await?;
        } else if was_active && !active {
            leave_team(tx, &new).await?;
        }
        Ok((ScimRef { id: new.id }, sent_by_the_company()))
    }
}

/// Takes a person out of the team. The account goes too if SCIM made it and no other team has it.
#[derive(Clone, Serialize, Deserialize)]
pub struct DeleteScimUser {
    pub id: String,
    pub team_id: String,
}

register_action!(DeleteScimUser);

#[async_trait]
impl Action for DeleteScimUser {
    const NAME: &'static str = "scim.delete_user";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = ScimRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.team_id, &self.id).await?;
        Ok(target(&self.team_id, "user", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let person = find(tx, &self.team_id, &self.id).await?;
        let active = !memberships(tx, &self.team_id, &person.user_id).await?.is_empty();
        Ok(Change { before: describe(&person, active), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(ScimRef, Undo)> {
        let person = find(tx, &self.team_id, &self.id).await?;
        leave_team(tx, &person).await?;
        scim_users::Entity::delete_by_id(&person.id).exec(&**tx).await?;
        if person.created_account && !known_elsewhere(tx, &self.team_id, &person.user_id).await? {
            users::Entity::delete_by_id(&person.user_id).exec(&**tx).await?;
        }
        Ok((ScimRef { id: person.id }, sent_by_the_company()))
    }
}
