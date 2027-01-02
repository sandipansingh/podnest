//! Finds the newest version of Podnest where `podnest-admin update` would download it, without
//! downloading it: the registry of the image says which version is behind `latest`. Nobody signs in,
//! and nothing about this install is sent.

use podnest_core::Result;
use podnest_integrations::{network::Reach, registries};

const LABEL: &str = "org.opencontainers.image.version";

pub(super) async fn newest(image: &str) -> Result<String> {
    // The owner chose the image during the install, so it may be in their own network.
    registries::label(image, Reach::new(true), LABEL).await
}
