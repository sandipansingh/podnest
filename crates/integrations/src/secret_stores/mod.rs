//! Places that hold secrets outside Podnest.

use async_trait::async_trait;
use podnest_core::{Result, Secret};

automod::dir!("src/secret_stores");
crate::integration!(SecretStores, SecretStore);

#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Reads the newest value of one secret.
    ///
    /// The path is what a person copies from the provider. If one entry there holds several values,
    /// `#` picks one: `shop/production#DATABASE_URL`. Say in the provider's file and in a field's
    /// help text what a path looks like. If nothing is there, the error is `Error::NotFound`, never
    /// an empty secret.
    async fn read(&self, path: &str) -> Result<Secret>;
}
