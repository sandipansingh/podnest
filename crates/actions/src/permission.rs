use podnest_core::Result;
use podnest_db::{
    Db,
    entities::{api_keys, members, roles, users},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde_json::json;

use crate::{Actor, ActorKind, Target};

pub const ROLE_OWNER: &str = "role_owner";
pub const ROLE_ADMIN: &str = "role_admin";
pub const ROLE_MEMBER: &str = "role_member";

/// ID, name and permissions. `projects.*` is every permission for projects, and `*.read` is
/// reading everything. Reading never includes secret values.
pub const BUILT_IN_ROLES: [(&str, &str, &[&str]); 3] = [
    (ROLE_OWNER, "Owner", &["*"]),
    (
        ROLE_ADMIN,
        "Admin",
        &[
            "*.read",
            "backups.*",
            "databases.*",
            "deploys.*",
            "domains.*",
            "env_vars.*",
            "environments.*",
            "invites.*",
            "members.*",
            "plans.approve",
            "projects.*",
            "services.*",
            "volumes.*",
        ],
    ),
    (ROLE_MEMBER, "Member", &["*.read", "deploys.create", "deploys.rollback", "services.restart"]),
];

/// Writes the built-in roles. `web` calls this on start, so an update can change them.
pub async fn seed(db: &Db) -> Result<()> {
    let tx = db.begin_write().await?;
    let rows = BUILT_IN_ROLES.map(|(id, name, permissions)| roles::ActiveModel {
        id: Set(id.to_owned()),
        team_id: Set(None),
        name: Set(name.to_owned()),
        permissions: Set(Json(json!(permissions))),
        built_in: Set(true),
    });
    roles::Entity::insert_many(rows)
        .on_conflict(
            OnConflict::column(roles::Column::Id)
                .update_columns([roles::Column::Name, roles::Column::Permissions])
                .to_owned(),
        )
        .exec_without_returning(&*tx)
        .await?;
    tx.commit().await
}

/// What an actor may do. Load it once for a request, and ask it as often as needed.
#[derive(Clone, Debug, Default)]
pub struct Access {
    everything: bool,
    roles: Vec<Grant>,
    /// A key narrows down what its owner may do.
    key: Option<Grant>,
}

#[derive(Clone, Debug)]
struct Grant {
    team_id: String,
    /// Empty means the whole team.
    project_id: Option<String>,
    /// Empty means every environment.
    environment_id: Option<String>,
    permissions: Vec<String>,
}

impl Access {
    pub async fn load(db: &impl ConnectionTrait, actor: &Actor, now_ms: i64) -> Result<Self> {
        let mut access = Self::default();
        let user_id = match actor.kind {
            ActorKind::System => return Ok(Self { everything: true, ..access }),
            ActorKind::Person => actor.id.clone(),
            ActorKind::ApiKey | ActorKind::Mcp => {
                let key = api_keys::Entity::find_by_id(&actor.id).one(db).await?;
                let Some(key) = key.filter(|key| key.expires_at.is_none_or(|end| end > now_ms))
                else {
                    return Ok(access);
                };
                access.key = Some(Grant {
                    team_id: key.team_id,
                    project_id: key.project_id,
                    environment_id: None,
                    permissions: list(&key.permissions),
                });
                key.user_id
            }
        };
        let user = users::Entity::find_by_id(&user_id).one(db).await?;
        if user.is_none_or(|user| user.disabled_at.is_some()) {
            return Ok(access);
        }
        let joined =
            members::Entity::find().filter(members::Column::UserId.eq(&user_id)).all(db).await?;
        let role_ids = joined.iter().map(|member| member.role_id.as_str());
        let roles = roles::Entity::find().filter(roles::Column::Id.is_in(role_ids)).all(db).await?;
        for member in joined {
            let role = roles.iter().find(|role| role.id == member.role_id);
            access.roles.push(Grant {
                team_id: member.team_id,
                project_id: member.project_id,
                environment_id: member.environment_id,
                permissions: role.map(|role| list(&role.permissions)).unwrap_or_default(),
            });
        }
        Ok(access)
    }

    /// Whether `permission`, such as `deploys.create`, is given for this target.
    pub fn allows(&self, permission: &str, target: &Target) -> bool {
        let gives = |grant: &Grant| grant.covers(target) && grant.has(permission);
        self.everything || self.roles.iter().any(gives) && self.key.as_ref().is_none_or(gives)
    }

    /// Whether the actor belongs to the team. Everyone else is told that nothing was found.
    pub fn sees_team(&self, team_id: &str) -> bool {
        let same = |grant: &Grant| grant.team_id == team_id;
        self.everything || self.roles.iter().any(same) && self.key.as_ref().is_none_or(same)
    }
}

impl Grant {
    fn covers(&self, target: &Target) -> bool {
        let within = |limit: &Option<String>, id: &Option<String>| limit.is_none() || limit == id;
        self.team_id == target.team_id
            && within(&self.project_id, &target.project_id)
            && within(&self.environment_id, &target.environment_id)
    }

    fn has(&self, permission: &str) -> bool {
        let (thing, verb) = permission.split_once('.').unwrap_or((permission, ""));
        self.permissions.iter().any(|given| match given.split_once('.') {
            None => given == "*",
            Some((t, v)) => (t == "*" || t == thing) && (v == "*" || v == verb),
        })
    }
}

fn list(permissions: &Json) -> Vec<String> {
    serde_json::from_value(permissions.0.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(id: &str) -> Grant {
        let (.., permissions) = BUILT_IN_ROLES.into_iter().find(|role| role.0 == id).unwrap();
        Grant {
            team_id: "team_1".into(),
            project_id: None,
            environment_id: None,
            permissions: permissions.iter().map(|p| p.to_string()).collect(),
        }
    }

    #[test]
    fn built_in_roles_are_the_ones_in_api_md() {
        let table = [
            ("projects.read", true, true),
            ("logs.read", true, true),
            ("deploys.create", true, true),
            ("deploys.rollback", true, true),
            ("services.restart", true, true),
            ("projects.delete", false, true),
            ("env_vars.update", false, true),
            ("members.create", false, true),
            ("plans.approve", false, true),
            ("settings.update", false, false),
            ("servers.create", false, false),
            ("servers.mount", false, false),
            ("roles.update", false, false),
            ("sso.update", false, false),
        ];
        for (permission, member, admin) in table {
            assert_eq!(role(ROLE_MEMBER).has(permission), member, "Member: {permission}");
            assert_eq!(role(ROLE_ADMIN).has(permission), admin, "Admin: {permission}");
            assert!(role(ROLE_OWNER).has(permission), "Owner: {permission}");
        }
    }
}
