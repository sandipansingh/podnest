//! Setting many env vars at once, such as the text of a `.env` file. All of them or none.

use std::collections::BTreeSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::env_vars,
    kinds::ScopeType,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{check_name, check_value, describe, open, place, scope_target};
use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// Each one is a row, and its name is in the audit record.
const MOST: usize = 1000;

#[derive(Serialize, Deserialize)]
struct Pasted {
    id: String,
    name: String,
    #[serde(with = "for_sealing")]
    value: Secret,
}

/// Sets many env vars of one team, project, environment or service.
#[derive(Serialize, Deserialize)]
pub struct PasteEnvVars {
    pub scope_type: ScopeType,
    pub scope_id: String,
    vars: Vec<Pasted>,
    /// For the new ones. One that is there stays secret, and can become it.
    pub secret: bool,
    /// Only for the new ones.
    pub build_time: bool,
    /// Whether those that are there get the new value. Otherwise they are in the way.
    pub replace: bool,
}

register_action!(PasteEnvVars);

impl PasteEnvVars {
    pub fn new(
        scope_type: ScopeType,
        scope_id: impl Into<String>,
        vars: impl IntoIterator<Item = (String, Secret)>,
    ) -> Self {
        let vars = vars.into_iter().map(|(name, value)| Pasted { id: new_id("var"), name, value });
        Self {
            scope_type,
            scope_id: scope_id.into(),
            vars: vars.collect(),
            secret: true,
            build_time: true,
            replace: false,
        }
    }

    fn check(&self) -> Result<()> {
        if self.vars.is_empty() {
            return Err(Error::invalid("vars", "Write at least one env var."));
        }
        if self.vars.len() > MOST {
            return Err(Error::invalid("vars", format!("At most {MOST} env vars at once.")));
        }
        let mut names = BTreeSet::new();
        for var in &self.vars {
            check_name(&var.name)?;
            check_value(&var.value)?;
            if !names.insert(&var.name) {
                return Err(Error::invalid("vars", format!("{} is there twice.", var.name)));
            }
        }
        Ok(())
    }

    /// Those with one of these names, by name.
    async fn there(&self, tx: &WriteTx) -> Result<Vec<env_vars::Model>> {
        // All of the place, because a database takes only so many names in one question.
        let all = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(self.scope_type))
            .filter(env_vars::Column::ScopeId.eq(&self.scope_id))
            .order_by_asc(env_vars::Column::Name)
            .all(&**tx)
            .await?;
        let names: BTreeSet<_> = self.vars.iter().map(|var| &*var.name).collect();
        Ok(all.into_iter().filter(|var| names.contains(&*var.name)).collect())
    }
}

/// Its value comes from a secret store or a database. Nobody means to cut that with a paste.
fn is_connected(var: &env_vars::Model) -> bool {
    var.connection_id.is_some() || var.database_id.is_some()
}

fn listed(names: &[&str]) -> String {
    const SHOWN: usize = 10;
    let more = names.len().saturating_sub(SHOWN);
    let shown = names[..names.len() - more].join(", ");
    if more == 0 { shown } else { format!("{shown} and {more} more") }
}

#[async_trait]
impl Action for PasteEnvVars {
    const NAME: &'static str = "env_vars.paste";
    const PERMISSION: &'static str = "env_vars.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let target = scope_target(&**tx, self.scope_type, &self.scope_id).await?;
        Ok(Target { kind: "env vars", id: Some(self.scope_id.clone()), ..target })
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let changes = self.replace && !self.there(tx).await?.is_empty();
        Ok(if changes { vec![("env_vars.update".into(), self.target(tx).await?)] } else { vec![] })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.check()?;
        let there = self.there(tx).await?;
        let old: Vec<_> = there.iter().map(|var| &*var.name).collect();
        if !self.replace && !old.is_empty() {
            let (is, it) = if old.len() == 1 { ("is", "it") } else { ("are", "them") };
            let message = format!("{} {is} already set here. Nothing was saved.", listed(&old));
            return Err(Error::conflict(format!("{message} Choose to replace {it}.")));
        }
        let names = |connected: bool| {
            let some = there.iter().filter(|var| is_connected(var) == connected);
            some.map(|var| &*var.name).collect::<Vec<_>>()
        };
        let (kept, replaced) = (names(true), names(false));
        if kept.len() == self.vars.len() {
            let message = "These come from a database or a secret store. Change them one by one.";
            return Err(Error::conflict(message));
        }
        let new = self.vars.iter().map(|var| &*var.name).filter(|name| !old.contains(name));
        let after = json!({
            "scope_type": self.scope_type,
            "scope_id": self.scope_id,
            "new": new.collect::<Vec<_>>(),
            "replaced": replaced,
            "secret": self.secret,
            "build_time": self.build_time,
        });
        let warnings = (!kept.is_empty()).then(|| {
            format!(
                "Stay as they are, because their value comes from elsewhere: {}.",
                listed(&kept)
            )
        });
        Ok(Change { after, warnings: warnings.into_iter().collect(), ..Default::default() })
    }

    /// One text, because whoever approves it reads all of them together.
    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        let line = |var: &Pasted| format!("{}={}", var.name, var.value.expose());
        let lines: Vec<_> = self.vars.iter().map(line).collect();
        vec![("values", Secret::from(lines.join("\n")))]
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let there = self.there(tx).await?;
        let mut back = PutBackEnvVars::to(self.scope_type, &self.scope_id);
        for var in &self.vars {
            let old = there.iter().find(|old| old.name == var.name);
            if old.is_some_and(is_connected) {
                continue;
            }
            let new = match old {
                Some(old) => {
                    back.set.push(Saved::of(cx, old)?);
                    Saved {
                        id: old.id.clone(),
                        name: old.name.clone(),
                        value: var.value.clone(),
                        secret: old.secret || self.secret,
                        build_time: old.build_time,
                    }
                }
                None => {
                    back.remove.push(var.id.clone());
                    Saved {
                        id: var.id.clone(),
                        name: var.name.clone(),
                        value: var.value.clone(),
                        secret: self.secret,
                        build_time: self.build_time,
                    }
                }
            };
            new.save(cx, tx, self.scope_type, &self.scope_id, old).await?;
        }
        Ok((Ref { id: self.scope_id.clone() }, back.undo(tx).await?))
    }
}

/// An env var as it was.
#[derive(Serialize, Deserialize)]
struct Saved {
    id: String,
    name: String,
    #[serde(with = "for_sealing")]
    value: Secret,
    secret: bool,
    build_time: bool,
}

impl Saved {
    fn of(cx: &Cx, var: &env_vars::Model) -> Result<Self> {
        Ok(Self {
            id: var.id.clone(),
            name: var.name.clone(),
            value: open(cx, var)?.unwrap_or_else(|| Secret::from("")),
            secret: var.secret,
            build_time: var.build_time,
        })
    }

    async fn save(
        &self,
        cx: &Cx,
        tx: &WriteTx,
        scope_type: ScopeType,
        scope_id: &str,
        old: Option<&env_vars::Model>,
    ) -> Result<()> {
        let sealed = cx.secrets.seal(self.value.expose().as_bytes(), &place(&self.id))?;
        if let Some(old) = old {
            let mut row = old.clone().into_active_model();
            row.value_sealed = Set(sealed.into());
            row.secret = Set(self.secret);
            row.build_time = Set(self.build_time);
            row.update(&**tx).await?;
            return Ok(());
        }
        let row = env_vars::ActiveModel {
            id: Set(self.id.clone()),
            scope_type: Set(scope_type),
            scope_id: Set(scope_id.to_owned()),
            name: Set(self.name.clone()),
            value_sealed: Set(sealed.into()),
            secret: Set(self.secret),
            build_time: Set(self.build_time),
            connection_id: Set(None),
            store_path: Set(None),
            database_id: Set(None),
            database_part: Set(None),
        };
        env_vars::Entity::insert(row).exec_without_returning(&**tx).await?;
        Ok(())
    }
}

/// Takes a paste back, and takes that back too. Only for undo.
#[derive(Serialize, Deserialize)]
pub struct PutBackEnvVars {
    scope_type: ScopeType,
    scope_id: String,
    set: Vec<Saved>,
    remove: Vec<String>,
}

register_action!(PutBackEnvVars);

impl PutBackEnvVars {
    fn to(scope_type: ScopeType, scope_id: &str) -> Self {
        Self { scope_type, scope_id: scope_id.to_owned(), set: Vec::new(), remove: Vec::new() }
    }

    /// What is there now of all that it changes. Only of its own place, so that nobody can name the
    /// env vars of another one.
    async fn now(&self, tx: &WriteTx) -> Result<Vec<env_vars::Model>> {
        let all = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(self.scope_type))
            .filter(env_vars::Column::ScopeId.eq(&self.scope_id))
            .order_by_asc(env_vars::Column::Id)
            .all(&**tx)
            .await?;
        let ids = self.set.iter().map(|var| &var.id).chain(&self.remove);
        let ids: BTreeSet<_> = ids.collect();
        Ok(all.into_iter().filter(|var| ids.contains(&var.id)).collect())
    }

    async fn shown(&self, tx: &WriteTx) -> Result<Value> {
        let now = self.now(tx).await?;
        Ok(json!({ "env_vars": now.iter().map(describe).collect::<Vec<_>>() }))
    }

    async fn undo(self, tx: &WriteTx) -> Result<Undo> {
        let expects = self.shown(tx).await?;
        Ok(Undo::Run { action: Self::NAME, args: json!(self), expects })
    }
}

#[async_trait]
impl Action for PutBackEnvVars {
    const NAME: &'static str = "env_vars.put_back";
    const PERMISSION: &'static str = "env_vars.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let target = scope_target(&**tx, self.scope_type, &self.scope_id).await?;
        Ok(Target { kind: "env vars", id: Some(self.scope_id.clone()), ..target })
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let now = self.now(tx).await?;
        let creates = self.set.iter().any(|var| !now.iter().any(|old| old.id == var.id));
        let target = self.target(tx).await?;
        let needs = [(creates, "env_vars.create"), (!self.remove.is_empty(), "env_vars.delete")];
        let needs = needs.into_iter().filter(|(needed, _)| *needed);
        Ok(needs.map(|(_, name)| (name.to_owned(), target.clone())).collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let now = self.now(tx).await?;
        for var in &self.set {
            check_name(&var.name)?;
            check_value(&var.value)?;
            if !now.iter().any(|old| old.id == var.id) {
                super::check_free(tx, self.scope_type, &self.scope_id, &var.name).await?;
            }
        }
        let removed = now.iter().filter(|var| self.remove.contains(&var.id));
        let after = json!({
            "put_back": self.set.iter().map(|var| &var.name).collect::<Vec<_>>(),
            "removed": removed.map(|var| &var.name).collect::<Vec<_>>(),
        });
        Ok(Change { before: self.shown(tx).await?, after, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let now = self.now(tx).await?;
        let mut back = Self::to(self.scope_type, &self.scope_id);
        for var in now.iter().filter(|var| self.remove.contains(&var.id)) {
            back.set.push(Saved::of(cx, var)?);
            env_vars::Entity::delete_by_id(&var.id).exec(&**tx).await?;
        }
        for var in &self.set {
            let old = now.iter().find(|old| old.id == var.id);
            match old {
                Some(old) => back.set.push(Saved::of(cx, old)?),
                None => back.remove.push(var.id.clone()),
            }
            var.save(cx, tx, self.scope_type, &self.scope_id, old).await?;
        }
        Ok((Ref { id: self.scope_id.clone() }, back.undo(tx).await?))
    }
}

#[cfg(test)]
mod tests;
