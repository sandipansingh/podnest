//! Making, changing and deleting API keys.
//!
//! A key belongs to a person and narrows down what that person may do; `Access` checks both on
//! every request. Making and changing one needs a `me.…` permission, which only the person has and
//! never a key. Otherwise a key could make itself a stronger one.
//!
//! A key of the team belongs to no person, so it goes on when its maker leaves. Only who may do
//! everything in the team makes one, and never a key. Nobody can change it afterwards.

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{api_keys, members, projects},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Access, Action, Actor, Change, Cx, GIVE_ACCESS, Risk, Target, Undo, register_action};

const OWN: &str = "me.api_keys";
const MOST_PERMISSIONS: usize = 200;

#[derive(Debug, Serialize)]
pub struct KeyRef {
    pub id: String,
}

/// Makes a key. The caller makes the token, and only its hash gets here.
#[derive(Serialize, Deserialize)]
pub struct CreateApiKey {
    id: String,
    token_hash: String,
    pub team_id: String,
    pub user_id: String,
    pub name: String,
    pub permissions: Vec<String>,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    pub expires_at: Option<i64>,
    /// Risky changes with this key wait for a person. It can never be changed.
    pub for_ai: bool,
}

impl CreateApiKey {
    /// A key for the whole team that does not expire.
    pub fn new(
        team_id: impl Into<String>,
        user_id: impl Into<String>,
        name: impl Into<String>,
        permissions: Vec<String>,
        token_hash: String,
    ) -> Self {
        Self {
            id: new_id("key"),
            token_hash,
            team_id: team_id.into(),
            user_id: user_id.into(),
            name: name.into(),
            permissions,
            project_id: None,
            expires_at: None,
            for_ai: false,
        }
    }
}

register_action!(CreateApiKey);

#[async_trait]
impl Action for CreateApiKey {
    const NAME: &'static str = "api_keys.create";
    const PERMISSION: &'static str = OWN;
    const RISK: Risk = Risk::Risky;
    type Output = KeyRef;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(own(&self.team_id, &self.user_id, self.project_id.as_deref()))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let permissions = clean_permissions(&self.permissions)?;
        let project = self.project_id.as_deref();
        check_power(tx, &self.team_id, &self.user_id, project, &permissions, 0).await?;
        let after = describe(
            &self.id,
            &clean_name(&self.name)?,
            &json!(permissions),
            project,
            self.expires_at,
            self.for_ai,
        );
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(KeyRef, Undo)> {
        if self.expires_at.is_some_and(|end| end <= cx.clock.now_ms()) {
            return Err(Error::invalid("expires_at", "The key would already be expired."));
        }
        let name = clean_name(&self.name)?;
        let permissions = clean_permissions(&self.permissions)?;
        let (project, now) = (self.project_id.as_deref(), cx.clock.now_ms());
        check_power(tx, &self.team_id, &self.user_id, project, &permissions, now).await?;
        let permissions = json!(permissions);
        let undo = Undo::Run {
            action: DeleteOwnApiKey::NAME,
            args: json!({ "id": self.id }),
            expects: describe(
                &self.id,
                &name,
                &permissions,
                self.project_id.as_deref(),
                self.expires_at,
                self.for_ai,
            ),
        };
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            user_id: Set(Some(self.user_id.clone())),
            name: Set(name),
            token_hash: Set(self.token_hash.clone()),
            permissions: Set(Json(permissions)),
            project_id: Set(self.project_id.clone()),
            expires_at: Set(self.expires_at),
            for_ai: Set(self.for_ai),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        Ok((KeyRef { id: self.id.clone() }, undo))
    }
}

/// Makes a key that belongs to the team. The caller makes the token, and only its hash gets here.
#[derive(Serialize, Deserialize)]
pub struct CreateTeamKey {
    pub id: String,
    pub token_hash: String,
    pub team_id: String,
    pub name: String,
    pub permissions: Vec<String>,
    /// Empty means the whole team.
    pub project_id: Option<String>,
    pub expires_at: Option<i64>,
    pub for_ai: bool,
}

register_action!(CreateTeamKey);

#[async_trait]
impl Action for CreateTeamKey {
    const NAME: &'static str = "api_keys.create_for_team";
    const PERMISSION: &'static str = "api_keys.create";
    const RISK: Risk = Risk::Risky;
    type Output = KeyRef;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(Target {
            team_id: self.team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "API key",
            id: Some(self.id.clone()),
        })
    }

    /// Whoever leaves the team may still know the token. So only an Owner decides to have one.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = self.target(tx).await?;
        Ok(vec![("*".to_owned(), target.clone()), (GIVE_ACCESS.to_owned(), target)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if let Some(project_id) = &self.project_id {
            check_project(tx, &self.team_id, project_id).await?;
        }
        let permissions = clean_permissions(&self.permissions)?;
        let mut after = describe(
            &self.id,
            &clean_name(&self.name)?,
            &json!(permissions),
            self.project_id.as_deref(),
            self.expires_at,
            self.for_ai,
        );
        after["of_team"] = json!(true);
        let warnings = vec![
            "This key goes on working when its maker leaves the team. Delete it if somebody who \
             left may know it."
                .to_owned(),
        ];
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(KeyRef, Undo)> {
        if self.expires_at.is_some_and(|end| end <= cx.clock.now_ms()) {
            return Err(Error::invalid("expires_at", "The key would already be expired."));
        }
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            user_id: Set(None),
            name: Set(clean_name(&self.name)?),
            token_hash: Set(self.token_hash.clone()),
            permissions: Set(Json(json!(clean_permissions(&self.permissions)?))),
            project_id: Set(self.project_id.clone()),
            expires_at: Set(self.expires_at),
            for_ai: Set(self.for_ai),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let undo = Undo::Run {
            action: DeleteApiKey::NAME,
            args: json!({ "id": self.id }),
            expects: describe_row(&find(tx, &self.id).await?),
        };
        Ok((KeyRef { id: self.id.clone() }, undo))
    }
}

/// Changes the name or the permissions of your own key. Nobody else may, not even the team's
/// Owner: somebody already holds the token, and would silently get more power.
#[derive(Serialize, Deserialize)]
pub struct EditApiKey {
    pub id: String,
    pub name: Option<String>,
    pub permissions: Option<Vec<String>>,
}

register_action!(EditApiKey);

#[async_trait]
impl Action for EditApiKey {
    const NAME: &'static str = "api_keys.change";
    const PERMISSION: &'static str = OWN;
    const RISK: Risk = Risk::Risky;
    type Output = KeyRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let key = find(tx, &self.id).await?;
        Ok(own(&key.team_id, person_of(&key)?, key.project_id.as_deref()))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let key = find(tx, &self.id).await?;
        if self.permissions.is_some() {
            let permissions = self.permissions_after(&key)?;
            let project = key.project_id.as_deref();
            check_power(tx, &key.team_id, person_of(&key)?, project, &permissions, 0).await?;
        }
        Ok(Change { before: describe_row(&key), after: self.after(&key)?, warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(KeyRef, Undo)> {
        let key = find(tx, &self.id).await?;
        let after = self.after(&key)?;
        if self.permissions.is_some() {
            let (permissions, project) = (self.permissions_after(&key)?, key.project_id.as_deref());
            let (person, now) = (person_of(&key)?, cx.clock.now_ms());
            check_power(tx, &key.team_id, person, project, &permissions, now).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "id": self.id,
                "name": self.name.as_ref().map(|_| &key.name),
                "permissions": self.permissions.as_ref().map(|_| &key.permissions.0),
            }),
            expects: after.clone(),
        };
        let mut row = key.into_active_model();
        if let Some(name) = &self.name {
            row.name = Set(clean_name(name)?);
        }
        if self.permissions.is_some() {
            row.permissions = Set(Json(after["permissions"].clone()));
        }
        row.update(&**tx).await?;
        Ok((KeyRef { id: self.id.clone() }, undo))
    }
}

impl EditApiKey {
    fn permissions_after(&self, key: &api_keys::Model) -> Result<Vec<String>> {
        match &self.permissions {
            Some(permissions) => clean_permissions(permissions),
            None => Ok(serde_json::from_value(key.permissions.0.clone()).unwrap_or_default()),
        }
    }

    fn after(&self, key: &api_keys::Model) -> Result<Value> {
        let name = self.name.as_deref().map_or_else(|| Ok(key.name.clone()), clean_name)?;
        let permissions = json!(self.permissions_after(key)?);
        Ok(describe(
            &key.id,
            &name,
            &permissions,
            key.project_id.as_deref(),
            key.expires_at,
            key.for_ai,
        ))
    }
}

/// Deletes a key of anybody in the team. It cannot be undone, so that a key somebody deleted
/// because it leaked never works again.
#[derive(Serialize, Deserialize)]
pub struct DeleteApiKey {
    pub id: String,
}

register_action!(DeleteApiKey);

#[async_trait]
impl Action for DeleteApiKey {
    const NAME: &'static str = "api_keys.delete";
    const PERMISSION: &'static str = "api_keys.delete";
    const RISK: Risk = Risk::Risky;
    type Output = KeyRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|key| target(&key))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        preview_delete(tx, &self.id).await
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(KeyRef, Undo)> {
        delete(tx, &self.id).await
    }
}

/// Deletes your own key, which needs no permission.
#[derive(Serialize, Deserialize)]
pub struct DeleteOwnApiKey {
    pub id: String,
}

register_action!(DeleteOwnApiKey);

#[async_trait]
impl Action for DeleteOwnApiKey {
    const NAME: &'static str = "api_keys.delete_own";
    const PERMISSION: &'static str = OWN;
    const RISK: Risk = Risk::Risky;
    type Output = KeyRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let key = find(tx, &self.id).await?;
        Ok(own(&key.team_id, person_of(&key)?, key.project_id.as_deref()))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        preview_delete(tx, &self.id).await
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(KeyRef, Undo)> {
        delete(tx, &self.id).await
    }
}

async fn preview_delete(tx: &WriteTx, id: &str) -> Result<Change> {
    let key = find(tx, id).await?;
    Ok(Change {
        before: describe_row(&key),
        after: Value::Null,
        warnings: vec!["Whatever uses this key stops working at once.".to_owned()],
    })
}

async fn delete(tx: &WriteTx, id: &str) -> Result<(KeyRef, Undo)> {
    api_keys::Entity::delete_by_id(id).exec(&**tx).await?;
    let reason = "A deleted key never works again. Make a new one instead.".to_owned();
    Ok((KeyRef { id: id.to_owned() }, Undo::Impossible { reason }))
}

/// Where a key belongs, for reading and deleting it.
pub fn target(key: &api_keys::Model) -> Target {
    Target {
        team_id: key.team_id.clone(),
        project_id: key.project_id.clone(),
        environment_id: None,
        kind: "API key",
        id: Some(key.id.clone()),
    }
}

/// A key as a part of somebody's own account, which `me.…` permissions are about.
fn own(team_id: &str, user_id: &str, project_id: Option<&str>) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: project_id.map(str::to_owned),
        environment_id: None,
        kind: "user",
        id: Some(user_id.to_owned()),
    }
}

fn person_of(key: &api_keys::Model) -> Result<&str> {
    key.user_id.as_deref().ok_or_else(|| {
        Error::conflict("This key belongs to the team and stays as it is. Make a new one instead.")
    })
}

async fn find(tx: &WriteTx, id: &str) -> Result<api_keys::Model> {
    let key = api_keys::Entity::find_by_id(id).one(&**tx).await?;
    key.ok_or_else(|| Error::not_found("API key"))
}

fn describe_row(key: &api_keys::Model) -> Value {
    let mut shown = describe(
        &key.id,
        &key.name,
        &key.permissions.0,
        key.project_id.as_deref(),
        key.expires_at,
        key.for_ai,
    );
    if key.user_id.is_none() {
        shown["of_team"] = json!(true);
    }
    shown
}

fn describe(
    id: &str,
    name: &str,
    permissions: &Value,
    project_id: Option<&str>,
    expires_at: Option<i64>,
    for_ai: bool,
) -> Value {
    json!({
        "id": id,
        "name": name,
        "permissions": permissions,
        "project_id": project_id,
        "expires_at": expires_at,
        "for_ai": for_ai,
    })
}

/// Sorted and without repeats. Each is `*` or `<thing>.<verb>`, where both parts may be `*`.
fn clean_permissions(permissions: &[String]) -> Result<Vec<String>> {
    let invalid = |message: String| Error::invalid("permissions", message);
    if permissions.is_empty() {
        return Err(invalid("Give the key at least one permission.".to_owned()));
    }
    if permissions.len() > MOST_PERMISSIONS {
        return Err(invalid(format!("A key has at most {MOST_PERMISSIONS} permissions.")));
    }
    let part = |part: &str| {
        let letter = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        part == "*" || !part.is_empty() && part.len() <= 50 && part.chars().all(letter)
    };
    for permission in permissions {
        let fits = permission == "*"
            || permission.split_once('.').is_some_and(|(thing, verb)| {
                // A key never acts on a person's own account.
                thing != "me" && part(thing) && part(verb)
            });
        if !fits {
            return Err(invalid(
                "A permission looks like projects.read, projects.* or *.read.".to_owned(),
            ));
        }
    }
    let mut permissions = permissions.to_vec();
    permissions.sort();
    permissions.dedup();
    Ok(permissions)
}

async fn check_project(tx: &WriteTx, team_id: &str, project_id: &str) -> Result<()> {
    let project = projects::Entity::find_by_id(project_id)
        .filter(projects::Column::TeamId.eq(team_id))
        .filter(projects::Column::DeletedAt.is_null())
        .one(&**tx)
        .await?;
    if project.is_some() { Ok(()) } else { Err(Error::not_found("project")) }
}

/// Refuses to give a key what its person may not do. `Access` would not let the key do it anyway,
/// but later the person could get a better role, and the key would silently get stronger.
///
/// A preview knows no time and gives 0, so only `apply` refuses somebody whose access is over.
async fn check_power(
    tx: &WriteTx,
    team_id: &str,
    user_id: &str,
    project_id: Option<&str>,
    permissions: &[String],
    now_ms: i64,
) -> Result<()> {
    let access = Access::load(&**tx, &Actor::person(user_id, None), now_ms).await?;
    if !access.sees_team(team_id) {
        return Err(Error::not_found("team"));
    }
    let whole = Target {
        team_id: team_id.to_owned(),
        project_id: project_id.map(str::to_owned),
        environment_id: None,
        kind: "API key",
        id: None,
    };
    let mut places = vec![whole.clone()];
    if let Some(project_id) = project_id {
        check_project(tx, team_id, project_id).await?;
        // Whoever has a role in one environment only may make a key for its project. The key still
        // reaches only that environment.
        let environments = members::Entity::find()
            .filter(members::Column::UserId.eq(user_id))
            .filter(members::Column::ProjectId.eq(project_id))
            .filter(members::Column::EnvironmentId.is_not_null())
            .all(&**tx)
            .await?;
        places.extend(
            environments
                .into_iter()
                .map(|member| Target { environment_id: member.environment_id, ..whole.clone() }),
        );
    }
    for permission in permissions {
        if !places.iter().any(|place| access.allows(permission, place)) {
            return Err(Error::Forbidden { permission: permission.clone() });
        }
    }
    Ok(())
}
