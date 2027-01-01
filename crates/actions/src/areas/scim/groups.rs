use std::collections::BTreeSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{roles, scim_group_members, scim_groups, scim_users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QuerySelect,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    ScimRef, is_like_owner, needs_of, refresh_role, sent_by_the_company, target, text_or_none,
};
use crate::{Action, Change, Cx, GIVE_ACCESS, Risk, Target, Undo, register_action};

/// SQLite and PostgreSQL both limit how many values one statement can have.
const AT_ONCE: usize = 500;

/// What the company sent about a group. What is missing stays as it is, and an empty text takes
/// a value away.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GroupEdit {
    pub name: Option<String>,
    pub external_id: Option<String>,
    /// Done one after the other.
    pub members: Vec<MembersEdit>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum MembersEdit {
    Set(Vec<String>),
    Add(Vec<String>),
    Remove(Vec<String>),
}

struct Update {
    old: scim_groups::Model,
    new: scim_groups::Model,
    count: usize,
    added: Vec<String>,
    removed: Vec<String>,
}

impl Update {
    async fn new(tx: &WriteTx, old: scim_groups::Model, edit: &GroupEdit) -> Result<Self> {
        let mut new = old.clone();
        if let Some(name) = &edit.name {
            new.name = clean_name(name)?;
        }
        if let Some(external_id) = &edit.external_id {
            new.external_id = text_or_none(external_id);
        }
        let same = scim_groups::Entity::find()
            .filter(scim_groups::Column::TeamId.eq(new.team_id.as_str()))
            .filter(scim_groups::Column::Name.eq(new.name.as_str()))
            .filter(scim_groups::Column::Id.ne(new.id.as_str()))
            .one(&**tx)
            .await?;
        if same.is_some() {
            return Err(Error::conflict("A group with this name is already here."));
        }

        let before = member_ids(tx, &old.id).await?;
        let mut after = before.clone();
        for change in &edit.members {
            match change {
                MembersEdit::Set(ids) => after = ids.iter().cloned().collect(),
                MembersEdit::Add(ids) => after.extend(ids.iter().cloned()),
                MembersEdit::Remove(ids) => ids.iter().for_each(|id| {
                    after.remove(id);
                }),
            }
        }
        let added: Vec<_> = after.difference(&before).cloned().collect();
        let removed: Vec<_> = before.difference(&after).cloned().collect();
        let mut known = 0;
        for ids in added.chunks(AT_ONCE) {
            let found: Vec<String> = scim_users::Entity::find()
                .select_only()
                .column(scim_users::Column::Id)
                .filter(scim_users::Column::TeamId.eq(new.team_id.as_str()))
                .filter(scim_users::Column::Id.is_in(ids))
                .into_tuple()
                .all(&**tx)
                .await?;
            known += found.len();
        }
        if known < added.len() {
            return Err(Error::invalid("members", "One of these people was not found."));
        }
        Ok(Self { old, new, count: before.len(), added, removed })
    }

    fn change(&self) -> Change {
        let mut after = describe(&self.new, self.count + self.added.len() - self.removed.len());
        for (name, ids) in [("added", &self.added), ("removed", &self.removed)] {
            if !ids.is_empty() {
                after[name] = json!(ids);
            }
        }
        Change { before: describe(&self.old, self.count), after, warnings: Vec::new() }
    }

    async fn save_members(&self, tx: &WriteTx) -> Result<()> {
        for ids in self.removed.chunks(AT_ONCE) {
            scim_group_members::Entity::delete_many()
                .filter(scim_group_members::Column::GroupId.eq(self.new.id.as_str()))
                .filter(scim_group_members::Column::ScimUserId.is_in(ids))
                .exec(&**tx)
                .await?;
        }
        for ids in self.added.chunks(AT_ONCE) {
            let rows = ids.iter().map(|id| scim_group_members::ActiveModel {
                id: Set(new_id("sgm")),
                group_id: Set(self.new.id.clone()),
                scim_user_id: Set(id.clone()),
            });
            scim_group_members::Entity::insert_many(rows).exec_without_returning(&**tx).await?;
        }
        if self.new.role_id.is_some() {
            for id in self.added.iter().chain(&self.removed) {
                refresh_role(tx, &self.new.team_id, id).await?;
            }
        }
        Ok(())
    }
}

fn describe(group: &scim_groups::Model, people: usize) -> Value {
    json!({ "name": group.name, "external_id": group.external_id, "people": people })
}

async fn member_ids(tx: &WriteTx, group_id: &str) -> Result<BTreeSet<String>> {
    let ids: Vec<String> = scim_group_members::Entity::find()
        .select_only()
        .column(scim_group_members::Column::ScimUserId)
        .filter(scim_group_members::Column::GroupId.eq(group_id))
        .into_tuple()
        .all(&**tx)
        .await?;
    Ok(ids.into_iter().collect())
}

async fn find(tx: &WriteTx, team_id: &str, id: &str) -> Result<scim_groups::Model> {
    let group = scim_groups::Entity::find_by_id(id)
        .filter(scim_groups::Column::TeamId.eq(team_id))
        .one(&**tx)
        .await?;
    group.ok_or_else(|| Error::not_found("group"))
}

/// A new group gives no role until an Owner picks one with [`SetScimGroupRole`].
#[derive(Clone, Serialize, Deserialize)]
pub struct CreateScimGroup {
    pub id: String,
    pub team_id: String,
    pub group: GroupEdit,
}

impl CreateScimGroup {
    pub fn new(team_id: impl Into<String>, group: GroupEdit) -> Self {
        Self { id: new_id("scg"), team_id: team_id.into(), group }
    }

    async fn plan(&self, tx: &WriteTx) -> Result<Update> {
        if self.group.name.is_none() {
            return Err(Error::invalid("displayName", "The displayName is missing."));
        }
        let empty = scim_groups::Model {
            id: self.id.clone(),
            team_id: self.team_id.clone(),
            name: String::new(),
            external_id: None,
            role_id: None,
        };
        Update::new(tx, empty, &self.group).await
    }
}

register_action!(CreateScimGroup);

#[async_trait]
impl Action for CreateScimGroup {
    const NAME: &'static str = "scim.create_group";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = ScimRef;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.team_id, "group", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        Ok(Change { before: Value::Null, ..self.plan(tx).await?.change() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(ScimRef, Undo)> {
        let update = self.plan(tx).await?;
        scim_groups::Entity::insert(update.new.clone().into_active_model())
            .exec_without_returning(&**tx)
            .await?;
        update.save_members(tx).await?;
        Ok((ScimRef { id: self.id.clone() }, sent_by_the_company()))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct UpdateScimGroup {
    pub id: String,
    pub team_id: String,
    pub group: GroupEdit,
}

impl UpdateScimGroup {
    async fn plan(&self, tx: &WriteTx) -> Result<Update> {
        Update::new(tx, find(tx, &self.team_id, &self.id).await?, &self.group).await
    }
}

register_action!(UpdateScimGroup);

#[async_trait]
impl Action for UpdateScimGroup {
    const NAME: &'static str = "scim.update_group";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = ScimRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.team_id, &self.id).await?;
        Ok(target(&self.team_id, "group", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        Ok(self.plan(tx).await?.change())
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(ScimRef, Undo)> {
        let update = self.plan(tx).await?;
        update.new.clone().into_active_model().reset_all().update(&**tx).await?;
        update.save_members(tx).await?;
        Ok((ScimRef { id: self.id.clone() }, sent_by_the_company()))
    }
}

/// The people stay, without the role that the group gave them.
#[derive(Clone, Serialize, Deserialize)]
pub struct DeleteScimGroup {
    pub id: String,
    pub team_id: String,
}

register_action!(DeleteScimGroup);

#[async_trait]
impl Action for DeleteScimGroup {
    const NAME: &'static str = "scim.delete_group";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = ScimRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.team_id, &self.id).await?;
        Ok(target(&self.team_id, "group", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let group = find(tx, &self.team_id, &self.id).await?;
        let people = member_ids(tx, &self.id).await?.len();
        Ok(Change { before: describe(&group, people), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(ScimRef, Undo)> {
        let group = find(tx, &self.team_id, &self.id).await?;
        let people = member_ids(tx, &self.id).await?;
        scim_groups::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        if group.role_id.is_some() {
            for id in &people {
                refresh_role(tx, &self.team_id, id).await?;
            }
        }
        Ok((ScimRef { id: self.id.clone() }, sent_by_the_company()))
    }
}

/// Picks the role that the people of a group get in the whole team, or none.
#[derive(Serialize, Deserialize)]
pub struct SetScimGroupRole {
    pub id: String,
    pub role_id: Option<String>,
}

impl SetScimGroupRole {
    async fn group(&self, tx: &WriteTx) -> Result<scim_groups::Model> {
        let group = scim_groups::Entity::find_by_id(&self.id).one(&**tx).await?;
        group.ok_or_else(|| Error::not_found("group"))
    }

    async fn role(&self, tx: &WriteTx, team_id: &str) -> Result<Option<roles::Model>> {
        let Some(id) = &self.role_id else { return Ok(None) };
        let role = roles::Entity::find_by_id(id).one(&**tx).await?;
        let role = role
            .filter(|role| role.team_id.as_deref().is_none_or(|id| id == team_id))
            .ok_or_else(|| Error::invalid("role_id", "This role was not found."))?;
        if is_like_owner(&role) {
            let message = "A group cannot make people Owners. Do that for each person.";
            return Err(Error::invalid("role_id", message));
        }
        Ok(Some(role))
    }
}

register_action!(SetScimGroupRole);

#[async_trait]
impl Action for SetScimGroupRole {
    const NAME: &'static str = "scim.set_group_role";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = ScimRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let group = self.group(tx).await?;
        Ok(target(&group.team_id, "group", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = self.target(tx).await?;
        let role = self.role(tx, &target.team_id).await?;
        let mut needs = needs_of(role.as_slice(), &target);
        needs.push((GIVE_ACCESS.to_owned(), target));
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let group = self.group(tx).await?;
        let role = self.role(tx, &group.team_id).await?;
        Ok(Change {
            before: json!({ "role_id": group.role_id }),
            after: json!({ "role_id": role.map(|role| role.id) }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(ScimRef, Undo)> {
        let group = self.group(tx).await?;
        self.role(tx, &group.team_id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "id": self.id, "role_id": group.role_id }),
            expects: json!({ "role_id": self.role_id }),
        };
        let team_id = group.team_id.clone();
        if group.role_id != self.role_id {
            let mut group = group.into_active_model();
            group.role_id = Set(self.role_id.clone());
            group.update(&**tx).await?;
            for id in member_ids(tx, &self.id).await? {
                refresh_role(tx, &team_id, &id).await?;
            }
        }
        Ok((ScimRef { id: self.id.clone() }, undo))
    }
}
