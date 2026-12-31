//! Tells `web` what the containers of a project do now.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use podnest_actions::areas::compose::{PartNow, PartState};

use super::{COMPOSE, plan::is_beside, run::containers};
use crate::{
    host::{ContainerState, Health},
    monitoring::Hosts,
};

/// `GET /compose/{server}/{service}` gives a list of `PartNow`. `web` decides who may ask.
pub fn routes(servers: Arc<dyn Hosts>) -> Router {
    Router::new().route("/compose/{server}/{service}", get(parts)).with_state(servers)
}

async fn parts(
    State(servers): State<Arc<dyn Hosts>>,
    Path((server, service)): Path<(String, String)>,
) -> Result<Json<Vec<PartNow>>, StatusCode> {
    let own = async { containers(&*servers.host(&server).await?).await }.await;
    let own = own.map_err(|error| {
        tracing::warn!("the containers of {service} cannot be read: {error}");
        StatusCode::SERVICE_UNAVAILABLE
    })?;
    let mut parts: Vec<_> = own.get(&service).into_iter().flatten().filter_map(part).collect();
    parts.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(parts))
}

fn part(container: &ContainerState) -> Option<PartNow> {
    if is_beside(container) {
        // Until it takes over, the one that visitors see counts.
        return None;
    }
    Some(PartNow {
        name: container.labels.get(COMPOSE)?.clone(),
        state: state(container),
        exit_code: container.exit_code,
        restarts: container.restarts,
    })
}

pub(crate) fn state(container: &ContainerState) -> PartState {
    match (container.restarting, container.running, container.health) {
        (true, ..) => PartState::Restarting,
        (_, true, Some(Health::Starting)) => PartState::Starting,
        (_, true, Some(Health::Unhealthy)) => PartState::Unhealthy,
        (_, true, _) => PartState::Running,
        // Made, but not started yet.
        _ if container.exit_code.is_none() => PartState::Starting,
        _ if container.exit_code == Some(0) => PartState::Finished,
        _ => PartState::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_container_has_one_state() {
        let of = |running, restarting, exit_code, health| {
            state(&ContainerState {
                running,
                restarting,
                exit_code,
                health,
                ..ContainerState::default()
            })
        };
        assert_eq!(of(true, false, None, None), PartState::Running);
        assert_eq!(of(true, false, None, Some(Health::Healthy)), PartState::Running);
        assert_eq!(of(true, false, None, Some(Health::Starting)), PartState::Starting);
        assert_eq!(of(true, false, None, Some(Health::Unhealthy)), PartState::Unhealthy);
        // Docker says of a container that waits for its next start that it runs.
        assert_eq!(of(true, true, Some(1), None), PartState::Restarting);
        assert_eq!(of(false, false, None, None), PartState::Starting);
        assert_eq!(of(false, false, Some(0), None), PartState::Finished);
        assert_eq!(of(false, false, Some(3), None), PartState::Failed);
    }
}
