use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{deploys, env_vars},
    kinds::ScopeType,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Definition, TemplateSettings, Values,
    bin::find,
    install::{OPENS_PORTS, count, is_busy, new_seed, start, too_little_memory},
    memory::{give_at_least, total_of_next},
    own,
    stack::{Filled, Own, fill, is_secret, newest, pages},
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        compose::{StackSettings, read_connection, save_version},
        deploys::open_env,
        env_vars::{CreateEnvVar, open, place},
        services::Found,
    },
    register_action,
};

/// Brings a one-click service to the newest tested version, with the env vars it has now. If the
/// new version does not work, `engine` goes back to the old one and its data.
#[derive(Serialize, Deserialize)]
pub struct UpdateTemplateService {
    pub id: String,
    #[serde(with = "for_sealing")]
    seed: Secret,
    now_ms: i64,
    /// `Config::apps_domain`, which only the caller knows.
    pub apps_domain: Option<String>,
    /// How much memory its server has free once the old version has stopped, if the caller knows.
    #[serde(default)]
    pub free_mb: Option<u64>,
}

impl UpdateTemplateService {
    pub fn new(cx: &Cx, id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            seed: new_seed(),
            now_ms: cx.clock.now_ms(),
            apps_domain: None,
            free_mb: None,
        }
    }
}

register_action!(UpdateTemplateService);

/// What an env var of a template gets as its address.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct NewAddress {
    pub variable: String,
    pub to: AddressOf,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AddressOf {
    Podnest,
    Domain(String),
    /// A person typed it under Env vars. It may be secret, so no record shows it.
    Typed(#[serde(with = "for_sealing")] Secret),
}

pub(super) async fn template_of(tx: &WriteTx, found: &Found) -> Result<Definition> {
    let slug = TemplateSettings::of(&found.service)?.template;
    newest(tx, &found.place.project.team_id, &slug).await.map_err(|error| match error {
        Error::NotFound { .. } if own::is_own(&slug) => Error::conflict(
            "Its template was deleted, so there are no updates for it. It keeps running as it is.",
        ),
        Error::NotFound { .. } => Error::conflict(
            "This service is no longer in Podnest's list, so there are no updates for it. It keeps \
             running as it is.",
        ),
        error => error,
    })
}

async fn rows(tx: &WriteTx, id: &str) -> Result<Vec<env_vars::Model>> {
    Ok(env_vars::Entity::find()
        .filter(env_vars::Column::ScopeType.eq(ScopeType::Service))
        .filter(env_vars::Column::ScopeId.eq(id))
        .all(&**tx)
        .await?)
}

async fn last_version(tx: &WriteTx, id: &str) -> Result<Option<deploys::Model>> {
    Ok(deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(id))
        .order_by_desc(deploys::Column::Number)
        .one(&**tx)
        .await?)
}

impl UpdateTemplateService {
    /// Podnest tested those in its list. A team's own can hold any image and any value, so an
    /// update of one takes the same as writing them into a Compose project by hand.
    pub(super) async fn needs_of(tx: &WriteTx, id: &str) -> Result<Vec<(String, Target)>> {
        let found = find(tx, id, false).await?;
        let settings = TemplateSettings::of(&found.service)?;
        if !own::is_own(&settings.template) {
            return Ok(Vec::new());
        }
        let team_id = &found.place.project.team_id;
        let mut needs: Vec<_> =
            settings.registries.iter().map(|id| read_connection(team_id, id)).collect();
        for permission in ["env_vars.create", "env_vars.update"] {
            needs.push((permission.to_owned(), found.target()));
        }
        Ok(needs)
    }

    /// `free_mb` is what the server has left, if somebody measured it.
    pub(super) async fn preview_of(
        tx: &WriteTx,
        id: &str,
        free_mb: Option<u64>,
    ) -> Result<Change> {
        let found = find(tx, id, false).await?;
        let template = template_of(tx, &found).await?;
        if is_busy(&**tx, id).await? || TemplateSettings::of(&found.service)?.update.is_some() {
            return Err(Error::conflict("It is still being installed or updated."));
        }
        let there: BTreeSet<String> = rows(tx, id).await?.into_iter().map(|row| row.name).collect();
        let missing: Vec<_> = template
            .variables
            .iter()
            .filter(|v| v.is_input() && v.required && v.value.is_none() && !there.contains(&v.name))
            .map(|v| v.name.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(Error::conflict(format!(
                "The new version needs more information. Please add these env vars first: {}.",
                missing.join(", ")
            )));
        }
        let settings = TemplateSettings::of(&found.service)?;
        let before = json!({
            "name": found.service.name,
            "total_memory_mb": settings.total_memory_mb,
            "version": found.service.version,
            "live_deploy_id": found.service.live_deploy_id,
        });
        let mut after = before.clone();
        after["version"] = json!(template.version);
        after.as_object_mut().unwrap().remove("live_deploy_id");
        let mut warnings = Vec::new();
        let total = total_of_next(&template, &there, settings.memory_mb);
        after["total_memory_mb"] = json!(total);
        if let (Some(old), Some(new)) = (settings.total_memory_mb, total)
            && old != new
        {
            warnings.push(format!(
                "All its containers together may use up to {new} MB of memory. Now it is {old} MB."
            ));
        }
        let short = template.uses_mb.zip(free_mb).filter(|(uses, free)| free < uses);
        after["too_little_memory"] = json!(short.is_some());
        warnings.extend(short.map(|(uses, _)| too_little_memory(uses)));
        // Podnest tested what is in its list. This can run anything, as an install of it can.
        if template.is_own() {
            // Env vars that a person added or changed win over the template.
            let mut own = settings.own;
            own.extend(
                there.into_iter().filter(|n| !template.variables.iter().any(|v| v.name == *n)),
            );
            let open_ports = template.needs.iter().any(|need| need == "ports");
            after["images"] = json!(own::images(&template, &own));
            after["open_ports"] = json!(open_ports);
            if open_ports {
                warnings.push(OPENS_PORTS.to_owned());
            }
        }
        if found.service.live_deploy_id.is_some() {
            warnings.push(
                "It is offline while its data is copied and the new version starts. If the new \
                 version does not work, the old one comes back with that data."
                    .to_owned(),
            );
        }
        Ok(Change { before, after, warnings })
    }

    /// Starts the newest version. With a new address, it returns what puts the one from before back.
    pub(super) async fn start(
        &self,
        cx: &Cx,
        tx: &WriteTx,
        new: Option<&NewAddress>,
    ) -> Result<Option<NewAddress>> {
        let found = find(tx, &self.id, false).await?;
        let service = &found.service;
        let template = template_of(tx, &found).await?;
        let last = last_version(tx, &self.id).await?;
        // The env vars were saved together with the last version, so others are from a person.
        let was: Values = match &last {
            Some(last) => {
                let env = open_env(cx, last)?.into_iter();
                env.map(|(name, value)| (name, value.value)).collect()
            }
            None => Values::new(),
        };
        let mut rows: BTreeMap<_, _> =
            rows(tx, &self.id).await?.into_iter().map(|row| (row.name.clone(), row)).collect();
        let mut now = Values::new();
        for (name, row) in &rows {
            now.insert(name.clone(), open(cx, row)?.unwrap_or_else(|| "".into()));
        }
        let mut settings = TemplateSettings::of(service)?;
        settings.own.retain(|name| now.contains_key(name));
        let changed = now.iter().filter(|(name, value)| was.get(*name) != Some(*value));
        let changed: Vec<_> = changed.map(|(name, _)| name.clone()).collect();
        settings.own.extend(changed.iter().cloned());
        // What a person types under Env vars counts more than what they chose before.
        let addresses = &mut settings.main_addresses;
        addresses.retain(|name, _| now.contains_key(name) && !changed.contains(name));
        let back = new.map(|NewAddress { variable, .. }| {
            let typed = now.get(variable).filter(|_| settings.own.contains(variable));
            let to = match settings.main_addresses.get(variable) {
                Some(host) => AddressOf::Domain(host.clone()),
                None => typed.cloned().map_or(AddressOf::Podnest, AddressOf::Typed),
            };
            NewAddress { variable: variable.clone(), to }
        });
        if let Some(NewAddress { variable, to }) = new {
            settings.own.remove(variable);
            settings.main_addresses.remove(variable);
            match to {
                // Without a value, the template's own is made again.
                AddressOf::Podnest => drop(now.remove(variable)),
                AddressOf::Domain(host) => {
                    now.insert(variable.clone(), host.as_str().into());
                    settings.main_addresses.insert(variable.clone(), host.clone());
                }
                AddressOf::Typed(value) => {
                    now.insert(variable.clone(), value.clone());
                    settings.own.insert(variable.clone());
                }
            }
        }

        let is_live = last.as_ref().is_some_and(|l| Some(&l.id) == service.live_deploy_id.as_ref());
        let newest = service.version.as_ref() == Some(&template.version);
        let had = match &last {
            Some(last) => StackSettings::read(&last.settings.0)?,
            None => StackSettings::default(),
        };
        let wanted = settings.memory_mb.or(template.memory_mb);
        // A registry that was taken away counts already.
        let same_settings = settings.registries.iter().all(|id| had.registries.contains(id))
            && had.memory_mb == wanted.unwrap_or(StackSettings::default().memory_mb);
        // Older versions of Podnest did not know that pages can share an address.
        let same_pages = had.web == pages(&template);
        if new.is_none() && newest && is_live && changed.is_empty() && same_settings && same_pages {
            return Err(Error::conflict("It already has the newest version."));
        }

        let mut kept = Values::new();
        for variable in &template.variables {
            let name = &variable.name;
            // A password that was deleted here is still the one in the service's data.
            let old = || {
                let is_new = new.is_some_and(|new| new.variable == *name);
                was.get(name).filter(|_| !variable.is_input() && !is_new)
            };
            let fixed = variable.make.is_some() || settings.own.contains(name);
            if let Some(value) = now.get(name).or_else(old).filter(|_| fixed) {
                kept.insert(name.clone(), value.clone());
            }
        }
        let Filled { mut stack, .. } = fill(
            &template,
            &Own {
                slug: &service.slug,
                apps_domain: self.apps_domain.as_deref(),
                seed: &self.seed,
                now_ms: self.now_ms,
                given: &Values::new(),
                kept: &kept,
            },
        )?;
        stack.registries.clone_from(&settings.registries);
        // Env vars a person added. The Compose file may know them.
        for name in &settings.own {
            stack.env.entry(name.clone()).or_insert_with(|| now[name].clone());
        }
        if let Some(memory_mb) = settings.memory_mb {
            give_at_least(&mut stack, memory_mb)?;
        }

        for (name, value) in &stack.env {
            let variable = template.variables.iter().find(|v| v.name == *name);
            match rows.remove(name) {
                Some(row) => {
                    // The new version can put a password where there was none. A value that a person
                    // chose stays as visible as they made it.
                    let secret = row.secret
                        || !settings.own.contains(name)
                            && variable.is_some_and(|variable| is_secret(&template, variable));
                    let same = open(cx, &row)?.as_ref() == Some(value);
                    if same && secret == row.secret {
                        continue;
                    }
                    let sealed = cx.secrets.seal(value.expose().as_bytes(), &place(&row.id))?;
                    let mut row = row.into_active_model();
                    if !same {
                        row.value_sealed = Set(sealed.into());
                    }
                    row.secret = Set(secret);
                    row.update(&**tx).await?;
                }
                None => {
                    let scope = ScopeType::Service;
                    let mut new = CreateEnvVar::new(scope, &self.id, name, value.clone());
                    new.secret = variable.is_none_or(|variable| is_secret(&template, variable));
                    new.apply(cx, tx).await?;
                }
            }
        }
        // The new version does not know them any more.
        for row in rows.into_values() {
            env_vars::Entity::delete_by_id(row.id).exec(&**tx).await?;
        }

        let mut row = service.clone().into_active_model();
        row.settings = Set(Json(settings.to_json()));
        row.update(&**tx).await?;
        let version_id = save_version(cx, tx, &self.id, &stack).await?;
        count(tx, &self.id, &version_id).await?;
        start(cx, tx, service, &version_id, &template.version).await?;
        Ok(back)
    }
}

#[async_trait]
impl Action for UpdateTemplateService {
    const NAME: &'static str = "templates.update";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id, false).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Self::needs_of(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        Self::preview_of(tx, &self.id, self.free_mb).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        self.start(cx, tx, None).await?;
        let reason = "The new version may have changed the service's data. One that does not work \
                      goes back by itself."
            .to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
