//! A team's own roles. The built-in ones belong to every team and never change.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{invites, members, roles, scim_groups},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{team_target, undo_with};
use crate::{Action, Change, Cx, GIVE_ACCESS, Ref, Risk, Target, Undo, register_action};

const MOST_PERMISSIONS: usize = 200;

/// A role that can be used in this team.
pub(super) async fn find(tx: &WriteTx, team_id: &str, id: &str) -> Result<roles::Model> {
    let role = roles::Entity::find_by_id(id).one(&**tx).await?;
    role.filter(|role| role.team_id.as_deref().is_none_or(|team| team == team_id))
        .ok_or_else(|| Error::not_found("role"))
}

/// Everything a role can do at `target`, as `Action::needs` wants it.
pub(super) async fn grants(
    tx: &WriteTx,
    team_id: &str,
    role_id: &str,
    target: &Target,
) -> Result<Vec<(String, Target)>> {
    let role = find(tx, team_id, role_id).await?;
    Ok(needs(permissions(&role)?, target))
}

fn permissions(role: &roles::Model) -> Result<Vec<String>> {
    serde_json::from_value(role.permissions.0.clone()).internal()
}

fn needs(permissions: Vec<String>, target: &Target) -> Vec<(String, Target)> {
    permissions.into_iter().map(|permission| (permission, target.clone())).collect()
}

/// A role that the team made itself, with its team.
async fn find_own(tx: &WriteTx, id: &str) -> Result<(roles::Model, String)> {
    let role = roles::Entity::find_by_id(id).one(&**tx).await?;
    let role = role.ok_or_else(|| Error::not_found("role"))?;
    match role.team_id.clone() {
        Some(team_id) if !role.built_in => Ok((role, team_id)),
        _ => Err(Error::conflict("The built-in roles stay as they are. Make your own instead.")),
    }
}

/// Sorted, and each one once.
fn clean(permissions: &[String]) -> Result<Vec<String>> {
    let wrong = |message: String| Err(Error::invalid("permissions", message));
    if permissions.len() > MOST_PERMISSIONS {
        return wrong(format!("A role has at most {MOST_PERMISSIONS} permissions."));
    }
    let word = |word: &str| {
        word == "*" || !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase() || c == '_')
    };
    for permission in permissions {
        let fits = permission == "*"
            || permission
                .split_once('.')
                // Those starting with `me` are about a person's own account, and everyone has them.
                .is_some_and(|(thing, verb)| word(thing) && word(verb) && thing != "me");
        if !fits {
            return wrong("A permission looks like projects.read, projects.* or *.read.".into());
        }
    }
    let mut permissions = permissions.to_vec();
    permissions.sort();
    permissions.dedup();
    Ok(permissions)
}

async fn free_name(tx: &WriteTx, team_id: &str, id: &str, name: &str) -> Result<String> {
    let name = clean_name(name)?;
    let there = Condition::any()
        .add(roles::Column::TeamId.is_null())
        .add(roles::Column::TeamId.eq(team_id));
    let there = roles::Entity::find().filter(there).filter(roles::Column::Id.ne(id));
    let taken = |role: &roles::Model| role.name.to_lowercase() == name.to_lowercase();
    if there.all(&**tx).await?.iter().any(taken) {
        return Err(Error::conflict("There is already a role with this name."));
    }
    Ok(name)
}

fn describe(name: &str, permissions: &[String]) -> Value {
    json!({ "name": name, "permissions": permissions })
}

#[derive(Serialize, Deserialize)]
pub struct CreateRole {
    id: String,
    pub team_id: String,
    pub name: String,
    pub permissions: Vec<String>,
}

impl CreateRole {
    pub fn new(
        team_id: impl Into<String>,
        name: impl Into<String>,
        permissions: Vec<String>,
    ) -> Self {
        Self { id: new_id("role"), team_id: team_id.into(), name: name.into(), permissions }
    }
}

register_action!(CreateRole);

#[async_trait]
impl Action for CreateRole {
    const NAME: &'static str = "roles.create";
    const PERMISSION: &'static str = "roles.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(team_target(&self.team_id, "role", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(needs(clean(&self.permissions)?, &self.target(tx).await?))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let name = free_name(tx, &self.team_id, &self.id, &self.name).await?;
        let after = describe(&name, &clean(&self.permissions)?);
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let name = free_name(tx, &self.team_id, &self.id, &self.name).await?;
        let permissions = clean(&self.permissions)?;
        let undo = Undo::Run {
            action: DeleteRole::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&name, &permissions),
        };
        roles::Entity::insert(roles::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(Some(self.team_id.clone())),
            name: Set(name),
            permissions: Set(Json(json!(permissions))),
            built_in: Set(false),
        })
        .exec_without_returning(&**tx)
        .await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Changes a role for everyone who has it, at once.
#[derive(Serialize, Deserialize)]
pub struct ChangeRole {
    pub id: String,
    pub name: Option<String>,
    pub permissions: Option<Vec<String>>,
}

impl ChangeRole {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), name: None, permissions: None }
    }

    /// The new name and permissions.
    async fn changed(
        &self,
        tx: &WriteTx,
        role: &roles::Model,
        team_id: &str,
    ) -> Result<(String, Vec<String>)> {
        let name = match &self.name {
            Some(name) => free_name(tx, team_id, &self.id, name).await?,
            None => role.name.clone(),
        };
        let permissions = match &self.permissions {
            Some(permissions) => clean(permissions)?,
            None => permissions(role)?,
        };
        Ok((name, permissions))
    }
}

register_action!(ChangeRole);

#[async_trait]
impl Action for ChangeRole {
    const NAME: &'static str = "roles.change";
    const PERMISSION: &'static str = "roles.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(team_target(find_own(tx, &self.id).await?.1, "role", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let (role, team_id) = find_own(tx, &self.id).await?;
        let mut all = permissions(&role)?;
        all.extend(clean(self.permissions.as_deref().unwrap_or_default())?);
        // Everyone who has the role gets what is new in it.
        all.push(GIVE_ACCESS.to_owned());
        Ok(needs(all, &team_target(team_id, "role", &self.id)))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (role, team_id) = find_own(tx, &self.id).await?;
        let (name, new) = self.changed(tx, &role, &team_id).await?;
        let people = members::Entity::find()
            .filter(members::Column::RoleId.eq(&*self.id))
            .count(&**tx)
            .await?;
        let warnings = match people {
            0 => Vec::new(),
            1 => vec!["It changes at once for 1 member.".to_owned()],
            people => vec![format!("It changes at once for {people} members.")],
        };
        let before = describe(&role.name, &permissions(&role)?);
        Ok(Change { before, after: describe(&name, &new), warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (role, team_id) = find_own(tx, &self.id).await?;
        let (name, new) = self.changed(tx, &role, &team_id).await?;
        let back = Self {
            id: self.id.clone(),
            name: Some(role.name.clone()),
            permissions: Some(permissions(&role)?),
        };
        let undo = undo_with(Self::NAME, &back, describe(&name, &new))?;
        let mut row = role.into_active_model();
        row.name = Set(name);
        row.permissions = Set(Json(json!(new)));
        row.update(&**tx).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Deletes a role that nobody has.
#[derive(Serialize, Deserialize)]
pub struct DeleteRole {
    pub id: String,
}

register_action!(DeleteRole);

#[async_trait]
impl Action for DeleteRole {
    const NAME: &'static str = "roles.delete";
    const PERMISSION: &'static str = "roles.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(team_target(find_own(tx, &self.id).await?.1, "role", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (role, _) = find_own(tx, &self.id).await?;
        let people = members::Entity::find().filter(members::Column::RoleId.eq(&*self.id));
        if people.count(&**tx).await? > 0 {
            return Err(Error::conflict("Someone still has this role. Give them another first."));
        }
        let groups = scim_groups::Entity::find().filter(scim_groups::Column::RoleId.eq(&*self.id));
        if groups.count(&**tx).await? > 0 {
            let message = "A group of your company login gives this role. Change the group first.";
            return Err(Error::conflict(message));
        }
        let before = describe(&role.name, &permissions(&role)?);
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        // Not in the preview, which does not know the time. Expired ones go with the role.
        let open = invites::Entity::find()
            .filter(invites::Column::RoleId.eq(&*self.id))
            .filter(invites::Column::UsedAt.is_null())
            .filter(invites::Column::ExpiresAt.gt(cx.clock.now_ms()));
        if open.count(&**tx).await? > 0 {
            return Err(Error::conflict("An invite still uses this role. Take it back first."));
        }
        let (role, team_id) = find_own(tx, &self.id).await?;
        let back = CreateRole {
            id: role.id.clone(),
            team_id,
            name: role.name.clone(),
            permissions: permissions(&role)?,
        };
        roles::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        Ok((Ref { id: role.id }, undo_with(CreateRole::NAME, &back, Value::Null)?))
    }
}
