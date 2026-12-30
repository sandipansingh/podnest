//! Microsoft, for work, school and personal accounts:
//! <https://learn.microsoft.com/en-us/entra/identity-platform/v2-protocols-oidc>
//!
//! Its email address is never verified: the administrator of a directory can write any address
//! into an account. So a person is known by `subject` only. See `email` in
//! <https://learn.microsoft.com/en-us/entra/identity-platform/optional-claims-reference>

use async_trait::async_trait;
use podnest_core::{Error, Result};
use url::Url;

use super::{Callback, Profile, SignInProvider, SignInStart, oidc::Oidc};
use crate::{Field, Label, Provider, Settings, http::join, settings::Read};

const LOGIN: &str = "https://login.microsoftonline.com";

inventory::submit! {
    Provider::<dyn SignInProvider> {
        id: "microsoft",
        name: "Microsoft",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "tenant_id",
                "Directory (tenant) ID",
                "On the overview page of the app you registered in Microsoft Entra. Only people of \
                 this directory can sign in. The ID 9188040d-6c67-4c5b-b112-36a304b66dad lets in \
                 everybody with a personal Microsoft account.",
            ),
            Field::text(
                "client_id",
                "Application (client) ID",
                "From the same page. Add Podnest's callback address to the app as a redirect URI of \
                 the type \"Web\".",
            ),
            Field::secret(
                "client_secret",
                "Client secret",
                "Under Certificates & secrets. Copy the value, not the secret ID.",
            ),
        ],
        open: |settings| {
            let login = Url::parse(LOGIN).map_err(|error| Error::Internal(error.into()))?;
            Ok(Box::new(Microsoft::new(login, settings)?))
        },
    }
}

struct Microsoft(Oidc);

impl Microsoft {
    fn new(login: Url, settings: Settings) -> Result<Self> {
        // Names like "common" would let in everybody with a Microsoft account by accident. The name of a domain
        // does not work either, because Microsoft signs with the ID.
        let tenant = settings.need("tenant_id")?.expose().trim().to_lowercase();
        if !is_id(&tenant) {
            return Err(Error::invalid(
                "tenant_id",
                "This must be the ID of one directory, such as \
                 11111111-2222-3333-4444-555555555555.",
            ));
        }
        let issuer = join(&login, [tenant.as_str(), "v2.0"])?;
        Ok(Self(Oidc::new("Microsoft", issuer, settings)?))
    }
}

fn is_id(text: &str) -> bool {
    let parts: Vec<_> = text.split('-').collect();
    parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12])
        && parts.concat().bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[async_trait]
impl SignInProvider for Microsoft {
    async fn start(&self, redirect: &str) -> Result<SignInStart> {
        self.0.start(redirect).await
    }

    async fn finish(&self, callback: &Callback) -> Result<Profile> {
        Ok(Profile { email_verified: false, ..self.0.finish(callback).await? })
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;

    use super::*;
    use crate::sign_in::google::stand_in::{
        REDIRECT, StandIn, back, query, refuses_what_is_not_right, settings,
    };

    const TENANT: &str = "11111111-2222-3333-4444-555555abcdef";

    fn with_tenant(tenant: &str) -> Settings {
        let mut settings = settings();
        settings.insert("tenant_id".into(), Secret::from(tenant));
        settings
    }

    fn open(stand_in: &StandIn) -> Box<dyn SignInProvider> {
        Box::new(Microsoft::new(stand_in.url(), with_tenant(TENANT)).unwrap())
    }

    #[tokio::test]
    async fn microsoft_works_against_a_stand_in() {
        let stand_in = StandIn::start(&format!("/{TENANT}/v2.0")).await;
        let microsoft = open(&stand_in);
        let start = microsoft.start(REDIRECT).await.unwrap();
        assert_eq!(query(&start.url, "client_id"), "podnest");
        assert_eq!(query(&start.url, "scope"), "openid email profile");

        // The token claims a verified email, but Microsoft does not check it.
        stand_in.hand_out(&start, stand_in.token()).await;
        let expected = Profile {
            subject: "user-1".into(),
            email: Some("ada@gmail.com".into()),
            email_verified: false,
            name: None,
        };
        assert_eq!(microsoft.finish(&back(&start)).await.unwrap(), expected);
    }

    #[tokio::test]
    async fn microsoft_refuses_what_is_not_right() {
        refuses_what_is_not_right(&format!("/{TENANT}/v2.0"), "Microsoft", open).await;
    }

    #[test]
    fn microsoft_needs_the_id_of_one_directory() {
        let open =
            |tenant: &str| crate::open::<dyn SignInProvider>("microsoft", with_tenant(tenant));
        assert!(open(TENANT).is_ok());
        assert!(open(&format!(" {} ", TENANT.to_uppercase())).is_ok());
        // With the first three, anybody with a Microsoft account could sign in.
        for bad in ["common", "organizations", "consumers", "contoso.com", "../x", &TENANT[1..]] {
            let error = open(bad).err().expect(bad);
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "tenant_id"));
        }
    }
}
