//! Any registry that takes a user name and a password, such as Harbor, Quay, Gitea or one's own:
//! <https://distribution.github.io/distribution/spec/api/>
//!
//! `Plain` is also what most of the others here are.

use async_trait::async_trait;
use podnest_core::{Error, Result};

use super::{Checked, ImageRegistry, Login, registry_of};
use crate::{Field, Label, Provider, Settings, settings::Read};

inventory::submit! {
    Provider::<dyn ImageRegistry> {
        id: "plain",
        name: "Other registry",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "address",
                "Address",
                "What the names of your images start with, such as registry.example.com or \
                 registry.example.com:5000.",
            ),
            Field::text(
                "username",
                "User name",
                "The name with which you sign in to the registry.",
            ),
            Field::secret(
                "password",
                "Password or token",
                "Best a token that may only read, if the registry has them.",
            ),
        ],
        open: |settings| {
            let address = address(&settings, "address")?;
            Ok(Box::new(Plain::new(address, &settings)?))
        },
    }
}

/// A registry that takes what a person filled in, as it is.
pub(super) struct Plain(Login);

impl Plain {
    pub(super) fn new(registry: String, settings: &Settings) -> Result<Self> {
        let username = settings.need("username")?.expose().trim().to_owned();
        // Docker sends both as one text, with a colon in between.
        if username.contains(|c: char| c == ':' || c.is_control()) {
            let message = "A user name cannot have a colon or a line break.";
            return Err(Error::invalid("username", message));
        }
        let password = settings.need("password")?.expose().trim().into();
        Ok(Self(Login { registry, username, password }))
    }
}

#[async_trait]
impl ImageRegistry for Plain {
    fn address(&self) -> &str {
        &self.0.registry
    }

    async fn login(&self, _: Checked) -> Result<Login> {
        Ok(self.0.clone())
    }
}

/// Reads the address of a registry. People also paste a web address or the name of an image.
pub(super) fn address(settings: &Settings, field: &str) -> Result<String> {
    let typed = settings.need(field)?.expose().trim().to_ascii_lowercase();
    let text = typed.strip_prefix("https://").or_else(|| typed.strip_prefix("http://"));
    let text = text.unwrap_or(&typed);
    let host = text.split('/').next().unwrap_or_default();
    // Without a dot or a port, Docker reads it as a name on Docker Hub.
    let fine = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
    if !host.contains(['.', ':']) || !host.chars().all(fine) || host.starts_with(['-', '.', ':']) {
        let message = "Enter only what the names of your images start with, such as \
                       registry.example.com.";
        return Err(Error::invalid(field, message));
    }
    Ok(registry_of(&format!("{host}/")))
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;

    use super::*;
    use crate::{open, registries::login_for};

    fn settings(values: &[(&str, &str)]) -> Settings {
        values.iter().map(|(id, value)| ((*id).to_owned(), Secret::from(*value))).collect()
    }

    fn plain(address: &str) -> Result<Box<dyn ImageRegistry>> {
        let values = [("address", address), ("username", " dana "), ("password", "hunter2\n")];
        open("plain", settings(&values))
    }

    #[tokio::test]
    async fn what_was_filled_in_is_the_login() {
        let registry = plain("registry.example.com:5000").unwrap();
        let login = login_for(&*registry, "registry.example.com:5000/shop:1").await.unwrap();
        let expected = Login {
            registry: "registry.example.com:5000".into(),
            username: "dana".into(),
            password: "hunter2".into(),
        };
        assert_eq!(login, expected);
        assert!(login_for(&*registry, "registry.example.com/shop:1").await.is_err());
    }

    #[test]
    fn an_address_is_understood_however_it_is_copied() {
        for (typed, address) in [
            (" registry.example.com ", "registry.example.com"),
            ("https://Registry.Example.com/", "registry.example.com"),
            ("http://10.0.0.5:5000", "10.0.0.5:5000"),
            ("registry.example.com/team/shop", "registry.example.com"),
            ("[fd00::1]:5000", "[fd00::1]:5000"),
            ("index.docker.io", "docker.io"),
        ] {
            assert_eq!(plain(typed).unwrap().address(), address, "{typed}");
        }
    }

    #[test]
    fn a_wrong_address_is_explained() {
        for typed in [
            "shop",
            "https://",
            "a b.example",
            "dana:pw@registry.example.com",
            "x.example?a",
            "-x.y",
        ] {
            let error = plain(typed).err().unwrap();
            assert!(
                matches!(&error, Error::Invalid { field, .. } if field == "address"),
                "{typed}"
            );
        }
    }

    #[test]
    fn a_name_that_docker_cannot_send_is_explained() {
        for name in ["da:na", "da\nna"] {
            let values = [("address", "a.example"), ("username", name), ("password", "x")];
            let error = open::<dyn ImageRegistry>("plain", settings(&values)).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "username"));
        }
    }
}
