//! GitLab, on gitlab.com or a person's own server:
//! <https://docs.gitlab.com/integration/openid_connect_provider/>

use podnest_core::{Error, Result};
use url::Url;

use super::{SignInProvider, oidc::Oidc};
use crate::{Field, Label, Provider, Settings, settings::Read};

const ADDRESS: &str = "https://gitlab.com";

inventory::submit! {
    Provider::<dyn SignInProvider> {
        id: "gitlab",
        name: "GitLab",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "client_id",
                "Application ID",
                "Create an application in GitLab under your profile > Applications. Tick \
                 \"Confidential\" and the scopes openid, profile and email. As its redirect URI, \
                 enter Podnest's full callback address.",
            ),
            Field::secret("client_secret", "Secret", "From the same application."),
            Field::text(
                "url",
                "GitLab address",
                "Only for your own GitLab server, such as https://gitlab.example.com. Leave it \
                 empty for gitlab.com.",
            )
            .optional(),
        ],
        open,
    }
}

fn open(settings: Settings) -> Result<Box<dyn SignInProvider>> {
    Ok(Box::new(Oidc::new("GitLab", address(&settings)?, settings)?))
}

fn address(settings: &Settings) -> Result<Url> {
    if settings.optional("url").is_none() {
        return Url::parse(ADDRESS).map_err(|error| Error::Internal(error.into()));
    }
    let mut url = settings.url("url")?;
    // GitLab calls itself by its address without a slash at the end.
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;

    use super::super::stand_in;
    use super::*;

    fn at(address: &str) -> Settings {
        let mut settings = stand_in::settings();
        settings.insert("url".into(), Secret::from(address));
        settings
    }

    #[tokio::test]
    async fn gitlab_works_against_a_stand_in_and_refuses_forgeries() {
        stand_in::check_oidc("GitLab", |address| {
            crate::open("gitlab", at(address.as_str())).unwrap()
        })
        .await;
    }

    #[test]
    fn the_address_is_gitlab_com_unless_another_is_given() {
        assert_eq!(address(&stand_in::settings()).unwrap().as_str(), "https://gitlab.com/");
        for typed in ["https://a.test/gitlab", "https://a.test/gitlab/"] {
            assert_eq!(address(&at(typed)).unwrap().as_str(), "https://a.test/gitlab");
        }
        assert!(address(&at("a.test")).is_err());
    }
}
