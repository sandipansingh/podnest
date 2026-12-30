//! Bitbucket Cloud: <https://support.atlassian.com/bitbucket-cloud/docs/use-oauth-on-bitbucket-cloud/>
//!
//! Atlassian said that Bitbucket has no PKCE (BCLOUD-23469). Podnest sends it all the same: a
//! provider has to ignore what it does not know, and it protects as soon as Bitbucket has it. Until
//! then, somebody who steals an unused code could use it in a sign-in of their own.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use serde::Deserialize;
use url::Url;

use super::{Callback, Profile, SignInProvider, SignInStart, oauth2::OAuth2};
use crate::{Field, Label, Provider, Settings, http::join};

const ADDRESS: &str = "https://bitbucket.org";
const API: &str = "https://api.bitbucket.org";

inventory::submit! {
    Provider::<dyn SignInProvider> {
        id: "bitbucket",
        name: "Bitbucket",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "client_id",
                "Key",
                "Add an OAuth consumer in Bitbucket under Workspace settings > OAuth consumers. \
                 As its callback URL, enter Podnest's full callback address, not only the start \
                 of it, because Bitbucket accepts every address below. Give it the permissions \
                 Email and Read under Account.",
            ),
            Field::secret("client_secret", "Secret", "From the same consumer."),
        ],
        open: |settings| Ok(Box::new(Bitbucket::new(ADDRESS, API, settings)?)),
    }
}

struct Bitbucket {
    oauth: OAuth2,
    user: Url,
    emails: Url,
}

impl Bitbucket {
    fn new(address: &str, api: &str, settings: Settings) -> Result<Self> {
        let parse = |url| Url::parse(url).map_err(|error| Error::Internal(error.into()));
        let (address, api) = (parse(address)?, parse(api)?);
        let authorize = join(&address, ["site", "oauth2", "authorize"])?;
        let token = join(&address, ["site", "oauth2", "access_token"])?;
        Ok(Self {
            oauth: OAuth2::new("Bitbucket", authorize, token, &settings)?,
            user: join(&api, ["2.0", "user"])?,
            emails: join(&api, ["2.0", "user", "emails"])?,
        })
    }
}

#[async_trait]
impl SignInProvider for Bitbucket {
    async fn start(&self, redirect: &str) -> Result<SignInStart> {
        // The consumer has its own list of permissions, and Bitbucket knows no other.
        self.oauth.start(redirect, None)
    }

    async fn finish(&self, callback: &Callback) -> Result<Profile> {
        #[derive(Deserialize)]
        struct User {
            uuid: String,
            display_name: Option<String>,
        }
        #[derive(Deserialize)]
        struct Emails {
            values: Vec<Email>,
        }
        #[derive(Deserialize)]
        struct Email {
            email: String,
            #[serde(default)]
            is_primary: bool,
            #[serde(default)]
            is_confirmed: bool,
        }
        let token = self.oauth.exchange(callback).await?;
        let user: User = self.oauth.ask(self.user.clone(), &token).await?;
        if user.uuid.is_empty() {
            return Err(self.oauth.unclear());
        }
        let emails: Emails = self.oauth.ask(self.emails.clone(), &token).await?;
        let email = emails.values.into_iter().find(|email| email.is_primary);
        Ok(Profile {
            subject: user.uuid,
            email_verified: email.as_ref().is_some_and(|email| email.is_confirmed),
            email: email.map(|email| email.email),
            name: user.display_name,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::super::stand_in::*;
    use super::*;

    const UUID: &str = "{a1b2}";

    /// Signs in as a person with these email addresses.
    async fn sign_in(
        server: &MockServer,
        user: Value,
        emails: Value,
    ) -> (Bitbucket, SignInStart, Result<Profile>) {
        let bitbucket = Bitbucket::new(&server.uri(), &server.uri(), settings()).unwrap();
        let start = bitbucket.start(REDIRECT).await.unwrap();
        let answer = json!({ "access_token": "at", "token_type": "bearer" });
        exchange_once(server, "/site/oauth2/access_token", &start, answer).await;
        for (at, answer) in [("/2.0/user", user), ("/2.0/user/emails", json!({ "values": emails }))]
        {
            Mock::given(path(at))
                .and(header("authorization", "Bearer at"))
                .respond_with(ResponseTemplate::new(200).set_body_json(answer))
                .mount(server)
                .await;
        }
        let profile = bitbucket.finish(&back(&start)).await;
        (bitbucket, start, profile)
    }

    fn ada() -> Value {
        json!({ "uuid": UUID, "display_name": "Ada", "username": "ada" })
    }

    #[tokio::test]
    async fn bitbucket_works_against_a_stand_in() {
        let server = MockServer::start().await;
        let emails = json!([
            { "email": "old@example.com", "is_primary": false, "is_confirmed": true },
            { "email": "ada@example.com", "is_primary": true, "is_confirmed": true },
        ]);
        let (bitbucket, start, profile) = sign_in(&server, ada(), emails).await;
        assert!(start.url.starts_with(&format!("{}/site/oauth2/authorize?", server.uri())));
        let sent = query(&start);
        assert_eq!(sent["response_type"], "code");
        assert_eq!(sent["client_id"], "podnest");
        assert_eq!(sent["redirect_uri"], REDIRECT);
        assert_eq!(sent["state"], start.kept.state.expose());
        // The consumer itself says what is allowed.
        assert!(!sent.contains_key("scope"));
        let expected = Profile {
            subject: UUID.into(),
            email: Some("ada@example.com".into()),
            email_verified: true,
            name: Some("Ada".into()),
        };
        assert_eq!(profile.unwrap(), expected);

        refuses_a_used_code("Bitbucket", &bitbucket, &start).await;
        refuses_a_wrong_state(&bitbucket).await;
    }

    #[tokio::test]
    async fn an_email_counts_only_if_bitbucket_confirmed_it() {
        for emails in [
            json!([{ "email": "ada@example.com", "is_primary": true, "is_confirmed": false }]),
            json!([{ "email": "ada@example.com", "is_primary": true }]),
            json!([
                { "email": "ada@example.com", "is_primary": true, "is_confirmed": false },
                { "email": "old@example.com", "is_primary": false, "is_confirmed": true },
            ]),
            json!([]),
        ] {
            let server = MockServer::start().await;
            let profile = sign_in(&server, ada(), emails.clone()).await.2.unwrap();
            assert!(!profile.email_verified, "{emails}");
            assert_ne!(profile.email.as_deref(), Some("old@example.com"));
        }
    }

    #[tokio::test]
    async fn an_answer_that_names_nobody_is_refused() {
        for user in [json!({}), json!({ "uuid": "" }), json!({ "username": "ada" })] {
            let server = MockServer::start().await;
            let result = sign_in(&server, user.clone(), json!([])).await.2;
            let error = result.expect_err(&user.to_string());
            assert!(error.public_message().contains("Bitbucket"), "{error}");
        }
    }

    #[test]
    fn it_opens_with_its_own_address() {
        assert!(crate::open::<dyn SignInProvider>("bitbucket", settings()).is_ok());
    }
}
