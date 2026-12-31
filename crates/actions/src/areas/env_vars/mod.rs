//! Env vars of a team, a project, an environment or a service.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{env_vars, projects, teams},
    kinds::ScopeType,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{environments::Place, services::Found},
    register_action,
};

/// Linux takes at most 128 KB in one variable, name included.
const LONGEST_VALUE: usize = 100 * 1024;

/// Where the value of an env var is sealed.
pub fn place(id: &str) -> String {
    format!("env_vars:{id}")
}

/// The target of what belongs to a team, project, environment or service that is not in the bin.
pub async fn scope_target(
    db: &impl ConnectionTrait,
    scope_type: ScopeType,
    scope_id: &str,
) -> Result<Target> {
    let mut target = Target {
        team_id: String::new(),
        project_id: None,
        environment_id: None,
        kind: "env var",
        id: None,
    };
    match scope_type {
        ScopeType::Team => {
            let team = teams::Entity::find_by_id(scope_id).one(db).await?;
            target.team_id = team.ok_or_else(|| Error::not_found("team"))?.id;
        }
        ScopeType::Project => {
            let project = projects::Entity::find_by_id(scope_id).one(db).await?;
            let project = project.filter(|project| project.deleted_at.is_none());
            let project = project.ok_or_else(|| Error::not_found("project"))?;
            target.team_id = project.team_id;
            target.project_id = Some(project.id);
        }
        ScopeType::Environment => {
            target = Target {
                id: None,
                ..Place::find_active(db, scope_id).await?.target("env var", "")
            };
        }
        ScopeType::Service => {
            let place = Found::find_active(db, scope_id).await?.place;
            target = Target { id: None, ..place.target("env var", "") };
        }
    }
    Ok(target)
}

#[derive(Serialize, Deserialize)]
pub struct CreateEnvVar {
    id: String,
    pub scope_type: ScopeType,
    pub scope_id: String,
    pub name: String,
    #[serde(with = "for_sealing")]
    pub value: Secret,
    pub secret: bool,
    pub build_time: bool,
}

impl CreateEnvVar {
    pub fn new(
        scope_type: ScopeType,
        scope_id: impl Into<String>,
        name: impl Into<String>,
        value: Secret,
    ) -> Self {
        Self {
            id: new_id("var"),
            scope_type,
            scope_id: scope_id.into(),
            name: name.into(),
            value,
            secret: true,
            build_time: true,
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        check_name(&self.name)?;
        check_value(&self.value)
    }
}

register_action!(CreateEnvVar);

#[async_trait]
impl Action for CreateEnvVar {
    const NAME: &'static str = "env_vars.create";
    const PERMISSION: &'static str = "env_vars.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let target = scope_target(&**tx, self.scope_type, &self.scope_id).await?;
        Ok(Target { id: Some(self.id.clone()), ..target })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.check()?;
        let there = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(self.scope_type))
            .filter(env_vars::Column::ScopeId.eq(&*self.scope_id))
            .filter(env_vars::Column::Name.eq(&*self.name))
            .one(&**tx)
            .await?;
        if there.is_some() {
            return Err(Error::conflict(format!("{} is already set here.", self.name)));
        }
        let after = json!({
            "name": self.name,
            "scope_type": self.scope_type,
            "scope_id": self.scope_id,
            "secret": self.secret,
            "build_time": self.build_time,
        });
        Ok(Change { after, ..Default::default() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        vec![("value", self.value.clone())]
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let sealed = cx.secrets.seal(self.value.expose().as_bytes(), &place(&self.id))?;
        let row = env_vars::ActiveModel {
            id: Set(self.id.clone()),
            scope_type: Set(self.scope_type),
            scope_id: Set(self.scope_id.clone()),
            name: Set(self.name.clone()),
            value_sealed: Set(sealed.into()),
            secret: Set(self.secret),
            build_time: Set(self.build_time),
        };
        env_vars::Entity::insert(row).exec_without_returning(&**tx).await?;
        let undo = Undo::Run {
            action: DeleteEnvVar::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&find(tx, &self.id).await?),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

#[derive(Serialize, Deserialize)]
pub struct ChangeEnvVar {
    id: String,
    #[serde(with = "maybe_sealed")]
    pub value: Option<Secret>,
    pub secret: Option<bool>,
    pub build_time: Option<bool>,
}

impl ChangeEnvVar {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), value: None, secret: None, build_time: None }
    }
}

register_action!(ChangeEnvVar);

#[async_trait]
impl Action for ChangeEnvVar {
    const NAME: &'static str = "env_vars.change";
    const PERMISSION: &'static str = "env_vars.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let var = find(tx, &self.id).await?;
        if let Some(value) = &self.value {
            check_value(value)?;
        }
        let secret = self.secret.unwrap_or(var.secret);
        if var.secret && !secret && self.value.is_none() {
            let message = "A secret value is never shown again. Enter a new value to make it \
                           visible.";
            return Err(Error::invalid("value", message));
        }
        let mut after = describe(&var);
        after["secret"] = json!(secret);
        after["build_time"] = json!(self.build_time.unwrap_or(var.build_time));
        if self.value.is_some() {
            after["version"] = json!("new");
        }
        Ok(Change { before: describe(&var), after, warnings: Vec::new() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        self.value.iter().map(|value| ("value", value.clone())).collect()
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let var = find(tx, &self.id).await?;
        let old = open(cx, &var)?;
        let args = json!({
            "id": self.id,
            // Making it secret again must not depend on the value, but the value goes back too.
            "value": self.value.as_ref().map(|_| old.expose()),
            "secret": var.secret,
            "build_time": var.build_time,
        });
        let secret = self.secret.unwrap_or(var.secret);
        let build_time = self.build_time.unwrap_or(var.build_time);
        let mut row = var.into_active_model();
        if let Some(value) = &self.value {
            let sealed = cx.secrets.seal(value.expose().as_bytes(), &place(&self.id))?;
            row.value_sealed = Set(sealed.into());
        }
        row.secret = Set(secret);
        row.build_time = Set(build_time);
        let expects = describe(&row.update(&**tx).await?);
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

#[derive(Serialize, Deserialize)]
pub struct DeleteEnvVar {
    pub id: String,
}

register_action!(DeleteEnvVar);

#[async_trait]
impl Action for DeleteEnvVar {
    const NAME: &'static str = "env_vars.delete";
    const PERMISSION: &'static str = "env_vars.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&find(tx, &self.id).await?);
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let var = find(tx, &self.id).await?;
        let args = json!({
            "id": var.id,
            "scope_type": var.scope_type,
            "scope_id": var.scope_id,
            "name": var.name,
            "value": open(cx, &var)?.expose(),
            "secret": var.secret,
            "build_time": var.build_time,
        });
        env_vars::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let undo = Undo::Run { action: CreateEnvVar::NAME, args, expects: Value::Null };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// The value of an env var. Only for `engine` and for sealing it again.
pub fn open(cx: &Cx, var: &env_vars::Model) -> Result<Secret> {
    let bytes = cx.secrets.open(var.value_sealed.as_str(), &place(&var.id))?;
    let text = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("{} is not text", var.id))?;
    Ok(Secret::from(text))
}

async fn find(tx: &WriteTx, id: &str) -> Result<env_vars::Model> {
    let var = env_vars::Entity::find_by_id(id).one(&**tx).await?;
    var.ok_or_else(|| Error::not_found("env var"))
}

async fn target(tx: &WriteTx, id: &str) -> Result<Target> {
    let var = find(tx, id).await?;
    let target = scope_target(&**tx, var.scope_type, &var.scope_id).await?;
    Ok(Target { id: Some(var.id), ..target })
}

/// Holds nothing of the value. `version` changes with every new value, so undo notices one. It is
/// a part of the random start of the sealed text.
fn describe(var: &env_vars::Model) -> Value {
    let version: String = var.value_sealed.as_str().chars().skip(3).take(12).collect();
    json!({
        "name": var.name,
        "scope_type": var.scope_type,
        "scope_id": var.scope_id,
        "version": version,
        "secret": var.secret,
        "build_time": var.build_time,
    })
}

fn check_name(name: &str) -> Result<()> {
    let fine = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if name.is_empty()
        || name.len() > 200
        || name.starts_with(|c: char| c.is_ascii_digit())
        || !name.chars().all(fine)
    {
        let message = "Use only the letters A to Z, digits and _, and do not start with a digit.";
        return Err(Error::invalid("name", message));
    }
    Ok(())
}

fn check_value(value: &Secret) -> Result<()> {
    if value.expose().contains('\0') {
        return Err(Error::invalid("value", "The value has a zero byte, which Linux refuses."));
    }
    if value.expose().len() >= LONGEST_VALUE {
        return Err(Error::invalid("value", "The value is longer than 100 KB."));
    }
    Ok(())
}

/// Like `for_sealing`, for a value that may be missing.
mod maybe_sealed {
    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Secret>, to: S) -> Result<S::Ok, S::Error> {
        value.as_ref().map(Secret::expose).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Secret>, D::Error> {
        Option::deserialize(from)
    }
}
