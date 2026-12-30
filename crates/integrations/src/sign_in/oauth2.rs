//! OAuth 2 with PKCE, for providers that are not OpenID Connect:
//! <https://www.rfc-editor.org/rfc/rfc6749> and <https://www.rfc-editor.org/rfc/rfc7636>
//!
//! There is no signed token here. What makes an answer trustworthy is that Podnest itself asks
//! the provider for it, at a fixed address over HTTPS.

use openidconnect::{CsrfToken, PkceCodeChallenge};
use podnest_core::{Error, Result, Secret};
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

use super::{Callback, Kept, SignInStart};
use crate::{Settings, http::Http, settings::Read};

pub(super) struct OAuth2 {
    http: Http,
    authorize: Url,
    token: Url,
    client_id: Secret,
    client_secret: Secret,
}

impl OAuth2 {
    /// Takes the settings `client_id` and `client_secret`.
    pub(super) fn new(
        name: &'static str,
        authorize: Url,
        token: Url,
        settings: &Settings,
    ) -> Result<Self> {
        Ok(Self {
            http: Http::new(name, settings)?,
            authorize,
            token,
            client_id: settings.need("client_id")?,
            client_secret: settings.need("client_secret")?,
        })
    }

    pub(super) fn start(&self, redirect: &str, scope: Option<&str>) -> Result<SignInStart> {
        Url::parse(redirect).map_err(|_| Error::invalid("redirect", "This is not an address."))?;
        let state = CsrfToken::new_random();
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut url = self.authorize.clone();
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", self.client_id.expose())
            .append_pair("redirect_uri", redirect)
            .append_pair("state", state.secret())
            .append_pair("code_challenge", challenge.as_str())
            .append_pair("code_challenge_method", challenge.method().as_str());
        if let Some(scope) = scope {
            url.query_pairs_mut().append_pair("scope", scope);
        }
        Ok(SignInStart {
            url: url.into(),
            kept: Kept {
                state: Secret::from(state.secret().as_str()),
                // Only a signed token could bring it back.
                nonce: Secret::from(""),
                verifier: Secret::from(verifier.secret().as_str()),
                redirect: redirect.to_owned(),
            },
        })
    }

    /// Exchanges the code for an access token.
    pub(super) async fn exchange(&self, callback: &Callback) -> Result<Secret> {
        #[derive(Deserialize)]
        struct Answer {
            access_token: Secret,
            token_type: String,
        }
        let kept = callback.kept();
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", callback.code().expose())
            .append_pair("redirect_uri", &kept.redirect)
            .append_pair("code_verifier", kept.verifier.expose())
            .finish();
        let request = self
            .http
            .post(self.token.clone())
            .basic_auth(self.client_id.expose(), Some(self.client_secret.expose()))
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form);
        let answer: Answer = self.http.json(request).await?;
        if answer.access_token.expose().is_empty()
            || !answer.token_type.eq_ignore_ascii_case("bearer")
        {
            return Err(self.unclear());
        }
        Ok(answer.access_token)
    }

    /// Asks the provider something in the name of the person.
    pub(super) async fn ask<T: DeserializeOwned>(&self, url: Url, token: &Secret) -> Result<T> {
        self.http.json(self.http.get(url).bearer_auth(token.expose())).await
    }

    pub(super) fn unclear(&self) -> Error {
        self.http.error("gave an answer that Podnest does not understand.")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::MockServer;

    use super::super::stand_in::{REDIRECT, address, back, exchange_once, settings};
    use super::*;

    fn acme(server: &MockServer) -> OAuth2 {
        let at = |path| address(server).join(path).unwrap();
        OAuth2::new("Acme", at("/authorize"), at("/token"), &settings()).unwrap()
    }

    #[tokio::test]
    async fn an_answer_without_a_usable_token_is_refused() {
        for answer in [
            json!({}),
            json!({ "access_token": "at" }),
            json!({ "access_token": "", "token_type": "Bearer" }),
            json!({ "access_token": "at", "token_type": "mac" }),
            json!({ "error": "invalid_grant" }),
        ] {
            let server = MockServer::start().await;
            let acme = acme(&server);
            let start = acme.start(REDIRECT, None).unwrap();
            exchange_once(&server, "/token", &start, answer.clone()).await;
            let error = acme.exchange(&back(&start)).await.expect_err(&answer.to_string());
            assert!(error.public_message().contains("Acme"), "{error}");
        }
    }

    #[tokio::test]
    async fn the_code_of_another_sign_in_does_not_work() {
        let server = MockServer::start().await;
        let acme = acme(&server);
        let (theirs, mine) = (acme.start(REDIRECT, None), acme.start(REDIRECT, None));
        let answer = json!({ "access_token": "at", "token_type": "bearer" });
        exchange_once(&server, "/token", &theirs.unwrap(), answer).await;
        // PKCE ties the code to the sign-in that it was made for.
        let error = acme.exchange(&back(&mine.unwrap())).await.unwrap_err();
        assert!(error.public_message().contains("The code is not valid"), "{error}");
    }

    #[tokio::test]
    async fn the_address_to_come_back_to_must_be_one() {
        let server = MockServer::start().await;
        assert!(acme(&server).start("callback", None).is_err());
    }
}
