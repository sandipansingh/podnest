//! Who is in a team, with which role, and where.

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{api_keys, invites, members, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{check_place, given, keeps_an_owner, roles, undo_with};
use crate::{
    Action, Change, Cx, ROLE_OWNER, Ref, Risk, Target, Undo,
    areas::two_factor::team::before_joining, register_action,
};

/// One role of one person. There can be several in a team, each for another place.
#[derive(Clone, Serialize, Deserialize)]
pub struct Membership {
    pub id: String,
    pub team_id: String,
    pub user_id: String,
    pub role_id: String,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    /// Empty means every environment.
    pub environment_id: Option<String>,
}

impl Membership {
    pub fn new(
        team_id: impl Into<String>,
        user_id: impl Into<String>,
        role_id: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id("mbr"),
            team_id: team_id.into(),
            user_id: user_id.into(),
            role_id: role_id.into(),
            project_id: None,
            environment_id: None,
        }
    }

    pub(super) fn target(&self) -> Target {
        Target {
            team_id: self.team_id.clone(),
            project_id: self.project_id.clone(),
            environment_id: self.environment_id.clone(),
            kind: "member",
            id: Some(self.id.clone()),
        }
    }

    /// Whether this is one of the roles that `keeps_an_owner` counts.
    fn owns_the_team(&self) -> bool {
        self.role_id == ROLE_OWNER && self.project_id.is_none() && self.environment_id.is_none()
    }

    /// Everything the role can do, in its place.
    async fn grants(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        roles::grants(tx, &self.team_id, &self.role_id, &self.target()).await
    }

    /// The place must exist, and nobody can have two roles in the same one.
    pub(super) async fn check(&self, tx: &WriteTx) -> Result<()> {
        let (project_id, environment_id) =
            (self.project_id.as_deref(), self.environment_id.as_deref());
        check_place(tx, &self.team_id, project_id, environment_id).await?;
        let others = members::Entity::find()
            .filter(members::Column::TeamId.eq(&*self.team_id))
            .filter(members::Column::UserId.eq(&*self.user_id))
            .filter(members::Column::Id.ne(&*self.id))
            .all(&**tx)
            .await?;
        let same = |other: &members::Model| {
            other.project_id == self.project_id && other.environment_id == self.environment_id
        };
        if others.iter().any(same) {
            let message = "This person already has a role here. Change that one instead.";
            return Err(Error::conflict(message));
        }
        Ok(())
    }

    async fn describe(&self, tx: &WriteTx) -> Result<Value> {
        let person = users::Entity::find_by_id(&self.user_id).one(&**tx).await?;
        let person = person.ok_or_else(|| Error::not_found("person"))?;
        let role = roles::find(tx, &self.team_id, &self.role_id).await?;
        Ok(json!({
            "email": person.email,
            "role": role.name,
            "role_id": role.id,
            "project_id": self.project_id,
            "environment_id": self.environment_id,
        }))
    }
}

impl From<members::Model> for Membership {
    fn from(row: members::Model) -> Self {
        Self {
            id: row.id,
            team_id: row.team_id,
            user_id: row.user_id,
            role_id: row.role_id,
            project_id: row.project_id,
            environment_id: row.environment_id,
        }
    }
}

/// Saves a membership. For someone new in the team, keys from an earlier time there are deleted,
/// so they never start to work again.
pub(super) async fn join(tx: &WriteTx, new: &Membership) -> Result<()> {
    delete_keys_of_strangers(tx, &new.team_id, &new.user_id).await?;
    before_joining(tx, &new.team_id, &new.user_id).await?;
    members::Entity::insert(members::ActiveModel {
        id: Set(new.id.clone()),
        team_id: Set(new.team_id.clone()),
        user_id: Set(new.user_id.clone()),
        role_id: Set(new.role_id.clone()),
        project_id: Set(new.project_id.clone()),
        environment_id: Set(new.environment_id.clone()),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

async fn is_in_team(tx: &WriteTx, team_id: &str, user_id: &str) -> Result<bool> {
    let roles = members::Entity::find()
        .filter(members::Column::TeamId.eq(team_id))
        .filter(members::Column::UserId.eq(user_id));
    Ok(roles.count(&**tx).await? > 0)
}

/// Deletes the keys that someone without a role in the team still has there.
async fn delete_keys_of_strangers(tx: &WriteTx, team_id: &str, user_id: &str) -> Result<()> {
    if !is_in_team(tx, team_id, user_id).await? {
        api_keys::Entity::delete_many()
            .filter(api_keys::Column::TeamId.eq(team_id))
            .filter(api_keys::Column::UserId.eq(user_id))
            .exec(&**tx)
            .await?;
    }
    Ok(())
}

/// Deletes the open invites of someone who has no role in the team any more, so that they cannot
/// come back with one.
async fn delete_invites_of_strangers(tx: &WriteTx, team_id: &str, user_id: &str) -> Result<()> {
    if is_in_team(tx, team_id, user_id).await? {
        return Ok(());
    }
    let person = users::Entity::find_by_id(user_id).one(&**tx).await?;
    let person = person.ok_or_else(|| Error::not_found("person"))?;
    invites::Entity::delete_many()
        .filter(invites::Column::TeamId.eq(team_id))
        .filter(invites::Column::Email.eq(person.email))
        .filter(invites::Column::UsedAt.is_null())
        .exec(&**tx)
        .await?;
    Ok(())
}

async fn find(tx: &WriteTx, id: &str) -> Result<Membership> {
    let row = members::Entity::find_by_id(id).one(&**tx).await?;
    row.map(Into::into).ok_or_else(|| Error::not_found("member"))
}

/// Gives someone who is in the team another role in it, for another project. New people get an
/// invite instead, so that nobody is added without knowing.
#[derive(Serialize, Deserialize)]
pub struct AddMember(pub Membership);

register_action!(AddMember);

#[async_trait]
impl Action for AddMember {
    const NAME: &'static str = "members.add";
    const PERMISSION: &'static str = "members.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(self.0.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.0.grants(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if !is_in_team(tx, &self.0.team_id, &self.0.user_id).await? {
            return Err(Error::conflict("This person is not in the team. Invite them instead."));
        }
        self.0.check(tx).await?;
        Ok(Change { after: self.0.describe(tx).await?, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        add(tx, &self.0).await
    }
}

async fn add(tx: &WriteTx, new: &Membership) -> Result<(Ref, Undo)> {
    join(tx, new).await?;
    let undo = Undo::Run {
        action: RemoveMember::NAME,
        args: json!({ "id": new.id }),
        expects: new.describe(tx).await?,
    };
    Ok((Ref { id: new.id.clone() }, undo))
}

/// Takes back a removal. No route makes it.
#[derive(Serialize, Deserialize)]
struct RestoreMember(Membership);

register_action!(RestoreMember);

#[async_trait]
impl Action for RestoreMember {
    const NAME: &'static str = "members.restore";
    const PERMISSION: &'static str = "members.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(self.0.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.0.grants(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.0.check(tx).await?;
        Ok(Change { after: self.0.describe(tx).await?, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        add(tx, &self.0).await
    }
}

/// Changes someone's role, or where it counts.
#[derive(Serialize, Deserialize)]
pub struct ChangeMember {
    pub id: String,
    pub role_id: Option<String>,
    /// `Some(None)` means the whole team. Another project also takes the environment away, unless
    /// a new one is given.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub project_id: Option<Option<String>>,
    /// `Some(None)` means every environment.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub environment_id: Option<Option<String>>,
}

impl ChangeMember {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), role_id: None, project_id: None, environment_id: None }
    }

    fn changed(&self, old: &Membership) -> Membership {
        let mut new = old.clone();
        if let Some(role_id) = &self.role_id {
            new.role_id = role_id.clone();
        }
        if let Some(project_id) = &self.project_id {
            new.project_id = project_id.clone();
            new.environment_id = None;
        }
        if let Some(environment_id) = &self.environment_id {
            new.environment_id = environment_id.clone();
        }
        new
    }
}

register_action!(ChangeMember);

#[async_trait]
impl Action for ChangeMember {
    const NAME: &'static str = "members.change";
    const PERMISSION: &'static str = "members.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let old = find(tx, &self.id).await?;
        let new = self.changed(&old);
        // The old role too, so that nobody takes power away from someone who has more.
        let mut needs = old.grants(tx).await?;
        needs.push((Self::PERMISSION.to_owned(), new.target()));
        needs.extend(new.grants(tx).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let old = find(tx, &self.id).await?;
        let new = self.changed(&old);
        new.check(tx).await?;
        Ok(Change {
            before: old.describe(tx).await?,
            after: new.describe(tx).await?,
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = members::Entity::find_by_id(&self.id).one(&**tx).await?;
        let row = row.ok_or_else(|| Error::not_found("member"))?;
        let old = Membership::from(row.clone());
        let new = self.changed(&old);
        let mut row = row.into_active_model();
        row.role_id = Set(new.role_id.clone());
        row.project_id = Set(new.project_id.clone());
        row.environment_id = Set(new.environment_id.clone());
        row.update(&**tx).await?;
        if old.owns_the_team() {
            keeps_an_owner(tx, &new.team_id).await?;
        }
        let back = Self {
            id: old.id,
            role_id: Some(old.role_id),
            project_id: Some(old.project_id),
            environment_id: Some(old.environment_id),
        };
        let undo = undo_with(Self::NAME, &back, new.describe(tx).await?)?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Takes one role away. With the last one the person leaves the team, and their keys
/// and open invites end.
#[derive(Serialize, Deserialize)]
pub struct RemoveMember {
    id: String,
}

impl RemoveMember {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }
}

register_action!(RemoveMember);

#[async_trait]
impl Action for RemoveMember {
    const NAME: &'static str = "members.remove";
    const PERMISSION: &'static str = "members.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        find(tx, &self.id).await?.grants(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = find(tx, &self.id).await?.describe(tx).await?;
        let member = find(tx, &self.id).await?;
        let keys = api_keys::Entity::find()
            .filter(api_keys::Column::TeamId.eq(&*member.team_id))
            .filter(api_keys::Column::UserId.eq(&*member.user_id))
            .all(&**tx)
            .await?;
        let names: Vec<_> = keys.into_iter().map(|key| key.name).collect();
        let keys = match names.is_empty() {
            true => "They have no API keys of this team. Keys of the team itself stay.".to_owned(),
            false => format!(
                "With their last role here, their API keys of this team are deleted, and what uses \
                 them stops: {}. Keys of the team itself stay.",
                names.join(", ")
            ),
        };
        // An invite does not save who sent it, so a person has to look.
        let warnings = vec![
            keys,
            "Invites that they sent to others still work. Check the open invites.".to_owned(),
        ];
        Ok(Change { before, after: Value::Null, warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = find(tx, &self.id).await?;
        members::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        if old.owns_the_team() {
            keeps_an_owner(tx, &old.team_id).await?;
        }
        delete_keys_of_strangers(tx, &old.team_id, &old.user_id).await?;
        delete_invites_of_strangers(tx, &old.team_id, &old.user_id).await?;
        let undo = undo_with(RestoreMember::NAME, &RestoreMember(old), Value::Null)?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
