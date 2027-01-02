//! Asks a registry which version of an image it has, without downloading it.

use podnest_core::Result;
use podnest_integrations::{
    network::Reach,
    registries::{self, Login},
};

use crate::host::registry;

/// The digest of the newest image with this name.
pub async fn newest(image: &str, reach: Reach, login: Option<&Login>) -> Result<String> {
    registry::check(image, reach).await?;
    registries::newest(image, reach, login).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nobody_is_asked_where_docker_would_not_go() {
        for (image, first_team) in [("169.254.169.254/a:1", true), ("10.0.0.5/a:1", false)] {
            let error = newest(image, Reach::new(first_team), None).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{image}");
        }
    }
}
