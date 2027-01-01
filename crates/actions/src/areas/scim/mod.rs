//! People, groups and tokens for SCIM, with which a company sends its people by itself.
//!
//! The people and groups actions run as Podnest itself, which may do everything. So each of them
//! names its team, and looks at nothing outside it.

mod groups;
mod people;
mod tokens;

use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{
        api_keys, invites, members, roles, scim_group_members, scim_groups, scim_users, sessions,
        users,
    },
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
    },
    values::Json,
};
use serde::Serialize;

pub use groups::{
    CreateScimGroup, DeleteScimGroup, GroupEdit, MembersEdit, SetScimGroupRole, UpdateScimGroup,
};
pub use people::{CreateScimUser, DeleteScimUser, PersonEdit, UpdateScimUser};
pub use tokens::{CreateScimToken, DeleteScimToken, MadeToken};

use crate::{
    ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER, Target, Undo, areas::two_factor::team::before_joining,
};

#[derive(Debug, Serialize)]
pub struct ScimRef {
    pub id: String,
}

fn target(team_id: &str, kind: &'static str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind,
        id: Some(id.to_owned()),
    }
}

/// The company decides about its people, and would send the same change again.
fn sent_by_the_company() -> Undo {
    let reason = "The company's login provider sent this change. Change it there.";
    Undo::Impossible { reason: reason.to_owned() }
}

/// An empty text takes the value away.
fn text_or_none(text: &str) -> Option<String> {
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

async fn memberships(tx: &WriteTx, team_id: &str, user_id: &str) -> Result<Vec<members::Model>> {
    let rows = members::Entity::find()
        .filter(members::Column::TeamId.eq(team_id))
        .filter(members::Column::UserId.eq(user_id));
    Ok(rows.all(&**tx).await?)
}

fn is_whole_team(row: &members::Model) -> bool {
    row.project_id.is_none() && row.environment_id.is_none()
}

/// Whether another team has this person too. Then the account is not this team's to change.
async fn known_elsewhere(tx: &WriteTx, team_id: &str, user_id: &str) -> Result<bool> {
    let member = members::Entity::find()
        .filter(members::Column::TeamId.ne(team_id))
        .filter(members::Column::UserId.eq(user_id))
        .count(&**tx)
        .await?;
    let sent = scim_users::Entity::find()
        .filter(scim_users::Column::TeamId.ne(team_id))
        .filter(scim_users::Column::UserId.eq(user_id))
        .count(&**tx)
        .await?;
    Ok(member + sent > 0)
}

/// Puts someone into the team. With a role, they get that one for the whole team. Without, they
/// keep what they have. Owners stay Owners, because only an Owner decides about those.
async fn join_team(
    tx: &WriteTx,
    team_id: &str,
    user_id: &str,
    role_id: Option<&str>,
) -> Result<()> {
    let rows = memberships(tx, team_id, user_id).await?;
    if role_id.is_none() && !rows.is_empty() {
        return Ok(());
    }
    let role_id = role_id.unwrap_or(ROLE_MEMBER);
    let whole = rows.into_iter().find(is_whole_team);
    match whole {
        Some(row) if row.role_id == ROLE_OWNER || row.role_id == role_id => {}
        Some(row) => {
            let mut row = row.into_active_model();
            row.role_id = Set(role_id.to_owned());
            row.update(&**tx).await?;
        }
        None => {
            before_joining(tx, team_id, user_id).await?;
            members::Entity::insert(members::ActiveModel {
                id: Set(podnest_core::new_id("mbr")),
                team_id: Set(team_id.to_owned()),
                user_id: Set(user_id.to_owned()),
                role_id: Set(role_id.to_owned()),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
    }
    Ok(())
}

/// Refuses to let the last Owner go, because nobody could manage the team any more.
async fn check_not_last_owner(tx: &WriteTx, team_id: &str, user_id: &str) -> Result<()> {
    let active = users::Entity::find()
        .select_only()
        .column(users::Column::Id)
        .filter(users::Column::DisabledAt.is_null())
        .into_query();
    let owners: Vec<String> = members::Entity::find()
        .select_only()
        .column(members::Column::UserId)
        .filter(members::Column::TeamId.eq(team_id))
        .filter(members::Column::RoleId.eq(ROLE_OWNER))
        .filter(members::Column::ProjectId.is_null())
        .filter(members::Column::EnvironmentId.is_null())
        .filter(members::Column::EndsAt.is_null())
        .filter(members::Column::UserId.in_subquery(active))
        .into_tuple()
        .all(&**tx)
        .await?;
    if owners == [user_id] {
        let message = "This is the last Owner of the team. Make someone else an Owner first.";
        return Err(Error::invalid("active", message));
    }
    Ok(())
}

/// Takes away everything that lets someone into this team: roles, keys and open invites. Whoever
/// is in no other team is also signed out everywhere.
async fn leave_team(tx: &WriteTx, person: &scim_users::Model) -> Result<()> {
    let (team_id, user_id) = (person.team_id.as_str(), person.user_id.as_str());
    check_not_last_owner(tx, team_id, user_id).await?;
    members::Entity::delete_many()
        .filter(members::Column::TeamId.eq(team_id))
        .filter(members::Column::UserId.eq(user_id))
        .exec(&**tx)
        .await?;
    api_keys::Entity::delete_many()
        .filter(api_keys::Column::TeamId.eq(team_id))
        .filter(api_keys::Column::UserId.eq(user_id))
        .exec(&**tx)
        .await?;
    let account = users::Entity::find_by_id(user_id).one(&**tx).await?;
    let emails = [Some(person.email.clone()), account.map(|account| account.email)];
    invites::Entity::delete_many()
        .filter(invites::Column::TeamId.eq(team_id))
        .filter(invites::Column::Email.is_in(emails.into_iter().flatten()))
        .filter(invites::Column::UsedAt.is_null())
        .exec(&**tx)
        .await?;
    let left =
        members::Entity::find().filter(members::Column::UserId.eq(user_id)).count(&**tx).await?;
    if left == 0 {
        sessions::Entity::delete_many()
            .filter(sessions::Column::UserId.eq(user_id))
            .exec(&**tx)
            .await?;
    }
    Ok(())
}

/// Whether a role gives everything, like Owner. A group never gives such a role.
fn is_like_owner(role: &roles::Model) -> bool {
    let everything = |name: &str| matches!(name, "*" | "*.*");
    role.id == ROLE_OWNER || permissions(&role.permissions).iter().any(|name| everything(name))
}

async fn has_owner_role(tx: &WriteTx, rows: &[members::Model]) -> Result<bool> {
    let ids = rows.iter().map(|row| row.role_id.as_str());
    let roles = roles::Entity::find().filter(roles::Column::Id.is_in(ids)).all(&**tx).await?;
    Ok(roles.iter().any(is_like_owner))
}

fn permissions(list: &Json) -> Vec<String> {
    serde_json::from_value(list.0.clone()).unwrap_or_default()
}

/// For `Action::needs`: what someone must be allowed to do before they can give these roles.
fn needs_of(roles: &[roles::Model], target: &Target) -> Vec<(String, Target)> {
    let all = roles.iter().flat_map(|role| permissions(&role.permissions));
    all.map(|permission| (permission, target.clone())).collect()
}

/// The role that someone gets through their groups. Admin wins over a team's own roles, of which
/// the one of the oldest group counts, and these win over Member.
async fn role_from_groups(tx: &WriteTx, scim_user_id: &str) -> Result<Option<String>> {
    let joined = scim_group_members::Entity::find()
        .select_only()
        .column(scim_group_members::Column::GroupId)
        .filter(scim_group_members::Column::ScimUserId.eq(scim_user_id))
        .into_query();
    let given: Vec<String> = scim_groups::Entity::find()
        .select_only()
        .column(scim_groups::Column::RoleId)
        .filter(scim_groups::Column::Id.in_subquery(joined))
        .filter(scim_groups::Column::RoleId.is_not_null())
        .order_by_asc(scim_groups::Column::Id)
        .into_tuple()
        .all(&**tx)
        .await?;
    if given.is_empty() {
        return Ok(None);
    }
    let roles = roles::Entity::find().filter(roles::Column::Id.is_in(&given)).all(&**tx).await?;
    // The role may have become stronger since it was picked for the group.
    let allowed = |id: &String| roles.iter().any(|role| role.id == *id && !is_like_owner(role));
    let rank = |id: &String| match id.as_str() {
        ROLE_ADMIN => 0,
        ROLE_MEMBER => 2,
        _ => 1,
    };
    // Of equal ones, `min_by_key` takes the first.
    Ok(given.into_iter().filter(allowed).min_by_key(rank))
}

/// After a change to groups that give a role. Whoever gets none any more is a Member again, and
/// whoever may only see some projects gets nothing more.
async fn refresh_role(tx: &WriteTx, team_id: &str, scim_user_id: &str) -> Result<()> {
    let person = people::find(tx, team_id, scim_user_id).await?;
    let rows = memberships(tx, team_id, &person.user_id).await?;
    if rows.is_empty() {
        return Ok(()); // Switched off. They get their role when they come back.
    }
    let role = role_from_groups(tx, scim_user_id).await?;
    if role.is_none() && !rows.iter().any(is_whole_team) {
        return Ok(());
    }
    let role = role.as_deref().unwrap_or(ROLE_MEMBER);
    join_team(tx, team_id, &person.user_id, Some(role)).await
}

#[cfg(test)]
mod tests {
    use podnest_db::{
        entities::{linked_accounts, sessions, users},
        sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
        testing::both,
    };

    use super::join_team;
    use crate::{areas::two_factor::team::RequireTwoFactor, run, testing::Team};

    /// The company login of their other team asked for no two-factor code.
    #[tokio::test]
    async fn joining_a_team_that_requires_codes_ends_the_sessions_of_company_accounts() {
        both(|db| async move {
            let (cx, team) = Team::new(db.clone()).await;
            let bob = Team::add(&cx, "other").await.member;
            let tx = db.begin_write().await.unwrap();
            users::Entity::update_many()
                .col_expr(users::Column::TotpSealed, Expr::value("sealed"))
                .filter(users::Column::Id.is_in([&bob.id, &team.owner.id]))
                .exec(&*tx)
                .await
                .unwrap();
            linked_accounts::Entity::insert(linked_accounts::ActiveModel {
                id: Set("lnk_1".to_owned()),
                user_id: Set(bob.id.clone()),
                provider: Set("sso:sso_1".to_owned()),
                subject: Set("bob".to_owned()),
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            sessions::Entity::insert(sessions::ActiveModel {
                id: Set("ses_1".to_owned()),
                user_id: Set(bob.id.clone()),
                token_hash: Set("x".to_owned()),
                last_seen_at: Set(1),
                expires_at: Set(2),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            let on = RequireTwoFactor { team_id: team.id.clone(), required: true };
            run(&cx, &team.owner, on).await.unwrap();

            let tx = db.begin_write().await.unwrap();
            join_team(&tx, &team.id, &bob.id, None).await.unwrap();
            assert!(sessions::Entity::find().one(&*tx).await.unwrap().is_none());
        })
        .await;
    }
}
