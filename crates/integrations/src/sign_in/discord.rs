//! Discord: <https://docs.discord.com/developers/topics/oauth2>

use async_trait::async_trait;
use podnest_core::{Error, Result};
use serde::Deserialize;
use url::Url;

use super::{Callback, Profile, SignInProvider, SignInStart, oauth2::OAuth2};
use crate::{Field, Label, Provider, Settings, http::join};

const ADDRESS: &str = "https://discord.com";

inventory::submit! {
    Provider::<dyn SignInProvider> {
        id: "discord",
        name: "Discord",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "client_id",
                "Client ID",
                "Create an application at https://discord.com/developers/applications and open \
                 its page OAuth2. Add Podnest's full callback address there under Redirects.",
            ),
            Field::secret("client_secret", "Client secret", "From the same page."),
        ],
        open: |settings| Ok(Box::new(Discord::new(ADDRESS, settings)?)),
    }
}

struct Discord {
    oauth: OAuth2,
    user: Url,
}

impl Discord {
    fn new(address: &str, settings: Settings) -> Result<Self> {
        let address = Url::parse(address).map_err(|error| Error::Internal(error.into()))?;
        let authorize = join(&address, ["oauth2", "authorize"])?;
        let token = join(&address, ["api", "oauth2", "token"])?;
        Ok(Self {
            oauth: OAuth2::new("Discord", authorize, token, &settings)?,
            user: join(&address, ["api", "v10", "users", "@me"])?,
        })
    }
}

#[async_trait]
impl SignInProvider for Discord {
    async fn start(&self, redirect: &str) -> Result<SignInStart> {
        self.oauth.start(redirect, Some("identify email"))
    }

    async fn finish(&self, callback: &Callback) -> Result<Profile> {
        #[derive(Deserialize)]
        struct User {
            id: String,
            username: Option<String>,
            global_name: Option<String>,
            email: Option<String>,
            #[serde(default)]
            verified: bool,
        }
        let token = self.oauth.exchange(callback).await?;
        let user: User = self.oauth.ask(self.user.clone(), &token).await?;
        if user.id.is_empty() {
            return Err(self.oauth.unclear());
        }
        Ok(Profile {
            subject: user.id,
            email_verified: user.verified && user.email.is_some(),
            email: user.email,
            name: user.global_name.or(user.username),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::super::stand_in::*;
    use super::*;

    fn discord(server: &MockServer) -> Discord {
        Discord::new(&server.uri(), settings()).unwrap()
    }

    /// Signs in as `user`, which is what Discord says about the person.
    async fn sign_in(server: &MockServer, user: Value) -> (Discord, SignInStart, Result<Profile>) {
        let discord = discord(server);
        let start = discord.start(REDIRECT).await.unwrap();
        let answer = json!({ "access_token": "at", "token_type": "Bearer" });
        exchange_once(server, "/api/oauth2/token", &start, answer).await;
        Mock::given(path("/api/v10/users/@me"))
            .and(header("authorization", "Bearer at"))
            .respond_with(ResponseTemplate::new(200).set_body_json(user))
            .mount(server)
            .await;
        let profile = discord.finish(&back(&start)).await;
        (discord, start, profile)
    }

    #[tokio::test]
    async fn discord_works_against_a_stand_in() {
        let server = MockServer::start().await;
        let user = json!({
            "id": "80351110224678912", "username": "ada", "global_name": "Ada",
            "email": "ada@example.com", "verified": true,
        });
        let (discord, start, profile) = sign_in(&server, user).await;
        assert!(start.url.starts_with(&format!("{}/oauth2/authorize?", server.uri())));
        let sent = query(&start);
        assert_eq!(sent["response_type"], "code");
        assert_eq!(sent["client_id"], "podnest");
        assert_eq!(sent["redirect_uri"], REDIRECT);
        assert_eq!(sent["scope"], "identify email");
        assert_eq!(sent["state"], start.kept.state.expose());
        assert_eq!(sent["code_challenge_method"], "S256");
        let expected = Profile {
            subject: "80351110224678912".into(),
            email: Some("ada@example.com".into()),
            email_verified: true,
            name: Some("Ada".into()),
        };
        assert_eq!(profile.unwrap(), expected);

        refuses_a_used_code("Discord", &discord, &start).await;
        refuses_a_wrong_state(&discord).await;
    }

    #[tokio::test]
    async fn an_email_counts_only_if_discord_verified_it() {
        for user in [
            json!({ "id": "1", "username": "ada", "email": "ada@example.com", "verified": false }),
            json!({ "id": "1", "username": "ada", "email": "ada@example.com" }),
            json!({ "id": "1", "username": "ada", "email": null, "verified": true }),
        ] {
            let server = MockServer::start().await;
            let profile = sign_in(&server, user.clone()).await.2.unwrap();
            assert!(!profile.email_verified, "{user}");
            assert_eq!(profile.name.as_deref(), Some("ada"));
        }
    }

    #[tokio::test]
    async fn an_answer_that_names_nobody_is_refused() {
        for user in [json!({}), json!({ "id": "", "username": "ada" }), json!({ "id": null })] {
            let server = MockServer::start().await;
            let error = sign_in(&server, user.clone()).await.2.expect_err(&user.to_string());
            assert!(error.public_message().contains("Discord"), "{error}");
        }
    }

    #[test]
    fn it_opens_with_its_own_address() {
        assert!(crate::open::<dyn SignInProvider>("discord", settings()).is_ok());
    }
}
