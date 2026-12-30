//! Infomaniak, which is OpenID Connect at a fixed address:
//! <https://login.infomaniak.com/.well-known/openid-configuration>

use podnest_core::{Error, Result};
use url::Url;

use super::{SignInProvider, oidc::Oidc};
use crate::{Field, Label, Provider, Settings};

const ADDRESS: &str = "https://login.infomaniak.com";

inventory::submit! {
    Provider::<dyn SignInProvider> {
        id: "infomaniak",
        name: "Infomaniak",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "client_id",
                "Client ID",
                "Create an application of the type web in the Infomaniak Manager, under your \
                 profile > Applications. As its redirect URL, enter Podnest's full callback \
                 address.",
            ),
            Field::secret(
                "client_secret",
                "Client secret",
                "From the same application. Infomaniak shows it only once.",
            ),
        ],
        open: |settings| open_at(ADDRESS, settings),
    }
}

fn open_at(address: &str, settings: Settings) -> Result<Box<dyn SignInProvider>> {
    let issuer = Url::parse(address).map_err(|error| Error::Internal(error.into()))?;
    Ok(Box::new(Oidc::new("Infomaniak", issuer, settings)?))
}

#[cfg(test)]
mod tests {
    use super::super::stand_in;
    use super::*;

    #[tokio::test]
    async fn infomaniak_works_against_a_stand_in_and_refuses_forgeries() {
        stand_in::check_oidc("Infomaniak", |address| {
            open_at(address.as_str(), stand_in::settings()).unwrap()
        })
        .await;
    }

    #[test]
    fn it_opens_with_its_own_address() {
        assert!(crate::open::<dyn SignInProvider>("infomaniak", stand_in::settings()).is_ok());
    }
}
