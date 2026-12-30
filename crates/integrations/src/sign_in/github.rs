//! GitHub. It has its own way to sign in, not OpenID Connect:
//! <https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/authorizing-oauth-apps>

use async_trait::async_trait;
use openidconnect::{CsrfToken, PkceCodeChallenge};
use podnest_core::{Error, Result, Secret};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde::{Deserialize, de::DeserializeOwned};
use url::{Url, form_urlencoded};

use super::{Callback, Kept, Profile, SignInProvider, SignInStart};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

const SITE: &str = "https://github.com";
const API: &str = "https://api.github.com";
const API_VERSION: &str = "2026-03-10";

inventory::submit! {
    Provider::<dyn SignInProvider> {
        id: "github",
        name: "GitHub",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "client_id",
                "Client ID",
                "On GitHub, under Settings, Developer settings, OAuth Apps, register an app with \
                 Podnest's callback address.",
            ),
            Field::secret("client_secret", "Client secret", "Generate one in the same app."),
        ],
        open: |settings| {
            let url = |text| Url::parse(text).map_err(|error| Error::Internal(error.into()));
            Ok(Box::new(GitHub::new(url(SITE)?, url(API)?, settings)?))
        },
    }
}

struct GitHub {
    http: Http,
    site: Url,
    api: Url,
    client_id: String,
    client_secret: Secret,
}

impl GitHub {
    fn new(site: Url, api: Url, settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("GitHub", &settings)?,
            site,
            api,
            client_id: settings.need("client_id")?.expose().to_owned(),
            client_secret: settings.need("client_secret")?,
        })
    }
}

/// GitHub answers with a 200 even if it refuses, and then with `error`.
#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    access_token: Secret,
    error: Option<String>,
}

#[derive(Deserialize)]
struct User {
    id: u64,
    name: Option<String>,
}

#[derive(Deserialize)]
struct Email {
    email: String,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    verified: bool,
}

impl GitHub {
    /// Swaps the code for a token. GitHub does that once, and only with the right `verifier`.
    async fn token(&self, callback: &Callback) -> Result<Secret> {
        let form = form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &self.client_id)
            .append_pair("client_secret", self.client_secret.expose())
            .append_pair("code", callback.code().expose())
            .append_pair("code_verifier", callback.kept().verifier.expose())
            .append_pair("redirect_uri", &callback.kept().redirect)
            .finish();
        let request = self
            .http
            .post(join(&self.site, ["login", "oauth", "access_token"])?)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form);
        let answer: Answer = self.http.json(request).await?;
        match answer.error.as_deref() {
            None if !answer.access_token.expose().is_empty() => Ok(answer.access_token),
            Some("incorrect_client_credentials") => {
                Err(self.http.error("does not know this client ID and client secret."))
            }
            Some("redirect_uri_mismatch") => {
                Err(self.http.error("expects another callback address. Correct it in the app."))
            }
            _ => Err(self.http.error("did not accept this sign-in. Please start again.")),
        }
    }

    async fn ask<T: DeserializeOwned>(&self, token: &Secret, path: &[&str]) -> Result<T> {
        let request = self
            .http
            .get(join(&self.api, path.iter().copied())?)
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .query(&[("per_page", "100")])
            .bearer_auth(token.expose());
        self.http.json(request).await
    }
}

#[async_trait]
impl SignInProvider for GitHub {
    async fn start(&self, redirect: &str) -> Result<SignInStart> {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let state = CsrfToken::new_random();
        let mut url = join(&self.site, ["login", "oauth", "authorize"])?;
        url.query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", redirect)
            .append_pair("scope", "user:email")
            .append_pair("state", state.secret())
            .append_pair("code_challenge", challenge.as_str())
            .append_pair("code_challenge_method", "S256");
        Ok(SignInStart {
            url: url.into(),
            kept: Kept {
                state: Secret::from(state.secret().as_str()),
                // GitHub has none. The code is tied to this sign-in by PKCE.
                nonce: Secret::default(),
                verifier: Secret::from(verifier.secret().as_str()),
                redirect: redirect.to_owned(),
            },
        })
    }

    async fn finish(&self, callback: &Callback) -> Result<Profile> {
        let token = self.token(callback).await?;
        let user: User = self.ask(&token, &["user"]).await?;
        // `user` has an email too, but without saying whether it is verified.
        let emails: Vec<Email> =
            self.ask(&token, &["user", "emails"]).await.map_err(|error| match error {
                Error::NotFound { .. } => self.http.error(
                    "did not show the email address. Start again and allow Podnest to read it.",
                ),
                error => error,
            })?;
        let email = emails.into_iter().find(|email| email.primary);
        Ok(Profile {
            subject: user.id.to_string(),
            email_verified: email.as_ref().is_some_and(|email| email.verified),
            email: email.map(|email| email.email),
            name: user.name,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::*};

    use super::*;
    use crate::sign_in::google::stand_in::{REDIRECT, back, is_for, query, settings};

    fn github(server: &MockServer) -> GitHub {
        let url = Url::parse(&server.uri()).unwrap();
        GitHub::new(url.clone(), url, settings()).unwrap()
    }

    /// Hands out a token once, for the code of this sign-in only. GitHub refuses with a 200.
    async fn hand_out(server: &MockServer, start: &SignInStart) {
        let (start, used) = (start.clone(), AtomicBool::new(false));
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .and(header("accept", "application/json"))
            .and(body_string_contains("client_id=podnest&client_secret=hunter2"))
            .respond_with(move |request: &Request| {
                let right = is_for(request, &start) && !used.swap(true, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(match right {
                    true => json!({ "access_token": "gho_1", "token_type": "bearer" }),
                    false => json!({
                        "error": "bad_verification_code",
                        "error_description": "The code passed is incorrect or expired.",
                    }),
                })
            })
            .mount(server)
            .await;
    }

    async fn api(server: &MockServer, place: &str, status: u16, body: Value) {
        Mock::given(method("GET"))
            .and(path(place))
            .and(header("authorization", "Bearer gho_1"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    /// Signs in a person with these addresses.
    async fn sign_in(status: u16, emails: Value) -> Result<Profile> {
        let server = MockServer::start().await;
        let github = github(&server);
        let start = github.start(REDIRECT).await.unwrap();
        hand_out(&server, &start).await;
        // The public address on the profile is only what the person typed there.
        let user = json!({ "id": 42, "login": "ada", "name": "Ada", "email": "boss@example.com" });
        api(&server, "/user", 200, user).await;
        api(&server, "/user/emails", status, emails).await;
        github.finish(&back(&start)).await
    }

    #[tokio::test]
    async fn github_works_against_a_stand_in() {
        let server = MockServer::start().await;
        let start = github(&server).start(REDIRECT).await.unwrap();
        assert!(start.url.starts_with(&format!("{}/login/oauth/authorize?", server.uri())));
        assert_eq!(query(&start.url, "client_id"), "podnest");
        assert_eq!(query(&start.url, "redirect_uri"), REDIRECT);
        assert_eq!(query(&start.url, "scope"), "user:email");
        assert_eq!(query(&start.url, "state"), start.kept.state.expose());
        assert_eq!(query(&start.url, "code_challenge_method"), "S256");
        assert!(!start.url.contains(start.kept.verifier.expose()));

        let emails = json!([
            { "email": "old@example.com", "primary": false, "verified": true },
            { "email": "ada@example.com", "primary": true, "verified": true },
        ]);
        let expected = Profile {
            subject: "42".into(),
            email: Some("ada@example.com".into()),
            email_verified: true,
            name: Some("Ada".into()),
        };
        assert_eq!(sign_in(200, emails).await.unwrap(), expected);
    }

    #[tokio::test]
    async fn an_email_is_verified_only_if_github_says_so() {
        for more in [json!({ "verified": false }), json!({})] {
            let mut email = json!({ "email": "ada@example.com", "primary": true });
            email.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let profile = sign_in(200, json!([email])).await.unwrap();
            assert_eq!(profile.email.as_deref(), Some("ada@example.com"));
            assert!(!profile.email_verified);
        }
        let profile = sign_in(200, json!([])).await.unwrap();
        assert_eq!((profile.email, profile.email_verified), (None, false));
    }

    #[tokio::test]
    async fn a_person_who_hides_their_email_is_told_what_to_do() {
        let error = sign_in(404, json!({ "message": "Not Found" })).await.unwrap_err();
        assert!(error.public_message().contains("email"), "{error}");
        assert!(error.public_message().contains("GitHub"), "{error}");
    }

    #[tokio::test]
    async fn github_refuses_what_is_not_right() {
        let server = MockServer::start().await;
        let github = github(&server);
        let start = github.start(REDIRECT).await.unwrap();
        let other = github.start(REDIRECT).await.unwrap();
        api(&server, "/user", 200, json!({ "id": 42, "login": "ada", "name": null })).await;
        api(&server, "/user/emails", 200, json!([])).await;

        // A wrong state, which is somebody else's sign-in.
        let code = Secret::from("c0de");
        assert!(Callback::new(code, &other.kept.state, start.kept.clone()).is_err());

        // A code from somebody else's sign-in does not fit this one, and one works only once.
        hand_out(&server, &start).await;
        let error = github.finish(&back(&other)).await.unwrap_err();
        assert!(error.public_message().contains("start again"), "{error}");
        assert_eq!(github.finish(&back(&start)).await.unwrap().subject, "42");
        let error = github.finish(&back(&start)).await.unwrap_err();
        assert!(error.public_message().contains("start again"), "{error}");
    }

    #[tokio::test]
    async fn an_answer_without_a_usable_token_is_refused() {
        for (answer, expected) in [
            (json!({ "error": "incorrect_client_credentials" }), "client secret"),
            (json!({ "error": "redirect_uri_mismatch" }), "callback address"),
            (json!({ "error": "x", "error_description": "no hunter2" }), "start again"),
            (json!({ "error": "x", "access_token": "gho_1" }), "start again"),
            (json!({ "access_token": "" }), "start again"),
            (json!({}), "start again"),
        ] {
            let server = MockServer::start().await;
            let github = github(&server);
            api(&server, "/user", 200, json!({ "id": 42, "login": "ada" })).await;
            api(&server, "/user/emails", 200, json!([])).await;
            Mock::given(path("/login/oauth/access_token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(answer))
                .mount(&server)
                .await;
            let start = github.start(REDIRECT).await.unwrap();
            let error = github.finish(&back(&start)).await.unwrap_err();
            assert!(error.public_message().contains(expected), "{error}");
            assert!(error.public_message().contains("GitHub"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }
}
