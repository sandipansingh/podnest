//! Places that hold ready-made images. Docker Hub, GitHub and others.
//!
//! Docker sends a login to whatever registry the name of an image starts with. So whoever may choose
//! an image could have the login sent to a server of their own. `login_for` stops that, and it is
//! the only way to a login.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};

automod::dir!("src/registries");
crate::integration!(Registries, ImageRegistry);

pub use ask::{check_login, newest, tags};

const DOCKER_HUB: &str = "docker.io";

#[async_trait]
pub trait ImageRegistry: Send + Sync {
    /// What the names of its images start with, such as `ghcr.io` or `registry.example.com:5000`.
    /// It is `docker.io` for Docker Hub, whose images may leave it out.
    fn address(&self) -> &str;

    /// The name and password that Docker sends. They can be short-lived, so ask for new ones before
    /// each download. Call `login_for` instead, which can make the second argument.
    async fn login(&self, _: Checked) -> Result<Login>;
}

/// Says that the image is in this registry. Only `login_for` makes one.
pub struct Checked(());

/// What Docker needs to download from a registry.
#[derive(Clone, Debug, PartialEq)]
pub struct Login {
    /// The only registry that may get it, as in `ImageRegistry::address`.
    pub registry: String,
    pub username: String,
    pub password: Secret,
}

/// The login for downloading one image. Refuses an image from any other registry.
pub async fn login_for(registry: &dyn ImageRegistry, image: &str) -> Result<Login> {
    let (named, address) = (registry_of(image), registry.address());
    if image.is_empty() || named != address {
        let message = format!(
            "This connection is only for images from {address}, and \"{image}\" is not one."
        );
        return Err(Error::invalid("image", message));
    }
    registry.login(Checked(())).await
}

/// The registry in an image's name, as Docker reads it.
pub fn registry_of(image: &str) -> String {
    let first = image.split_once('/').map_or("", |(first, _)| first);
    let is_registry = first.contains(['.', ':'])
        || first == "localhost"
        || first.chars().any(|c| c.is_ascii_uppercase());
    let name = if is_registry { first.to_ascii_lowercase() } else { DOCKER_HUB.to_owned() };
    if name == "index.docker.io" { DOCKER_HUB.to_owned() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Settings, open, providers};

    fn hub() -> Box<dyn ImageRegistry> {
        let settings = [("username", "dana"), ("password", "hunter2")];
        let settings = settings.map(|(id, value)| (id.to_owned(), Secret::from(value)));
        open("docker_hub", Settings::from(settings)).unwrap()
    }

    #[test]
    fn the_registry_is_found_as_docker_does() {
        for image in
            ["nginx", "nginx:1.27", "library/nginx", "docker.io/a/b", "index.docker.io/a/b"]
        {
            assert_eq!(registry_of(image), "docker.io", "{image}");
        }
        for (image, registry) in [
            ("ghcr.io/a/b:1", "ghcr.io"),
            ("localhost/a", "localhost"),
            ("shop:5000/a@sha256:00", "shop:5000"),
            ("GHCR.io/a", "ghcr.io"),
            ("[fd00::1]:5000/a", "[fd00::1]:5000"),
            ("docker.io.thief.example/a", "docker.io.thief.example"),
            ("ghcr.io:443/a", "ghcr.io:443"),
        ] {
            assert_eq!(registry_of(image), registry, "{image}");
        }
    }

    #[tokio::test]
    async fn a_login_is_only_given_for_images_of_its_registry() {
        let hub = hub();
        for image in ["dana/shop", "docker.io/dana/shop:1", "nginx"] {
            let login = login_for(&*hub, image).await.unwrap();
            assert_eq!(
                (login.registry.as_str(), login.username.as_str(), login.password.expose()),
                ("docker.io", "dana", "hunter2")
            );
        }
        for image in [
            "thief.example/shop",
            "ghcr.io/dana/shop",
            "docker.io.thief.example/shop",
            "docker.io:444/dana/shop",
            "docker.io@thief.example/shop",
            "registry-1.docker.io/dana/shop",
            "",
        ] {
            let error = login_for(&*hub, image).await.unwrap_err();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "image"), "{image}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    #[test]
    fn every_registry_that_people_ask_for_is_there() {
        let mut found: Vec<_> = providers::<dyn ImageRegistry>().map(|p| p.id).collect();
        found.sort_unstable();
        assert_eq!(
            found,
            ["amazon_ecr", "azure", "docker_hub", "github", "gitlab", "google", "plain"]
        );
    }
}
