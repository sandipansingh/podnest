use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, clean_name, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{deploys, jobs, servers, services},
    kinds::{DeployState, JobState, ScopeType, ServiceKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Definition, TemplateSettings, Values,
    bin::{DeleteTemplateService, describe},
    own,
    stack::{Filled, Own, fill, is_for_sign_in, is_secret, newest},
};
use crate::{
    Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo,
    areas::{
        backups::{ByTime, CreatePlan},
        compose::{
            Checked, StackSettings, check_registries, count_version, for_sealing_map,
            read_connection, save_version,
        },
        deploys::deploy_group,
        env_vars::CreateEnvVar,
        environments::Place,
        servers::check_place,
        services::{Found, free_domain, free_slug},
        teams::limits,
    },
    register_action,
};

/// The name of the job that starts a version, and goes back if it does not work.
pub const START: &str = "templates.start";

/// Installs a one-click service. Every random value comes from `seed`, so what was planned is what
/// is installed.
#[derive(Serialize, Deserialize)]
pub struct InstallTemplate {
    id: String,
    #[serde(with = "for_sealing")]
    seed: Secret,
    now_ms: i64,
    pub template: String,
    pub environment_id: String,
    pub server_id: String,
    pub name: String,
    /// What people filled in.
    #[serde(with = "for_sealing_map")]
    pub variables: Values,
    /// Connections to the registries of its private images.
    #[serde(default)]
    pub registries: Vec<String>,
    /// `Config::apps_domain`, which only the caller knows.
    pub apps_domain: Option<String>,
    /// How much memory is free on its server, if the caller knows it.
    #[serde(default)]
    pub free_mb: Option<u64>,
    /// Backups that are made from the start, with a plan like any other.
    #[serde(default)]
    backups: Option<CreatePlan>,
}

/// How often and where to back up something new. What is left out is the usual choice.
#[derive(Clone, Debug, Default)]
pub struct InstallBackups {
    pub store_id: String,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    pub keep_count: Option<i64>,
    pub keep_days: Option<i64>,
    /// In place of the two above.
    pub by_time: ByTime,
}

const DAILY: &str = "0 3 * * *";
const KEEP: i64 = 7;
const NO_BACKUPS: &str = "It gets no backups. If its data is lost, nobody can bring it back. You can \
                          make a backup plan at any time.";

#[derive(Debug, Serialize)]
pub struct Installed {
    pub id: String,
    /// Names and passwords that were made for the first sign-in. They can be shown once, to the
    /// person who installs it, and are never saved with the answer.
    #[serde(skip)]
    pub made: Values,
}

pub(super) fn new_seed() -> Secret {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system gives random numbers");
    Secret::from(bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
}

impl InstallTemplate {
    pub fn new(
        cx: &Cx,
        template: impl Into<String>,
        environment_id: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id("svc"),
            seed: new_seed(),
            now_ms: cx.clock.now_ms(),
            template: template.into(),
            environment_id: environment_id.into(),
            server_id: LOCAL_SERVER.to_owned(),
            name: name.into(),
            variables: Values::new(),
            registries: Vec::new(),
            apps_domain: None,
            free_mb: None,
            backups: None,
        }
    }

    /// Makes a backup plan together with it. Without a limit, the newest seven stay.
    pub fn with_backups(mut self, new: InstallBackups) -> Self {
        let no_rule = new.keep_days.is_none() && new.by_time == ByTime::default();
        let keep = new.keep_count.or(no_rule.then_some(KEEP));
        let plan = CreatePlan::new(
            self.id.clone(),
            new.store_id,
            new.schedule.unwrap_or_else(|| DAILY.to_owned()),
            new.time_zone,
            keep,
            new.keep_days,
        )
        .by_time(new.by_time);
        // All its volumes are copied.
        self.backups = Some(plan.offline(true));
        self
    }

    async fn fill(&self, tx: &WriteTx) -> Result<(Definition, String, Filled)> {
        let template = {
            let team_id = Place::find(&**tx, &self.environment_id).await?.project.team_id;
            newest(tx, &team_id, &self.template).await?
        };
        let slug = free_slug(tx, &clean_name(&self.name)?).await?;
        let own = Own {
            slug: &slug,
            apps_domain: self.apps_domain.as_deref(),
            seed: &self.seed,
            now_ms: self.now_ms,
            given: &self.variables,
            kept: &Values::new(),
        };
        let filled = fill(&template, &own)?;
        Ok((template, slug, filled))
    }
}

pub(super) fn too_little_memory(uses_mb: u64) -> String {
    format!(
        "It uses about {uses_mb} MB of memory right after its start, and its server has less than \
         that free. It and other apps there may stop."
    )
}

pub(super) const OPENS_PORTS: &str = "It opens ports on the server that anyone can reach.";

register_action!(InstallTemplate);

#[async_trait]
impl Action for InstallTemplate {
    const NAME: &'static str = "templates.install";
    const PERMISSION: &'static str = "services.create";
    // It runs programs that somebody else wrote.
    const RISK: Risk = Risk::Risky;
    type Output = Installed;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let place = Place::find_active(&**tx, &self.environment_id).await?;
        Ok(place.target("service", &self.id))
    }

    /// Values that a person fills in become env vars, which have a permission of their own. They can
    /// stand in the name of an image, so the logins need theirs too.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = self.target(tx).await?;
        let images = self.registries.iter().map(|id| read_connection(&target.team_id, id));
        let mut needs: Vec<_> = images.collect();
        let mut sets_env = !self.variables.is_empty();
        if own::is_own(&self.template) {
            let read = own::target(&target.team_id, &self.template);
            needs.push(("services.read".to_owned(), read));
            // Somebody in the team wrote its values, as in a Compose project made by hand.
            if let Ok(template) = newest(tx, &target.team_id, &self.template).await {
                sets_env |= !template.variables.is_empty();
            }
        }
        if self.backups.is_some() {
            // The same as for a plan of a service that is there already. It stops for each backup.
            for permission in [CreatePlan::PERMISSION, "services.restart"] {
                needs.push((permission.to_owned(), target.clone()));
            }
        }
        if sets_env {
            needs.push(("env_vars.create".to_owned(), target));
        }
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let team_id = Place::find(&**tx, &self.environment_id).await?.project.team_id;
        let server = servers::Entity::find_by_id(&self.server_id).one(&**tx).await?;
        check_place(server, &team_id)?;
        check_registries(tx, &team_id, &self.registries).await?;
        let (template, slug, Filled { stack, addresses }) = self.fill(tx).await?;
        for (name, value) in &self.variables {
            CreateEnvVar::new(ScopeType::Service, &self.id, name, value.clone())
                .check()
                .map_err(|error| Error::invalid("variables", error.public_message()))?;
        }
        let Checked { images, data, .. } = stack.check()?;
        let mut warnings = Vec::new();
        let is_reached = free_domain(Some(""), &self.server_id).is_some();
        let addresses = if is_reached { addresses } else { Vec::new() };
        if !is_reached && !stack.web.is_empty() {
            warnings.push(
                "It runs on another server, so Podnest gives it no address that works. Add a \
                 domain of your own after the install, and choose it there as the main address."
                    .to_owned(),
            );
        }
        if stack.open_ports {
            warnings.push(OPENS_PORTS.to_owned());
        }
        if let (Some(uses), Some(free)) = (template.uses_mb, self.free_mb)
            && free < uses
        {
            warnings.push(too_little_memory(uses));
        }
        let backups = match &self.backups {
            Some(_) if data.is_empty() => {
                let message = "It keeps no data, so there is nothing to back up.";
                return Err(Error::invalid("backups", message));
            }
            Some(plan) => {
                let (plan, more) = plan.check_for_new(tx, &team_id).await?;
                warnings.extend(more);
                plan
            }
            None => {
                warnings.extend((!data.is_empty()).then(|| NO_BACKUPS.to_owned()));
                Value::Null
            }
        };
        let after = json!({
            "name": clean_name(&self.name)?,
            "slug": slug,
            "template": template.slug,
            "version": template.version,
            "images": images,
            "addresses": addresses,
            "variables": self.variables.keys().collect::<Vec<_>>(),
            "open_ports": stack.open_ports,
            "registries": self.registries,
            "backups": backups,
        });
        Ok(Change { after, warnings, ..Default::default() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        if self.variables.is_empty() {
            return Vec::new();
        }
        let lines = self.variables.iter().map(|(name, value)| format!("{name}={}", value.expose()));
        vec![("variables", lines.collect::<Vec<_>>().join("\n").into())]
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Installed, Undo)> {
        let (template, slug, Filled { mut stack, .. }) = self.fill(tx).await?;
        stack.registries.clone_from(&self.registries);
        let settings = TemplateSettings {
            template: template.slug.clone(),
            registries: self.registries.clone(),
            ..Default::default()
        };
        services::Entity::insert(services::ActiveModel {
            id: Set(self.id.clone()),
            environment_id: Set(self.environment_id.clone()),
            server_id: Set(self.server_id.clone()),
            kind: Set(ServiceKind::Template),
            name: Set(clean_name(&self.name)?),
            slug: Set(slug),
            settings: Set(Json(settings.to_json())),
            version: Set(Some(template.version.clone())),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let mut made = Values::new();
        for variable in &template.variables {
            let Some(value) = stack.env.get(&variable.name) else { continue };
            let name = &variable.name;
            let mut new = CreateEnvVar::new(ScopeType::Service, &self.id, name, value.clone());
            new.secret = is_secret(&template, variable);
            new.apply(cx, tx).await?;
            if is_for_sign_in(variable) {
                made.insert(variable.name.clone(), value.clone());
            }
        }
        let version_id = save_version(cx, tx, &self.id, &stack).await?;
        count(tx, &self.id, &version_id).await?;
        limits::hold(tx, &self.environment_id, Some(&self.id)).await?;
        if let Some(plan) = &self.backups {
            plan.apply(cx, tx).await?;
        }
        let found = Found::find(&**tx, &self.id).await?;
        start(cx, tx, &found.service, &version_id, &template.version).await?;
        let undo = Undo::Run {
            action: DeleteTemplateService::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&found),
        };
        Ok((Installed { id: self.id.clone(), made }, undo))
    }
}

/// Writes down what a version may use, and fails if a limit does not allow it. `engine` does this
/// too, but here the person hears it at once.
pub(super) async fn count(tx: &WriteTx, service_id: &str, version_id: &str) -> Result<()> {
    let version = deploys::Entity::find_by_id(version_id).one(&**tx).await?;
    let version = version.ok_or_else(|| Error::not_found("version"))?;
    count_version(tx, service_id, &StackSettings::read(&version.settings.0)?).await
}

/// Lets `engine` start a saved version. It is a deploy like any other, so it can also be canceled.
pub(super) async fn start(
    cx: &Cx,
    tx: &WriteTx,
    service: &services::Model,
    version_id: &str,
    version: &str,
) -> Result<()> {
    let queued = deploys::ActiveModel {
        id: Set(version_id.to_owned()),
        state: Set(DeployState::Queued),
        reason: Set(None),
        ..Default::default()
    };
    queued.update(&**tx).await?;
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({
            "handler": START,
            "service_id": service.id,
            "deploy_id": version_id,
            "version": version,
        }),
        server_id: service.server_id.clone(),
        group_key: Some(deploy_group(&service.id)),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Whether a version is being started, or waits for it.
pub async fn is_busy(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    let job = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(deploy_group(service_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .one(db)
        .await?;
    Ok(job.is_some())
}
