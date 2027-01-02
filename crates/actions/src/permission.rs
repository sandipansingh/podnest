use podnest_core::{Error, Result, new_id};
use podnest_db::{
    Db, WriteTx,
    entities::{api_keys, members, roles, servers, settings, teams, users},
    kinds::ServerKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde_json::{Value, json};

use crate::{Actor, ActorKind, Target, areas::two_factor::team::required_of};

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

/// The server that Podnest runs on.
pub const LOCAL_SERVER: &str = "srv_local";

/// Only a role or key that names them has these, or one that may do everything. `servers.*` is not
/// enough, so an update gives them to nobody. The dashboard has the same list in `api/access.ts`.
const BY_NAME: [&str; 2] = ["servers.database_addresses", "servers.host_network"];

const INSTANCE_TEAM: &str = "install.team_id";

/// The team that things for the whole install belong to, such as the settings: the one that was
/// made during setup. Its Owner is the owner of the install, so it must never be deleted.
pub async fn instance_team(db: &impl ConnectionTrait) -> Result<String> {
    let saved =
        settings::Entity::find().filter(settings::Column::Key.eq(INSTANCE_TEAM)).one(db).await?;
    if let Some(Json(Value::String(team_id))) = saved.and_then(|row| row.value) {
        return Ok(team_id);
    }
    Err(Error::conflict("Podnest is not set up yet."))
}

/// Only for setup. It fails the second time.
pub async fn set_instance_team(tx: &WriteTx, team_id: &str) -> Result<()> {
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(INSTANCE_TEAM.to_owned()),
        value: Set(Some(Json(json!(team_id)))),
        ..Default::default()
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// Writes the built-in roles, the local server and, once, the team of the install. `web` and
/// `engine` call this on start, so an update can change the roles.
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
    // An install that was set up before the team was saved. Only the first team existed then.
    if matches!(instance_team(&*tx).await, Err(Error::Conflict { .. })) {
        let first = teams::Entity::find().order_by_asc(teams::Column::Id).one(&*tx).await?;
        if let Some(first) = first {
            set_instance_team(&tx, &first.id).await?;
        }
    }
    if servers::Entity::find_by_id(LOCAL_SERVER).one(&*tx).await?.is_none() {
        servers::Entity::insert(servers::ActiveModel {
            id: Set(LOCAL_SERVER.to_owned()),
            name: Set("This server".to_owned()),
            kind: Set(ServerKind::Local),
            status: Set("ok".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await?;
    }
    tx.commit().await
}

/// What an actor may do. Load it once for a request, and ask it as often as needed.
#[derive(Clone, Debug, Default)]
pub struct Access {
    everything: bool,
    active: bool,
    /// The person, for `me.…` permissions, which are about their own account.
    person: Option<String>,
    roles: Vec<Grant>,
    /// A key narrows down what its owner may do. One of the team is its own only role.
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
            ActorKind::System => return Ok(Self { everything: true, active: true, ..access }),
            ActorKind::Person => actor.id.clone(),
            ActorKind::ApiKey | ActorKind::Mcp => {
                let key = api_keys::Entity::find_by_id(&actor.id).one(db).await?;
                let Some(key) = key.filter(|key| key.expires_at.is_none_or(|end| end > now_ms))
                else {
                    return Ok(access);
                };
                let grant = Grant {
                    team_id: key.team_id,
                    project_id: key.project_id,
                    environment_id: None,
                    permissions: list(&key.permissions),
                };
                access.key = Some(grant.clone());
                let Some(user_id) = key.user_id else {
                    // A key of the team depends on no person.
                    access.roles.push(grant);
                    return Ok(Self { active: true, ..access });
                };
                user_id
            }
        };
        let user = users::Entity::find_by_id(&user_id).one(db).await?;
        let Some(user) = user.filter(|user| user.disabled_at.is_none()) else {
            return Ok(access);
        };
        let mut joined =
            members::Entity::find().filter(members::Column::UserId.eq(&user_id)).all(db).await?;
        if user.totp_sealed.is_none() {
            // Until they set codes up, it is as if they were not in these teams.
            let closed = required_of(db, &user_id).await?;
            joined.retain(|member| !closed.contains(&member.team_id));
        }
        let role_ids = joined.iter().map(|member| member.role_id.as_str());
        let roles = roles::Entity::find().filter(roles::Column::Id.is_in(role_ids)).all(db).await?;
        access.person = (actor.kind == ActorKind::Person).then_some(user_id);
        for member in joined {
            let role = roles.iter().find(|role| role.id == member.role_id);
            access.roles.push(Grant {
                team_id: member.team_id,
                project_id: member.project_id,
                environment_id: member.environment_id,
                permissions: role.map(|role| list(&role.permissions)).unwrap_or_default(),
            });
        }
        // A key ends when its owner leaves the team it is for.
        access.active = access.key.is_none() || !access.team_ids().is_empty();
        Ok(access)
    }

    /// Whether `permission`, such as `deploys.create`, is given for this target.
    pub fn allows(&self, permission: &str, target: &Target) -> bool {
        if permission.starts_with("me.") {
            let own = self.person.is_some() && self.person == target.id;
            return self.everything || own && target.kind == "user";
        }
        let gives = |grant: &Grant| grant.covers(target) && grant.has(permission);
        self.everything || self.roles.iter().any(gives) && self.key.as_ref().is_none_or(gives)
    }

    /// Whether the actor exists and is not switched off.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// The teams the actor belongs to. Empty for Podnest itself, which may see all of them.
    pub fn team_ids(&self) -> Vec<String> {
        let key = self.key.as_ref();
        let mut ids: Vec<_> = self
            .roles
            .iter()
            .map(|grant| &grant.team_id)
            .filter(|id| key.is_none_or(|key| key.team_id == **id))
            .cloned()
            .collect();
        ids.sort();
        ids.dedup();
        ids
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
        if BY_NAME.contains(&permission) {
            let full = |given: &String| ["*", "*.*", permission].contains(&&**given);
            return self.permissions.iter().any(full);
        }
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
    fn everyone_may_change_only_their_own_account() {
        let access = Access { person: Some("usr_1".into()), ..Default::default() };
        let user = |id: &str| Target {
            team_id: String::new(),
            project_id: None,
            environment_id: None,
            kind: "user",
            id: Some(id.into()),
        };
        assert!(access.allows("me.update", &user("usr_1")));
        assert!(!access.allows("me.update", &user("usr_2")));
        assert!(!Access::default().allows("me.update", &Target { id: None, ..user("") }));
    }

    #[test]
    fn a_wide_permission_does_not_hold_what_must_be_named() {
        for wanted in BY_NAME {
            for (given, has) in [
                ("servers.*", false),
                (&*wanted.replace("servers.", "*."), false),
                ("servers.mount", false),
                (wanted, true),
                ("*", true),
                ("*.*", true),
            ] {
                let grant = Grant { permissions: vec![given.into()], ..role(ROLE_MEMBER) };
                assert_eq!(grant.has(wanted), has, "{wanted}: {given}");
            }
        }
        let servers = Grant { permissions: vec!["servers.*".into()], ..role(ROLE_MEMBER) };
        assert!(servers.has("servers.mount") && servers.has("servers.*"));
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
            ("servers.host_network", false, false),
            ("servers.database_addresses", false, false),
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
