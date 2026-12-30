//! Places that rent out servers.

use async_trait::async_trait;
use podnest_core::Result;

automod::dir!("src/clouds");
crate::integration!(Clouds, CloudProvider);

#[async_trait]
pub trait CloudProvider: Send + Sync {
    /// What a person can choose from. Leave out what can no longer be ordered.
    async fn options(&self) -> Result<CloudOptions>;

    /// Orders a server and returns at once, usually while it is still starting.
    ///
    /// This costs the person money. Never send the order again by itself after an error, because
    /// the first one may have worked.
    async fn create(&self, server: &NewServer) -> Result<CloudServer>;

    /// If the server is gone, the error is `Error::NotFound`.
    async fn state(&self, id: &str) -> Result<CloudServer>;

    /// Deletes the server and its disk. It is no error if it is already gone.
    async fn remove(&self, id: &str) -> Result<()>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudOptions {
    pub locations: Vec<Choice>,
    pub sizes: Vec<CloudSize>,
    /// Only Ubuntu and Debian, because Podnest runs on those.
    pub images: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudSize {
    pub id: String,
    pub name: String,
    pub cpus: u32,
    pub memory_mb: u64,
    pub disk_gb: u64,
    pub arm: bool,
    /// Where it can be ordered.
    pub offers: Vec<Offer>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// The id of the location.
    pub location: String,
    /// The price without tax and its currency, such as `3.79 EUR`. Empty if it is not known.
    pub monthly_price: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewServer {
    /// Only `a-z`, `0-9` and `-`.
    pub name: String,
    pub location: String,
    pub size: String,
    pub image: String,
    /// One line such as `ssh-ed25519 AAAA... podnest`. It must let `root` sign in.
    pub ssh_public_key: String,
    /// A script or cloud-init file that runs on the first start.
    pub start_script: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudServer {
    /// The provider's own id for it.
    pub id: String,
    pub name: String,
    pub state: CloudState,
    /// Empty until the provider has given it one.
    pub ipv4: Option<String>,
    /// The address of the server itself, not its whole network.
    pub ipv6: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudState {
    /// Not usable yet, or changing.
    Starting,
    Running,
    Stopped,
}
