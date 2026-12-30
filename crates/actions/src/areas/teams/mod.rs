//! Teams, their people, roles, invites and limits.
//!
//! Whoever gives a role away needs everything that the role can do, in the same place. Each action
//! here says so in `needs`, so undo and approved plans are held to it as well.

pub mod invites;
pub mod limits;
pub mod members;
pub mod roles;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id, slug};
use podnest_db::{
    WriteTx,
    entities::{
        self, api_keys, env_vars, environments, projects, servers, sso_connections, teams, users,
    },
    kinds::ScopeType,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, ROLE_OWNER, Ref, Risk, Target, Undo, instance_team, mark, register_action,
};

/// About 150 KB as a picture.
const LONGEST_LOGO: usize = 200 * 1024;
const MOST_COLORS: usize = 30;

/// Makes a team with one Owner. Only the owner of the install may do it.
#[derive(Serialize, Deserialize)]
pub struct CreateTeam {
    id: String,
    member_id: String,
    pub name: String,
    pub owner_id: String,
}

impl CreateTeam {
    pub fn new(name: impl Into<String>, owner_id: impl Into<String>) -> Self {
        Self {
            id: new_id("team"),
            member_id: new_id("mbr"),
            name: name.into(),
            owner_id: owner_id.into(),
        }
    }
}

register_action!(CreateTeam);

#[async_trait]
impl Action for CreateTeam {
    const NAME: &'static str = "teams.create";
    const PERMISSION: &'static str = "teams.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(team_target(instance_team(&**tx).await?, "team", &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let owner = users::Entity::find_by_id(&self.owner_id).one(&**tx).await?;
        let owner = owner.ok_or_else(|| Error::not_found("person"))?;
        let name = clean_name(&self.name)?;
        let slug = free_slug(tx, &name).await?;
        let after = json!({ "name": name, "slug": slug, "owner": owner.email });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let name = clean_name(&self.name)?;
        teams::Entity::insert(teams::ActiveModel {
            id: Set(self.id.clone()),
            slug: Set(free_slug(tx, &name).await?),
            name: Set(name),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let owner = members::Membership::new(&self.id, &self.owner_id, ROLE_OWNER);
        members::join(tx, &members::Membership { id: self.member_id.clone(), ..owner }).await?;
        let undo = Undo::Run {
            action: DeleteTeam::NAME,
            args: json!({ "id": self.id }),
            expects: describe(tx, &find(tx, &self.id).await?).await?,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Changes the name, the look or the sign-in rule of a team.
#[derive(Serialize, Deserialize)]
pub struct ChangeTeam {
    pub id: String,
    pub name: Option<String>,
    pub require_sso: Option<bool>,
    /// A small picture as a `data:` address. `Some(None)` removes it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub logo: Option<Option<String>>,
    /// Names and colors, such as `{"accent": "#ff8800"}`. `Some(None)` removes them.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "given")]
    pub colors: Option<Option<Value>>,
}

impl ChangeTeam {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), name: None, require_sso: None, logo: None, colors: None }
    }

    /// What the team has, only for the parts that this changes.
    fn of(&self, team: &teams::Model) -> Value {
        let mut now = json!({});
        if self.name.is_some() {
            now["name"] = json!(team.name);
        }
        if self.require_sso.is_some() {
            now["require_sso"] = json!(team.require_sso);
        }
        if self.logo.is_some() {
            // The picture is too long for the audit log, so this only shows that it is another.
            now["logo"] = json!(team.logo.as_ref().map(|logo| mark(&logo.clone().into())));
        }
        if self.colors.is_some() {
            now["colors"] = json!(team.colors.as_ref().map(|colors| &colors.0));
        }
        now
    }

    fn changed(&self, mut team: teams::Model) -> Result<teams::Model> {
        if let Some(name) = &self.name {
            team.name = clean_name(name)?;
        }
        if let Some(require_sso) = self.require_sso {
            team.require_sso = require_sso;
        }
        if let Some(logo) = &self.logo {
            logo.as_deref().map_or(Ok(()), check_logo)?;
            team.logo = logo.clone();
        }
        if let Some(colors) = &self.colors {
            colors.as_ref().map_or(Ok(()), check_colors)?;
            team.colors = colors.clone().map(Json);
        }
        Ok(team)
    }
}

register_action!(ChangeTeam);

#[async_trait]
impl Action for ChangeTeam {
    const NAME: &'static str = "teams.change";
    const PERMISSION: &'static str = "teams.update";
    // `require_sso` is a protection, which an AI must not switch off by itself.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let team = find(tx, &self.id).await?;
        Ok(team_target(&team.id, "team", &team.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let sso = ("sso.update".to_owned(), self.target(tx).await?);
        Ok(self.require_sso.map(|_| sso).into_iter().collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let team = find(tx, &self.id).await?;
        if self.require_sso == Some(true) {
            let connections = sso_connections::Entity::find()
                .filter(sso_connections::Column::TeamId.eq(&*self.id))
                .filter(sso_connections::Column::Enabled.eq(true));
            if connections.count(&**tx).await? == 0 {
                let message = "Set up a company login first. Otherwise nobody could sign in.";
                return Err(Error::conflict(message));
            }
        }
        let before = self.of(&team);
        Ok(Change { before, after: self.of(&self.changed(team)?), warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = find(tx, &self.id).await?;
        let new = self.changed(old.clone())?;
        let expects = self.of(&new);
        let back = Self {
            id: self.id.clone(),
            name: self.name.as_ref().map(|_| old.name.clone()),
            require_sso: self.require_sso.map(|_| old.require_sso),
            logo: self.logo.as_ref().map(|_| old.logo.clone()),
            colors: self.colors.as_ref().map(|_| old.colors.clone().map(|colors| colors.0)),
        };
        let mut row = old.into_active_model();
        row.name = Set(new.name);
        row.require_sso = Set(new.require_sso);
        row.logo = Set(new.logo);
        row.colors = Set(new.colors);
        row.update(&**tx).await?;
        Ok((Ref { id: self.id.clone() }, undo_with(Self::NAME, &back, expects)?))
    }
}

/// Deletes an empty team for good. The team that was made during setup always stays, because the
/// whole install belongs to it.
#[derive(Serialize, Deserialize)]
pub struct DeleteTeam {
    pub id: String,
}

register_action!(DeleteTeam);

#[async_trait]
impl Action for DeleteTeam {
    const NAME: &'static str = "teams.delete";
    const PERMISSION: &'static str = "teams.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let team = find(tx, &self.id).await?;
        Ok(team_target(&team.id, "team", &team.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let team = find(tx, &self.id).await?;
        if instance_team(&**tx).await? == team.id {
            let message = "This is the first team. The whole install belongs to it, so it stays.";
            return Err(Error::conflict(message));
        }
        let of_team = projects::Entity::find().filter(projects::Column::TeamId.eq(&*self.id));
        let active = of_team.clone().filter(projects::Column::DeletedAt.is_null());
        if active.count(&**tx).await? > 0 {
            return Err(Error::conflict("This team still has projects. Delete them first."));
        }
        if of_team.count(&**tx).await? > 0 {
            let message = "This team still has projects in the bin. They are gone after 7 days.";
            return Err(Error::conflict(message));
        }
        let servers = servers::Entity::find().filter(servers::Column::TeamId.eq(&*self.id));
        if servers.count(&**tx).await? > 0 {
            return Err(Error::conflict("This team still has servers. Remove them first."));
        }
        let warnings = vec!["A deleted team cannot come back.".to_owned()];
        Ok(Change { before: describe(tx, &team).await?, after: Value::Null, warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        // These two do not go by themselves, because they can belong to other things as well.
        env_vars::Entity::delete_many()
            .filter(env_vars::Column::ScopeType.eq(ScopeType::Team))
            .filter(env_vars::Column::ScopeId.eq(&*self.id))
            .exec(&**tx)
            .await?;
        entities::limits::Entity::delete_many()
            .filter(entities::limits::Column::ScopeType.eq(ScopeType::Team))
            .filter(entities::limits::Column::ScopeId.eq(&*self.id))
            .exec(&**tx)
            .await?;
        // Members, invites, roles, keys and connections go with the team. Members come first,
        // because a role stays while someone has it.
        entities::members::Entity::delete_many()
            .filter(entities::members::Column::TeamId.eq(&*self.id))
            .exec(&**tx)
            .await?;
        teams::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let reason = "A deleted team cannot come back. Create a new one.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Fails if nobody is left who can look after the whole team. Call it after changing or removing a
/// member in any other way than with the actions here.
pub async fn keeps_an_owner(tx: &WriteTx, team_id: &str) -> Result<()> {
    let owners = entities::members::Entity::find()
        .filter(entities::members::Column::TeamId.eq(team_id))
        .filter(entities::members::Column::RoleId.eq(ROLE_OWNER))
        .filter(entities::members::Column::ProjectId.is_null())
        .filter(entities::members::Column::EnvironmentId.is_null())
        .all(&**tx)
        .await?;
    let people = owners.iter().map(|owner| owner.user_id.as_str());
    let active = users::Entity::find()
        .filter(users::Column::Id.is_in(people))
        .filter(users::Column::DisabledAt.is_null())
        .count(&**tx)
        .await?;
    if active == 0 {
        let message = "A team needs at least one Owner. Make someone else Owner first.";
        return Err(Error::conflict(message));
    }
    Ok(())
}

async fn find(tx: &WriteTx, id: &str) -> Result<teams::Model> {
    teams::Entity::find_by_id(id).one(&**tx).await?.ok_or_else(|| Error::not_found("team"))
}

async fn describe(tx: &WriteTx, team: &teams::Model) -> Result<Value> {
    let members = entities::members::Entity::find()
        .filter(entities::members::Column::TeamId.eq(&*team.id))
        .count(&**tx)
        .await?;
    let keys = api_keys::Entity::find()
        .filter(api_keys::Column::TeamId.eq(&*team.id))
        .count(&**tx)
        .await?;
    Ok(json!({ "name": team.name, "members": members, "api_keys": keys }))
}

async fn free_slug(tx: &WriteTx, name: &str) -> Result<String> {
    let teams = teams::Entity::find().all(&**tx).await?;
    Ok(slug(name, |slug| teams.iter().any(|team| team.slug == slug)))
}

fn team_target(team_id: impl Into<String>, kind: &'static str, id: impl Into<String>) -> Target {
    Target {
        team_id: team_id.into(),
        project_id: None,
        environment_id: None,
        kind,
        id: Some(id.into()),
    }
}

/// Checks that a project and an environment belong to the team and to each other.
async fn check_place(
    tx: &WriteTx,
    team_id: &str,
    project_id: Option<&str>,
    environment_id: Option<&str>,
) -> Result<()> {
    let Some(project_id) = project_id else {
        return match environment_id {
            None => Ok(()),
            Some(_) => Err(Error::invalid("project_id", "Say which project it is in as well.")),
        };
    };
    let project = projects::Entity::find_by_id(project_id)
        .filter(projects::Column::TeamId.eq(team_id))
        .filter(projects::Column::DeletedAt.is_null());
    if project.one(&**tx).await?.is_none() {
        return Err(Error::not_found("project"));
    }
    if let Some(environment_id) = environment_id {
        let environment = environments::Entity::find_by_id(environment_id)
            .filter(environments::Column::ProjectId.eq(project_id))
            .filter(environments::Column::DeletedAt.is_null());
        if environment.one(&**tx).await?.is_none() {
            return Err(Error::not_found("environment"));
        }
    }
    Ok(())
}

fn undo_with(action: &'static str, args: &impl Serialize, expects: Value) -> Result<Undo> {
    use podnest_core::OrInternal;
    Ok(Undo::Run { action, args: serde_json::to_value(args).internal()?, expects })
}

/// Tells "leave it" (the field is missing) from "remove it" (the field is `null`).
pub fn given<'de, T, D>(from: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::deserialize(from).map(Some)
}

/// Only a picture inside the address itself. One from another website would tell that website who
/// opens the dashboard, and an SVG can hold a script.
fn check_logo(logo: &str) -> Result<()> {
    let picture = ["png", "jpeg", "webp"]
        .iter()
        .find_map(|kind| logo.strip_prefix(&format!("data:image/{kind};base64,")));
    let letters = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=');
    if !picture.is_some_and(|picture| !picture.is_empty() && picture.chars().all(letters)) {
        return Err(Error::invalid("logo", "The logo must be a PNG, JPEG or WebP picture."));
    }
    if logo.len() > LONGEST_LOGO {
        return Err(Error::invalid("logo", "The logo is larger than 150 KB."));
    }
    Ok(())
}

fn check_colors(colors: &Value) -> Result<()> {
    let color = |value: &Value| {
        value.as_str().and_then(|text| text.strip_prefix('#')).is_some_and(|digits| {
            digits.len() == 6 && digits.chars().all(|digit| digit.is_ascii_hexdigit())
        })
    };
    let name = |name: &str| {
        (1..=40).contains(&name.len()) && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
    };
    let fits = colors.as_object().is_some_and(|colors| {
        colors.len() <= MOST_COLORS && colors.iter().all(|(key, value)| name(key) && color(value))
    });
    if fits {
        return Ok(());
    }
    Err(Error::invalid("colors", "Each color needs a name and a value such as #ff8800."))
}
