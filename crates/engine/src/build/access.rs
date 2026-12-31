//! The login for one private image, and what keeps it to that image.

use std::collections::BTreeSet;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use podnest_actions::areas::deploys::Hidden;
use podnest_core::Secret;
use podnest_integrations::registries::{Login, registry_of};
use serde::Deserialize;
use serde_json::{Map, Value, json};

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
    /// The full name without a version, as BuildKit writes it beside what it keeps.
    pub(super) fn name(&self) -> String {
        let full = full_name(&self.image);
        let name = full.split('@').next().unwrap_or(&full);
        let slash = name.rfind('/').unwrap_or(0);
        name[slash..].find(':').map_or(name, |colon| &name[..slash + colon]).to_owned()
    }

    /// BuildKit's rules for what a build may fetch. The last one that fits counts.
    pub(super) fn policy(&self) -> Vec<u8> {
        let image = format!("docker-image://{}", full_name(&self.image));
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

/// The rules for a Dockerfile that may use these images. Others it can take from everywhere, but
/// not from a registry that gets a login: whoever can push writes the Dockerfile, and must not read
/// everything that the login may.
pub(super) fn policy_for(bases: &[Access]) -> Vec<u8> {
    let mut rules = vec![];
    let registries: BTreeSet<_> = bases.iter().map(|base| registry_of(&base.image)).collect();
    for registry in &registries {
        // Docker's own has several names, and BuildKit gives the login to some of them.
        let host = match registry.as_str() {
            DOCKER_HUB => r"([a-z0-9-]+\.)*docker\.(io|com)".to_owned(),
            registry => escaped(registry),
        };
        // BuildKit also has "docker-image+blob", for one layer of an image.
        let every = format!(r"(?i)^docker-image(\+[a-z]+)?://{host}\.?(:[0-9]+)?/");
        let selector = json!({ "identifier": every, "match_type": "REGEX" });
        rules.push(json!({ "action": "DENY", "selector": selector }));
    }
    if registries.contains(DOCKER_HUB) {
        // Everyone can read these. The second one reads the "# syntax" line.
        rules.push(rule("ALLOW", "docker-image://docker.io/library/*"));
        rules.push(rule("ALLOW", "docker-image://docker.io/docker/dockerfile:*"));
    }
    for name in bases.iter().map(Access::name) {
        rules.push(rule("ALLOW", &format!("docker-image://{name}:*")));
        rules.push(rule("ALLOW", &format!("docker-image://{name}@sha256:*")));
    }
    json!({ "version": 1, "rules": rules }).to_string().into_bytes()
}

fn rule(action: &str, what: &str) -> Value {
    json!({ "action": action, "selector": { "identifier": what } })
}

/// A text that a pattern takes as it is.
fn escaped(text: &str) -> String {
    let one = |c: char| if c.is_ascii_alphanumeric() { c.to_string() } else { format!("\\{c}") };
    text.chars().map(one).collect()
}

/// The logins in the form of Docker's settings file, which `buildctl` also reads from a variable.
/// Only `buildctl` gets it, and hands them to BuildKit when a registry asks.
pub(super) fn login_file<'a>(logins: impl IntoIterator<Item = &'a Login>) -> String {
    let one = |login: &Login| {
        // The old name that Docker still uses for its own registry.
        let registry = match login.registry.as_str() {
            DOCKER_HUB => "https://index.docker.io/v1/",
            registry => registry,
        };
        (registry.to_owned(), json!({ "auth": encoded(login).expose() }))
    };
    let all: Map<String, Value> = logins.into_iter().map(one).collect();
    format!("DOCKER_AUTH_CONFIG={}", json!({ "auths": all }))
}

/// One thing in the builder's cache, as `buildctl du` lists it.
#[derive(Deserialize)]
struct Kept {
    id: String,
    parents: Option<Vec<String>>,
    #[serde(default)]
    description: String,
}

/// What the builder still has of an image, and everything that was made from it. BuildKit deletes
/// nothing that something else is built on.
pub(super) fn kept_of(list: &str, name: &str) -> serde_json::Result<Vec<String>> {
    let list: Option<Vec<Kept>> = serde_json::from_str(list)?;
    let list = list.unwrap_or_default();
    let of_image = |kept: &&Kept| {
        let from = kept.description.strip_prefix("pulled from ");
        let rest = from.and_then(|from| from.strip_prefix(name));
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '@']))
    };
    let mut found: Vec<String> = list.iter().filter(of_image).map(|kept| kept.id.clone()).collect();
    let mut next = 0;
    while let Some(parent) = found.get(next).cloned() {
        for kept in &list {
            let is_child = kept.parents.iter().flatten().any(|id| *id == parent);
            if is_child && !found.contains(&kept.id) {
                found.push(kept.id.clone());
            }
        }
        next += 1;
    }
    Ok(found)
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
    fn the_name_without_a_version_keeps_the_port() {
        let login = Login { registry: "x".into(), username: "x".into(), password: "x".into() };
        for (image, name) in [
            ("nginx", "docker.io/library/nginx"),
            ("127.0.0.1:5000/a/b:1", "127.0.0.1:5000/a/b"),
            ("127.0.0.1:5000/a/b:1@sha256:00", "127.0.0.1:5000/a/b"),
            ("ghcr.io/a@sha256:00", "ghcr.io/a"),
        ] {
            let access = Access { login: login.clone(), image: image.into() };
            assert_eq!(access.name(), name, "{image}");
        }
    }

    #[test]
    fn everything_made_from_an_image_goes_with_it() {
        let list = r#"[
            {"id":"grandchild","parents":["child"],"description":"RUN b"},
            {"id":"child","parents":["top"],"description":"RUN a"},
            {"id":"top","parents":["base"],"description":"pulled from r.io/a/b:1@sha256:00"},
            {"id":"base","parents":null,"description":"pulled from r.io/a/base:1"},
            {"id":"near","description":"pulled from r.io/a/bc:1"}
        ]"#;
        let mut found = kept_of(list, "r.io/a/b").unwrap();
        found.sort();
        assert_eq!(found, ["child", "grandchild", "top"]);
        assert!(kept_of("null", "r.io/a/b").unwrap().is_empty());
        assert!(kept_of("no list", "r.io/a/b").is_err());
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
