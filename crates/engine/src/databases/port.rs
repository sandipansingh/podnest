//! Finds out whether a port of the server is free, before the database gives up its old container.

use podnest_core::{ContainerSpec, Result};

use super::PUBLIC_PORT;
use crate::host::{ContainerState, Host};

/// Fails if another program on the server uses the port that `spec` opens. Only Docker can tell,
/// so this opens the port for a moment with a container that does nothing.
pub async fn check(
    host: &dyn Host,
    spec: &ContainerSpec,
    now: Option<&ContainerState>,
) -> Result<()> {
    let label = spec.labels.get(PUBLIC_PORT);
    // Its own old container still has it.
    let has_it = now.is_some_and(|now| now.running && now.labels.get(PUBLIC_PORT) == label);
    if label.is_none() || has_it {
        return Ok(());
    }
    let helper = ContainerSpec {
        // No person can give a database a name with a "_".
        name: format!("port_{}", spec.name),
        image: spec.image.clone(),
        command: Some(["sh", "-c", "exit 0"].map(String::from).into()),
        environment_id: spec.environment_id.clone(),
        ports: spec.ports.clone(),
        memory_mb: 64,
        ..Default::default()
    };
    // Left behind if engine was killed during a check.
    host.remove(&helper.name).await?;
    let started = host.start(&helper).await;
    host.remove(&helper.name).await?;
    started.map(|_| ())
}
