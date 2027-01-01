//! Env vars that only the previews of an app get. They lie over those of the app, so a preview can
//! have its own address in `APP_URL`, or the key of a test account.
//!
//! In such a value, [`URL`] and [`NUMBER`] stand for what only each preview knows. `engine` puts it
//! in when a deploy begins, because only it knows the address.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::previews,
    kinds::{EnvironmentKind, ScopeType},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    OF_BRANCH,
    actions::can_have,
    state::{read, write},
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{deploys::DeployEnv, env_vars::CreateEnvVar, services::Found},
    register_action,
};

/// With the ID of a service that gets previews. Holds [`Saved`] by name.
pub(super) const VARS: &str = "previews_vars:";

/// Where visitors find the preview, with `https://`. Empty if they cannot open it.
const URL: &str = "${PODNEST_URL}";
/// Empty for the preview of a branch.
const NUMBER: &str = "${PODNEST_PULL_REQUEST}";

const MOST: usize = 200;

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    sealed: String,
    secret: bool,
    build_time: bool,
}

/// One env var that only previews get.
pub struct PreviewVar {
    pub name: String,
    pub value: Secret,
    /// Nobody may see the value again.
    pub secret: bool,
    /// Whether the build sees it too.
    pub build_time: bool,
}

/// The same, as somebody wants it from now on.
#[derive(Serialize, Deserialize)]
pub struct WantedVar {
    pub name: String,
    /// Empty to keep the saved one.
    pub value: Option<VarValue>,
    pub secret: bool,
    pub build_time: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct VarValue(#[serde(with = "for_sealing")] pub Secret);

fn place(service_id: &str, name: &str) -> String {
    format!("previews.vars:{service_id}:{name}")
}

async fn saved(db: &impl ConnectionTrait, service_id: &str) -> Result<BTreeMap<String, Saved>> {
    let all = read(db, &format!("{VARS}{service_id}")).await?;
    Ok(all.map(serde_json::from_value).transpose().internal()?.unwrap_or_default())
}

/// Those of an app, by name. The caller must not show a value that is secret.
pub async fn preview_vars(
    cx: &Cx,
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<Vec<PreviewVar>> {
    let mut all = Vec::new();
    for (name, one) in saved(db, service_id).await? {
        let bytes = cx.secrets.open(&one.sealed, &place(service_id, &name))?;
        let value = Secret::from(String::from_utf8(bytes).internal()?);
        all.push(PreviewVar { name, value, secret: one.secret, build_time: one.build_time });
    }
    Ok(all)
}

/// Puts the address and the number of a preview into the values that only previews get. Says whether
/// it changed one. Does nothing for everything that is no preview. Only `engine` calls it.
pub async fn fill_vars(
    db: &impl ConnectionTrait,
    found: &Found,
    env: &mut DeployEnv,
    url: Option<&str>,
) -> Result<bool> {
    let environment = &found.place.environment;
    if environment.kind != EnvironmentKind::Preview {
        return Ok(false);
    }
    let row = previews::Entity::find()
        .filter(previews::Column::EnvironmentId.eq(&environment.id))
        .one(db)
        .await?;
    let Some(row) = row else { return Ok(false) };
    let number = match row.pull_request {
        OF_BRANCH => String::new(),
        number => number.to_string(),
    };
    let mut changed = false;
    for name in saved(db, &row.service_id).await?.into_keys() {
        let Some(var) = env.get_mut(&name) else { continue };
        // A value that uses other env vars is put together from its `template` after this.
        for text in [Some(&mut var.value), var.template.as_mut()].into_iter().flatten() {
            let old = text.expose();
            if old.contains(URL) || old.contains(NUMBER) {
                *text = old.replace(URL, url.unwrap_or_default()).replace(NUMBER, &number).into();
                changed = true;
            }
        }
    }
    Ok(changed)
}

/// Saves all env vars that only the previews of an app get. One that is left out is removed. An open
/// preview gets them with its next push.
#[derive(Serialize, Deserialize)]
pub struct SetPreviewVars {
    pub service_id: String,
    pub vars: Vec<WantedVar>,
}

register_action!(SetPreviewVars);

impl SetPreviewVars {
    fn check(&self, before: &BTreeMap<String, Saved>) -> Result<()> {
        if self.vars.len() > MOST {
            return Err(Error::invalid("vars", "Previews can have at most 200 env vars."));
        }
        let mut names = BTreeSet::new();
        for var in &self.vars {
            let name = &*var.name;
            if !names.insert(name) {
                return Err(Error::invalid("vars", format!("{name} is there twice.")));
            }
            let value = var.value.as_ref().map_or_else(|| "".into(), |value| value.0.clone());
            // The same rules as for every other one.
            CreateEnvVar::new(ScopeType::Service, &*self.service_id, name, value).check()?;
            if var.value.is_some() {
                continue;
            }
            let Some(old) = before.get(name) else {
                return Err(Error::invalid("value", format!("Give {name} a value.")));
            };
            if old.secret && !var.secret {
                let message = "A secret value is never shown again. Enter a new value to make it \
                               visible.";
                return Err(Error::invalid("value", message));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl Action for SetPreviewVars {
    const NAME: &'static str = "previews.set_vars";
    const PERMISSION: &'static str = "env_vars.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let before = saved(&**tx, &self.service_id).await?;
        let target = self.target(tx).await?;
        let mut needs = Vec::new();
        if self.vars.iter().any(|var| !before.contains_key(&var.name)) {
            needs.push(("env_vars.create".to_owned(), target.clone()));
        }
        if before.keys().any(|name| self.vars.iter().all(|var| var.name != *name)) {
            needs.push(("env_vars.delete".to_owned(), target));
        }
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        can_have(tx, &found.service).await?;
        if found.place.environment.kind == EnvironmentKind::Preview {
            return Err(Error::conflict("This is a preview itself."));
        }
        let before = saved(&**tx, &self.service_id).await?;
        self.check(&before)?;
        let after: BTreeMap<_, _> = self
            .vars
            .iter()
            .map(|var| {
                let old = before.get(&var.name).filter(|_| var.value.is_none());
                let version = old.map_or_else(|| "new".to_owned(), version);
                (&*var.name, describe_one(&version, var.secret, var.build_time))
            })
            .collect();
        let mut warnings = Vec::new();
        if !self.vars.is_empty() {
            warnings.push(
                "Everyone who can push to the repository can read them in a preview.".to_owned(),
            );
        }
        Ok(Change { before: describe(&before), after: json!(after), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = saved(&**tx, &self.service_id).await?;
        let back = preview_vars(cx, &**tx, &self.service_id).await?.into_iter().map(|var| {
            let value = Some(VarValue(var.value));
            WantedVar { name: var.name, value, secret: var.secret, build_time: var.build_time }
        });
        let back = Self { service_id: self.service_id.clone(), vars: back.collect() };
        let mut after = BTreeMap::new();
        for var in &self.vars {
            let sealed = match (&var.value, before.get(&var.name)) {
                (None, Some(old)) => old.sealed.clone(),
                (value, _) => {
                    let value = value.as_ref().map_or("", |value| value.0.expose());
                    cx.secrets.seal(value.as_bytes(), &place(&self.service_id, &var.name))?
                }
            };
            let one = Saved { sealed, secret: var.secret, build_time: var.build_time };
            after.insert(var.name.clone(), one);
        }
        let value = (!after.is_empty()).then(|| json!(after));
        write(tx, &format!("{VARS}{}", self.service_id), value).await?;
        let (args, expects) = (json!(back), describe(&after));
        Ok((Ref { id: self.service_id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

/// Holds nothing of a value.
fn describe(all: &BTreeMap<String, Saved>) -> Value {
    let one = |one: &Saved| describe_one(&version(one), one.secret, one.build_time);
    json!(all.iter().map(|(name, var)| (&**name, one(var))).collect::<BTreeMap<_, _>>())
}

fn describe_one(version: &str, secret: bool, build_time: bool) -> Value {
    json!({ "version": version, "secret": secret, "build_time": build_time })
}

/// Changes with each new value: it is a part of the random start of the sealed text.
fn version(one: &Saved) -> String {
    one.sealed.chars().skip(3).take(12).collect()
}
