//! One-click services, and the team's own templates.

mod memory;
mod own;

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    ActorKind, Ref,
    areas::{
        backups::ByTime,
        templates::{
            self, ChangeTeamTemplate, ChangeTemplateAddress, ChangeTemplateMemory,
            ChangeTemplateRegistries, CreateTeamTemplate, Definition, DeleteTeamTemplate,
            UpdateTemplateService,
        },
    },
};
use podnest_core::{Error, Secret};
use podnest_db::{
    entities::templates as rows,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query, Routes,
    later::Id,
    list::{Order, PageQuery},
};

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Template {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub tags: Vec<String>,
    pub version: String,
    /// What it asks for on the server, such as `ports`
    pub needs: Vec<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct TemplateDetails {
    #[serde(flatten)]
    pub template: Template,
    pub docs: Option<String>,
    /// The team whose own template it is. Empty for those in Podnest's list
    pub team_id: Option<String>,
    /// The page it was made from. Empty for a team's own
    pub source: String,
    /// Empty for a team's own
    pub license: String,
    /// When it was last started and tested
    pub checked_at: Option<i64>,
    /// Its Docker Compose file
    pub compose: String,
    /// How much memory all its containers used right after the start in its last test. Empty if
    /// nobody measured it
    pub uses_mb: Option<u64>,
    /// Whether it has volumes, so that its data can be backed up
    pub keeps_data: bool,
    /// Whether it puts its address in links, sign-ins or the like, so that it has a main address
    pub uses_address: bool,
    /// What a person can fill in. Passwords and addresses are made by Podnest
    pub variables: Vec<TemplateVariable>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct TemplateVariable {
    pub name: String,
    pub default: Option<String>,
    pub required: bool,
    /// Hide it while it is typed
    pub secret: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct InstallTemplate {
    pub environment_id: String,
    pub name: String,
    pub server_id: Option<String>,
    /// The values of what it asks for, by name
    #[serde(default)]
    #[schema(value_type = BTreeMap<String, String>)]
    pub variables: BTreeMap<String, Secret>,
    /// Connections to registries, for private images. Each image gets the login of its own registry
    #[serde(default)]
    pub registries: Vec<String>,
    /// Backs up all its volumes regularly. Left out, it gets no backups
    pub backups: Option<InstallBackups>,
}

/// It becomes a backup plan like any other. The service is offline while its volumes are copied
#[derive(Deserialize, ToSchema)]
pub struct InstallBackups {
    /// The place that keeps them
    pub store_id: String,
    /// Five cron fields. Every day at 3 if it is left out
    pub schedule: Option<String>,
    /// Such as `Asia/Kolkata`. UTC if it is left out
    pub time_zone: Option<String>,
    /// The newest 7 stay if nothing says what to keep. `0` means no limit
    pub keep_count: Option<i64>,
    pub keep_days: Option<i64>,
    /// The newest backup of so many days. Not together with `keep_count` or `keep_days`
    pub keep_daily: Option<i64>,
    /// The newest backup of so many weeks, from Monday to Sunday
    pub keep_weekly: Option<i64>,
    /// The newest backup of so many months
    pub keep_monthly: Option<i64>,
}

#[derive(Deserialize, ToSchema)]
pub struct TemplateRegistries {
    /// Replaces all of them
    pub registries: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct TemplateMemory {
    /// For each container. A higher limit in the template stays. Left out, it is what the template
    /// says
    pub memory_mb: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub struct MainAddress {
    /// A domain of the service that leads to it already, or its address from Podnest
    pub host: String,
}

#[derive(Serialize, ToSchema)]
pub struct InstalledTemplate {
    pub id: String,
    /// The names and passwords that were made for it, shown only this once. An AI does not get them
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub made: BTreeMap<String, String>,
}

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(list))
        .read(routes!(read))
        .read(routes!(memory::read))
        .change::<templates::InstallTemplate>(routes!(install))
        .change::<UpdateTemplateService>(routes!(update))
        .change::<ChangeTemplateRegistries>(routes!(change_registries))
        .change::<ChangeTemplateMemory>(routes!(change_memory))
        .change::<ChangeTemplateAddress>(routes!(change_address))
        .read(routes!(own::list))
        .read(routes!(own::read))
        .change::<CreateTeamTemplate>(routes!(own::create))
        .change::<ChangeTeamTemplate>(routes!(own::change))
        .change::<DeleteTeamTemplate>(routes!(own::delete))
}

impl From<Definition> for Template {
    fn from(template: Definition) -> Self {
        Self {
            slug: template.slug,
            name: template.name,
            description: template.description,
            category: template.category,
            tags: template.tags,
            version: template.version,
            needs: template.needs,
        }
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Search {
    /// Words that its name, description or tags must hold.
    q: Option<String>,
    category: Option<String>,
}

impl Search {
    fn finds(&self, template: &Definition) -> bool {
        if self.category.as_ref().is_some_and(|category| *category != template.category) {
            return false;
        }
        let Some(words) = &self.q else { return true };
        let Definition { slug, name, description, tags, .. } = template;
        let text = format!("{slug} {name} {description} {}", tags.join(" ")).to_lowercase();
        words.to_lowercase().split_whitespace().all(|word| text.contains(word))
    }
}

/// One-click services you can install
///
/// Only those that were started and tested in this version. They are the same for everyone.
#[utoipa::path(get, path = "/templates", operation_id = "list_templates",
    params(PageQuery, Search), responses((status = 200, body = Page<Template>)))]
async fn list(
    State(state): State<AppState>,
    _: Caller,
    Query(page): Query<PageQuery>,
    Query(search): Query<Search>,
) -> Answer<Page<Template>> {
    let id_of = |row: &rows::Model| row.id.clone();
    let show = |row: rows::Model| {
        let read = Definition::read(&row.definition);
        read.inspect_err(|error| tracing::error!("the template {}: {error}", row.slug))
            .ok()
            .filter(|template| search.finds(template))
            .map(Template::from)
    };
    let (rows, id) = (rows::Entity::find(), rows::Column::Id);
    let db = state.cx.db.read();
    Ok(Json(page.read(db, rows, id, Order::OldestFirst, id_of, show).await?))
}

/// One one-click service, with what it asks for
///
/// The ID of a team's own template works here and for an install, too.
#[utoipa::path(get, path = "/templates/{slug}", operation_id = "read_template",
    params(("slug" = String, Path)), responses((status = 200, body = TemplateDetails)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(slug): Path<String>,
) -> Answer<TemplateDetails> {
    if templates::is_own(&slug) {
        let found = own::open(&state, &caller, &slug).await?;
        let about = TemplateDetails {
            team_id: Some(found.about.team_id.clone()),
            ..details(found.definition())
        };
        return Ok(Json(about));
    }
    let row = rows::Entity::find()
        .filter(rows::Column::Slug.eq(slug))
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("template"))?;
    Ok(Json(TemplateDetails {
        source: row.source,
        license: row.license,
        checked_at: row.checked_at,
        ..details(Definition::read(&row.definition)?)
    }))
}

/// Without where it comes from.
fn details(definition: Definition) -> TemplateDetails {
    let asked = definition.variables.iter().filter(|variable| variable.is_input());
    let variables = asked.map(|variable| TemplateVariable {
        name: variable.name.clone(),
        default: variable.value.clone(),
        required: variable.required,
        secret: variable.looks_secret()
            || definition.is_own() && templates::is_secret_name(&variable.name),
    });
    TemplateDetails {
        variables: variables.collect(),
        docs: definition.docs.clone(),
        keeps_data: templates::keeps_data(&definition),
        uses_mb: definition.uses_mb,
        uses_address: definition.uses_address(),
        compose: definition.compose.clone(),
        template: definition.into(),
        team_id: None,
        source: String::new(),
        license: String::new(),
        checked_at: None,
    }
}

/// Install a one-click service
///
/// The answer comes before it runs. Its deploy says when it is ready, or why it did not start.
#[utoipa::path(post, path = "/templates/{slug}/install", operation_id = "install_template",
    params(("slug" = String, Path)), request_body = InstallTemplate,
    responses((status = 200, body = Changed<InstalledTemplate>)))]
async fn install(
    State(state): State<AppState>,
    caller: Caller,
    Path(slug): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<InstallTemplate>,
) -> Result<ChangeAnswer<InstalledTemplate>, ApiError> {
    let mut action = templates::InstallTemplate::new(&state.cx, slug, new.environment_id, new.name);
    if let Some(server_id) = new.server_id {
        action.server_id = server_id;
    }
    action.variables = new.variables;
    action.registries = new.registries;
    if let Some(backups) = new.backups {
        action = action.with_backups(templates::InstallBackups {
            store_id: backups.store_id,
            schedule: backups.schedule,
            time_zone: backups.time_zone,
            keep_count: backups.keep_count,
            keep_days: backups.keep_days,
            by_time: ByTime {
                daily: backups.keep_daily.unwrap_or(0),
                weekly: backups.keep_weekly.unwrap_or(0),
                monthly: backups.keep_monthly.unwrap_or(0),
            },
        });
    }
    action.free_mb = memory::free_mb(&state, &action.server_id).await?;
    action.apps_domain.clone_from(&state.config.apps_domain);
    Ok(match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => {
            let made = value.made.into_iter().filter(|_| caller.actor.kind != ActorKind::Mcp);
            let made = made.map(|(name, value)| (name, value.expose().to_owned())).collect();
            let value = InstalledTemplate { id: value.id, made };
            ChangeAnswer::Done(Changed { value, audit_event_id })
        }
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    })
}

/// Update a one-click service to its newest tested version
///
/// It is offline while its data is copied and the new version starts. If that one does not work, the
/// old one comes back with its data. This also starts it with env vars that were changed.
#[utoipa::path(post, path = "/services/{id}/update", operation_id = "update_template_service",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = UpdateTemplateService::new(&state.cx, id);
    action.free_mb = memory::free_for_update(&state, &action.id).await?;
    action.apps_domain.clone_from(&state.config.apps_domain);
    caller.change(&state, plan, action).await
}

/// Choose the registries for the private images of a one-click service
///
/// The next version that starts uses a new one. One that is taken away is not used any more.
#[utoipa::path(put, path = "/services/{id}/registries", operation_id = "change_template_registries",
    params(("id" = String, Path)), request_body = TemplateRegistries,
    responses((status = 200, body = Changed<Id>)))]
async fn change_registries(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<TemplateRegistries>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = ChangeTemplateRegistries { id, registries: new.registries };
    caller.change(&state, plan, action).await
}

/// Choose how much memory a one-click service may use
///
/// The next version that starts uses it. To start one now, update the service.
#[utoipa::path(put, path = "/services/{id}/memory", operation_id = "change_template_memory",
    params(("id" = String, Path)), request_body = TemplateMemory,
    responses((status = 200, body = Changed<Id>)))]
async fn change_memory(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<TemplateMemory>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let action = ChangeTemplateMemory { id, memory_mb: new.memory_mb };
    caller.change(&state, plan, action).await
}

/// Choose the main address of a one-click service
///
/// It uses this one in its links and sign-ins, and starts again at once with the newest tested
/// version. Its other addresses still lead to it. Later updates keep it.
#[utoipa::path(put, path = "/services/{id}/main-address", operation_id = "change_template_address",
    params(("id" = String, Path)), request_body = MainAddress,
    responses((status = 200, body = Changed<Id>)))]
async fn change_address(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<MainAddress>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let mut action = ChangeTemplateAddress::new(id, &new.host);
    action.apps_domain.clone_from(&state.config.apps_domain);
    caller.change(&state, plan, action).await
}
