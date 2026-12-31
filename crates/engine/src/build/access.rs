//! The login for one private image, and what keeps it to that image.

use base64::prelude::{BASE64_STANDARD, Engine as _};
use podnest_actions::areas::deploys::Hidden;
use podnest_core::Secret;
use podnest_integrations::registries::{Login, registry_of};
use serde_json::json;

const DOCKER_HUB: &str = "docker.io";

/// A build with it downloads nothing but this image. An image can have ONBUILD lines, which run in
/// the build of whoever takes it. Without the limit, they could copy the files of every other image
/// that the login may read.
#[derive(Clone)]
pub struct Access {
    pub login: Login,
    pub image: String,
}

impl Access {
    /// The login in the form of Docker's settings file, which `buildctl` also reads from a
    /// variable. Only `buildctl` gets it, and hands it to BuildKit when a registry asks.
    pub(super) fn login_file(&self) -> String {
        // The old name that Docker still uses for its own registry.
        let registry = match self.login.registry.as_str() {
            DOCKER_HUB => "https://index.docker.io/v1/",
            registry => registry,
        };
        let file = json!({ "auths": { registry: { "auth": encoded(&self.login).expose() } } });
        format!("DOCKER_AUTH_CONFIG={file}")
    }

    /// BuildKit's rules for what a build may fetch. The last one that fits counts.
    pub(super) fn policy(&self) -> Vec<u8> {
        let image = format!("docker-image://{}", full_name(&self.image));
        let rule = |action: &str, what: &str| json!({ "action": action, "selector": { "identifier": what } });
        let rules = [
            rule("DENY", "*"),
            rule("ALLOW", "local://*"),
            rule("ALLOW", &image),
            // BuildKit adds the digest once it knows it.
            rule("ALLOW", &format!("{image}@sha256:*")),
        ];
        json!({ "version": 1, "rules": rules }).to_string().into_bytes()
    }
}

/// Takes the login out of what a registry says, because it can repeat what it got.
pub fn hidden(login: &Login) -> Hidden {
    Hidden::new(secrets(login))
}

pub(super) fn secrets(login: &Login) -> [Secret; 2] {
    [login.password.clone(), encoded(login)]
}

/// As a registry gets it.
fn encoded(login: &Login) -> Secret {
    let both = format!("{}:{}", login.username, login.password.expose());
    BASE64_STANDARD.encode(both).as_str().into()
}

/// The name with everything that Docker adds by itself.
fn full_name(image: &str) -> String {
    let (registry, rest) = match image.split_once('/') {
        Some((first, rest)) if registry_of(image) != DOCKER_HUB => (first, rest),
        Some(("docker.io" | "index.docker.io", rest)) => (DOCKER_HUB, rest),
        _ => (DOCKER_HUB, image),
    };
    let library = if registry == DOCKER_HUB && !rest.contains('/') { "library/" } else { "" };
    let last = rest.rsplit('/').next().unwrap_or(rest);
    let tag = if last.contains([':', '@']) { "" } else { ":latest" };
    format!("{registry}/{library}{rest}{tag}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_completed_as_docker_does() {
        for (image, full) in [
            ("nginx", "docker.io/library/nginx:latest"),
            ("nginx:1.27", "docker.io/library/nginx:1.27"),
            ("dana/shop", "docker.io/dana/shop:latest"),
            ("docker.io/nginx", "docker.io/library/nginx:latest"),
            ("index.docker.io/dana/shop:2", "docker.io/dana/shop:2"),
            ("ghcr.io/shop", "ghcr.io/shop:latest"),
            ("127.0.0.1:5000/a/b", "127.0.0.1:5000/a/b:latest"),
            ("ghcr.io/a/b@sha256:00", "ghcr.io/a/b@sha256:00"),
        ] {
            assert_eq!(full_name(image), full, "{image}");
        }
    }

    #[test]
    fn what_a_registry_got_is_hidden_in_every_form() {
        let login = Login {
            registry: "ghcr.io".into(),
            username: "dana".into(),
            password: "hunter2".into(),
        };
        assert_eq!(hidden(&login).hide("a hunter2 b ZGFuYTpodW50ZXIy c"), "a *** b *** c");
    }
}
