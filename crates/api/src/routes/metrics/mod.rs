//! The numbers of apps and servers, as text that Prometheus reads.
//!
//! An API key is the token, and one with only `usage.read` is enough. It is switched on with the
//! setting `metrics.enabled`. Nothing is counted here: `engine` saves the numbers while monitoring
//! is on, and this page shows the newest ones.

use std::collections::HashMap;

use axum::{extract::State, http::header, response::IntoResponse};
use podnest_actions::{Target, instance_team};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{
        alerts, environments, projects, servers, services, settings, uptime_checks, usage_samples,
    },
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use utoipa_axum::routes;

use crate::{ApiError, AppState, Caller, Routes};

/// Older numbers belong to something that no longer runs. They are saved once a minute.
const NEWEST_MS: i64 = 3 * 60 * 1000;

pub fn routes() -> Routes {
    Routes::new().read(routes!(read))
}

/// Numbers for Prometheus
///
/// Use an API key with the permission `usage.read` as the bearer token. It has to be switched on
/// first, with the setting `metrics.enabled`.
#[utoipa::path(get, path = "/metrics", operation_id = "read_metrics",
    responses((status = 200, body = String, content_type = "text/plain")))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    if !is_on(&state).await? {
        let message = "The metrics are switched off. An Owner can switch them on in the settings.";
        return Err(ApiError(Error::conflict(message)));
    }
    let mut page = Page::default();
    add_all(&mut page, &state, &caller).await?;
    Ok(([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], page.text()))
}

async fn is_on(state: &AppState) -> Result<bool> {
    let setting = settings::Entity::find()
        .filter(settings::Column::Key.eq("metrics.enabled"))
        .one(state.cx.db.read())
        .await?;
    Ok(setting.and_then(|setting| setting.value).is_some_and(|value| value.0 == true))
}

/// One service, with the labels of its numbers.
struct App {
    target: Target,
    labels: String,
}

async fn add_all(page: &mut Page, state: &AppState, caller: &Caller) -> Result<()> {
    let since = state.cx.clock.now_ms() - NEWEST_MS;
    let usage = state.cx.db.usage();
    let apps = apps(state, caller).await?;
    let readable =
        |id: &String| apps.get(id).filter(|app| caller.access.allows("usage.read", &app.target));
    let servers = servers(state, caller).await?;

    // The oldest come first, so the newest of each app or server stays.
    let samples = usage_samples::Entity::find()
        .filter(usage_samples::Column::At.gte(since))
        .order_by_asc(usage_samples::Column::At);
    let mut newest = HashMap::new();
    for sample in samples.all(usage).await? {
        newest.insert((sample.service_id.clone(), sample.server_id.clone()), sample);
    }
    for sample in newest.values() {
        if let Some(app) = sample.service_id.as_ref().and_then(readable) {
            page.usage("service", &app.labels, sample);
        } else if let Some(labels) = sample.server_id.as_ref().and_then(|id| servers.get(id)) {
            page.usage("server", labels, sample);
        }
    }

    let checks = uptime_checks::Entity::find()
        .filter(uptime_checks::Column::At.gte(since))
        .order_by_asc(uptime_checks::Column::At);
    let checks = checks.all(usage).await?.into_iter();
    let newest: HashMap<_, _> = checks.map(|check| (check.service_id.clone(), check)).collect();
    for (id, check) in &newest {
        let Some(app) = readable(id) else { continue };
        let seconds = check.duration_ms as f64 / 1000.0;
        page.add("service_up", Kind::Gauge, &app.labels, f64::from(u8::from(check.ok)));
        page.add("service_response_seconds", Kind::Gauge, &app.labels, seconds);
    }

    let open = alerts::Entity::find()
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::TeamId.is_in(caller.access.team_ids()));
    for alert in open.all(state.cx.db.read()).await? {
        let whole_team = target(&alert.team_id, None, None);
        let target = match &alert.service_id {
            Some(id) => apps.get(id).map(|app| &app.target),
            None => Some(&whole_team),
        };
        if target.is_some_and(|target| caller.access.allows("alerts.read", target)) {
            let labels = labels(&[
                ("rule", &alert.rule),
                ("service_id", alert.service_id.as_deref().unwrap_or_default()),
                ("server_id", alert.server_id.as_deref().unwrap_or_default()),
            ]);
            page.add("alert_open", Kind::Gauge, &labels, 1.0);
        }
    }
    Ok(())
}

/// The services of the caller's teams, by ID.
async fn apps(state: &AppState, caller: &Caller) -> Result<HashMap<String, App>> {
    let db = state.cx.db.read();
    let projects: HashMap<_, _> = projects::Entity::find()
        .filter(projects::Column::TeamId.is_in(caller.access.team_ids()))
        .filter(projects::Column::DeletedAt.is_null())
        .all(db)
        .await?
        .into_iter()
        .map(|project| (project.id.clone(), project))
        .collect();
    let environments: HashMap<_, _> = environments::Entity::find()
        .filter(environments::Column::DeletedAt.is_null())
        .all(db)
        .await?
        .into_iter()
        .filter(|environment| projects.contains_key(&environment.project_id))
        .map(|environment| (environment.id.clone(), environment))
        .collect();
    let services =
        services::Entity::find().filter(services::Column::DeletedAt.is_null()).all(db).await?;
    let app = |service: services::Model| {
        let environment = environments.get(&service.environment_id)?;
        let project = projects.get(&environment.project_id)?;
        let target = target(&project.team_id, Some(&project.id), Some(&environment.id));
        let labels = labels(&[
            ("service_id", &service.id),
            ("service", &service.name),
            ("project", &project.name),
            ("environment", &environment.name),
        ]);
        Some((service.id, App { target, labels }))
    };
    Ok(services.into_iter().filter_map(app).collect())
}

/// The labels of the servers whose numbers the caller may see, by ID. One that every team can use
/// is looked after by the first team, and only that one sees its numbers.
async fn servers(state: &AppState, caller: &Caller) -> Result<HashMap<String, String>> {
    let db = state.cx.db.read();
    let first = instance_team(db).await?;
    let visible = |server: &servers::Model| {
        let team_id = server.team_id.as_ref().unwrap_or(&first);
        caller.access.allows("usage.read", &target(team_id, None, None))
    };
    let servers = servers::Entity::find().all(db).await?.into_iter().filter(visible);
    let labels = |server: servers::Model| {
        let labels = labels(&[("server_id", &server.id), ("server", &server.name)]);
        (server.id, labels)
    };
    Ok(servers.map(labels).collect())
}

fn target(team_id: &str, project_id: Option<&str>, environment_id: Option<&str>) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: project_id.map(str::to_owned),
        environment_id: environment_id.map(str::to_owned),
        kind: "metric",
        id: None,
    }
}

/// `name="value",…`, with the characters escaped that the format treats specially.
fn labels(labels: &[(&str, &str)]) -> String {
    let label = |(name, value): &(&str, &str)| {
        let value = value.replace('\\', r"\\").replace('"', "\\\"").replace('\n', r"\n");
        format!("{name}=\"{value}\"")
    };
    labels.iter().map(label).collect::<Vec<_>>().join(",")
}

#[derive(Clone, Copy)]
enum Kind {
    Gauge,
    /// Starts again at 0 with a new container, which Prometheus expects.
    Counter,
}

/// The lines by the name of their number, because the format wants them together.
#[derive(Default)]
struct Page(std::collections::BTreeMap<String, (&'static str, Vec<String>)>);

impl Page {
    fn add(&mut self, name: &str, kind: Kind, labels: &str, value: f64) {
        let kind = match kind {
            Kind::Gauge => "gauge",
            Kind::Counter => "counter",
        };
        let name = format!("podnest_{name}");
        let line = format!("{name}{{{labels}}} {value}");
        self.0.entry(name).or_insert((kind, Vec::new())).1.push(line);
    }

    /// `of` is `service` or `server`.
    fn usage(&mut self, of: &str, labels: &str, sample: &usage_samples::Model) {
        let numbers = [
            ("cpu_cores", Kind::Gauge, sample.cpu_milli as f64 / 1000.0),
            ("memory_bytes", Kind::Gauge, sample.memory_bytes as f64),
            ("disk_bytes", Kind::Gauge, sample.disk_bytes as f64),
            ("network_receive_bytes_total", Kind::Counter, sample.net_in as f64),
            ("network_transmit_bytes_total", Kind::Counter, sample.net_out as f64),
        ];
        for (name, kind, value) in numbers {
            self.add(&format!("{of}_{name}"), kind, labels, value);
        }
    }

    fn text(self) -> String {
        let mut text = String::new();
        for (name, (kind, mut lines)) in self.0 {
            lines.sort();
            text += &format!("# TYPE {name} {kind}\n{}\n", lines.join("\n"));
        }
        text
    }
}
