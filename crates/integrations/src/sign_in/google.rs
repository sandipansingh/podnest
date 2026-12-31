//! Google: <https://developers.google.com/identity/openid-connect/openid-connect>
//!
//! Google calls an address of another company verified if it was so when the account was made. It
//! can have a new owner since. So an address counts as verified here only if Google runs it: Gmail,
//! or Google Workspace, which the claim `hd` shows. See
//! <https://developers.google.com/identity/gsi/web/guides/verify-google-id-token>

use async_trait::async_trait;
use podnest_core::{Error, Result};
use url::Url;

use super::{Callback, Profile, SignInProvider, SignInStart, oidc::Oidc};
use crate::{Field, Label, Provider, Settings};

const ISSUER: &str = "https://accounts.google.com";

inventory::submit! {
    Provider::<dyn SignInProvider> {
        id: "google",
        name: "Google",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "client_id",
                "Client ID",
                "In the Google Cloud console, under Clients, create a client of the type \"Web \
                 application\". Add Podnest's callback address to its redirect URIs.",
            ),
            Field::secret("client_secret", "Client secret", "From the same client."),
        ],
        open: |settings| {
            let issuer = Url::parse(ISSUER).map_err(|error| Error::Internal(error.into()))?;
            Ok(Box::new(Google::new(issuer, settings)?))
        },
    }
}

struct Google(Oidc);

impl Google {
    fn new(issuer: Url, settings: Settings) -> Result<Self> {
        Ok(Self(Oidc::new("Google", issuer, settings)?))
    }
}

#[async_trait]
impl SignInProvider for Google {
    async fn start(&self, redirect: &str) -> Result<SignInStart> {
        self.0.start(redirect).await
    }

    async fn finish(&self, callback: &Callback) -> Result<Profile> {
        let (profile, domain) = self.0.finish_with_domain(callback).await?;
        let gmail = |email: &String| email.to_ascii_lowercase().ends_with("@gmail.com");
        let email_verified = profile.email_verified
            && (domain.is_some() || profile.email.as_ref().is_some_and(gmail));
        Ok(Profile { email_verified, ..profile })
    }
}

/// A stand-in for a provider that uses OpenID Connect. Microsoft's tests use it too.
#[cfg(test)]
pub(super) mod stand_in {
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, SystemTime},
    };

    use openidconnect::{
        AdditionalClaims, Audience, EndUserEmail, IdToken, IdTokenClaims, IssuerUrl, JsonWebKeyId,
        Nonce, PkceCodeChallenge, PkceCodeVerifier, PrivateSigningKey, StandardClaims,
        SubjectIdentifier,
        core::{
            CoreEdDsaPrivateSigningKey, CoreGenderClaim, CoreJweContentEncryptionAlgorithm,
            CoreJwsSigningAlgorithm,
        },
    };
    use podnest_core::Secret;
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use url::Url;
    use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::*};

    use crate::{
        Settings,
        sign_in::{Callback, SignInProvider, SignInStart},
    };

    pub(in crate::sign_in) const REDIRECT: &str = "https://deploy.example.com/callback";
    const SECRET: &str = "hunter2";

    pub(in crate::sign_in) fn settings() -> Settings {
        Settings::from([
            ("client_id".into(), Secret::from("podnest")),
            ("client_secret".into(), Secret::from(SECRET)),
        ])
    }

    pub(in crate::sign_in) fn back(start: &SignInStart) -> Callback {
        Callback::new(Secret::from("c0de"), &start.kept.state, start.kept.clone()).unwrap()
    }

    pub(in crate::sign_in) fn query(url: &str, name: &str) -> String {
        let url = Url::parse(url).unwrap();
        url.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned()
    }

    /// Whether a request for a token has the code, and the secret half of what `start` sent.
    pub(in crate::sign_in) fn is_for(request: &Request, start: &SignInStart) -> bool {
        let form: BTreeMap<_, _> =
            url::form_urlencoded::parse(&request.body).into_owned().collect();
        let verifier = PkceCodeVerifier::new(form["code_verifier"].clone());
        let challenge = PkceCodeChallenge::from_code_verifier_sha256(&verifier);
        form["code"] == "c0de"
            && form["redirect_uri"] == REDIRECT
            && challenge.as_str() == query(&start.url, "code_challenge")
    }

    /// What an ID token says. Tests change one thing at a time to forge one.
    #[derive(Clone)]
    pub(in crate::sign_in) struct Token {
        pub key: u8,
        pub issuer: String,
        pub audience: &'static str,
        pub nonce: Option<&'static str>,
        pub expired: bool,
        pub email: &'static str,
        pub email_verified: Option<bool>,
        /// What the claim `hd` says, if the token has one.
        pub hosted: Option<serde_json::Value>,
    }

    /// Claims that not every provider has.
    #[derive(Debug, Serialize, Deserialize)]
    struct More(BTreeMap<String, serde_json::Value>);
    impl AdditionalClaims for More {}

    pub(in crate::sign_in) struct StandIn {
        server: MockServer,
        pub issuer: String,
    }

    impl StandIn {
        /// `path` is the part of the issuer after the server's name.
        pub(in crate::sign_in) async fn start(path: &str) -> Self {
            let server = MockServer::start().await;
            let issuer = format!("{}{path}", server.uri());
            let at = |path: &str| format!("{}{path}", server.uri());
            let about = json!({
                "issuer": issuer,
                "authorization_endpoint": at("/authorize"),
                "token_endpoint": at("/token"),
                "jwks_uri": at("/keys"),
                "response_types_supported": ["code"],
                "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["EdDSA"],
            });
            let keys = json!({ "keys": [signing_key(1).as_verification_key()] });
            for (place, body) in [
                (format!("{path}/.well-known/openid-configuration"), about),
                ("/keys".to_owned(), keys),
            ] {
                Mock::given(method("GET"))
                    .and(wiremock::matchers::path(place))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&server)
                    .await;
            }
            Self { server, issuer }
        }

        pub(in crate::sign_in) fn url(&self) -> Url {
            Url::parse(&self.server.uri()).unwrap()
        }

        /// A token that is right in everything.
        pub(in crate::sign_in) fn token(&self) -> Token {
            Token {
                key: 1,
                issuer: self.issuer.clone(),
                audience: "podnest",
                nonce: None,
                expired: false,
                email: "ada@gmail.com",
                email_verified: Some(true),
                hosted: None,
            }
        }

        /// Hands out the token once, for the code of this sign-in only.
        pub(in crate::sign_in) async fn hand_out(&self, start: &SignInStart, token: Token) {
            let now = SystemTime::now();
            let expires = match token.expired {
                true => now - Duration::from_secs(3600),
                false => now + Duration::from_secs(60),
            };
            let person = StandardClaims::new(SubjectIdentifier::new("user-1".into()))
                .set_email(Some(EndUserEmail::new(token.email.into())))
                .set_email_verified(token.email_verified);
            let nonce = token.nonce.unwrap_or(start.kept.nonce.expose()).to_owned();
            let more = More(token.hosted.map(|value| ("hd".into(), value)).into_iter().collect());
            let claims = IdTokenClaims::<_, CoreGenderClaim>::new(
                IssuerUrl::new(token.issuer).unwrap(),
                vec![Audience::new(token.audience.into())],
                expires.into(),
                now.into(),
                person,
                more,
            )
            .set_nonce(Some(Nonce::new(nonce)));
            let algorithm = CoreJwsSigningAlgorithm::EdDsa;
            let signed = IdToken::<_, _, CoreJweContentEncryptionAlgorithm, _>::new(
                claims,
                &signing_key(token.key),
                algorithm,
                None,
                None,
            )
            .unwrap();
            let answer = json!({
                "access_token": "at", "token_type": "Bearer", "id_token": signed.to_string(),
            });
            let (start, used) = (start.clone(), AtomicBool::new(false));
            Mock::given(method("POST"))
                .and(path("/token"))
                .and(basic_auth("podnest", SECRET))
                .respond_with(move |request: &Request| {
                    if is_for(request, &start) && !used.swap(true, Ordering::SeqCst) {
                        ResponseTemplate::new(200).set_body_json(&answer)
                    } else {
                        ResponseTemplate::new(400).set_body_json(json!({
                            "error": "invalid_grant",
                            "error_description": format!("Bad code for {SECRET}"),
                        }))
                    }
                })
                .mount(&self.server)
                .await;
        }
    }

    /// The provider's signing key. It is made of a fixed number, so it is worth nothing.
    fn signing_key(number: u8) -> CoreEdDsaPrivateSigningKey {
        use base64::{Engine, prelude::BASE64_STANDARD};
        let start = [48, 46, 2, 1, 0, 48, 5, 6, 3, 43, 101, 112, 4, 34, 4, 32];
        let der = [&start[..], &[number; 32]].concat();
        let kind = "PRIVATE KEY";
        let pem = format!(
            "-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n",
            BASE64_STANDARD.encode(der)
        );
        CoreEdDsaPrivateSigningKey::from_ed25519_pem(&pem, Some(JsonWebKeyId::new("k1".into())))
            .unwrap()
    }

    /// Tries every sign-in that must fail. `open` opens the provider for a stand-in.
    pub(in crate::sign_in) async fn refuses_what_is_not_right(
        path: &str,
        name: &str,
        open: impl Fn(&StandIn) -> Box<dyn SignInProvider>,
    ) {
        // A wrong state, which is somebody else's sign-in.
        let stand_in = StandIn::start(path).await;
        let provider = open(&stand_in);
        let start = provider.start(REDIRECT).await.unwrap();
        let other = provider.start(REDIRECT).await.unwrap();
        let code = Secret::from("c0de");
        assert!(Callback::new(code.clone(), &other.kept.state, start.kept.clone()).is_err());

        // A code from somebody else's sign-in does not fit this one.
        stand_in.hand_out(&start, stand_in.token()).await;
        let error = provider.finish(&back(&other)).await.unwrap_err();
        assert!(error.public_message().contains(name), "{error}");

        // A code that was used already.
        provider.finish(&back(&start)).await.unwrap();
        let error = provider.finish(&back(&start)).await.unwrap_err();
        assert!(error.public_message().contains(name), "{error}");
        assert!(!format!("{error:?}").contains(SECRET), "{error:?}");

        // A forged answer.
        type Forge = fn(&mut Token);
        let forgeries: [(&str, Forge); 5] = [
            ("signed by another key", |token| token.key = 2),
            ("from another issuer", |token| token.issuer = "https://evil.test".into()),
            ("for another app", |token| token.audience = "other"),
            ("for another sign-in", |token| token.nonce = Some("other")),
            ("too old", |token| token.expired = true),
        ];
        for (what, forge) in forgeries {
            let stand_in = StandIn::start(path).await;
            let provider = open(&stand_in);
            let start = provider.start(REDIRECT).await.unwrap();
            let mut token = stand_in.token();
            forge(&mut token);
            stand_in.hand_out(&start, token).await;
            let error = provider.finish(&back(&start)).await.expect_err(what);
            assert!(error.public_message().contains("not valid"), "{what}: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{stand_in::*, *};

    fn open(stand_in: &StandIn) -> Box<dyn SignInProvider> {
        Box::new(Google::new(stand_in.url(), settings()).unwrap())
    }

    #[test]
    fn google_is_registered() {
        assert!(crate::open::<dyn SignInProvider>("google", settings()).is_ok());
    }

    #[tokio::test]
    async fn google_works_against_a_stand_in() {
        let stand_in = StandIn::start("").await;
        let google = open(&stand_in);
        let start = google.start(REDIRECT).await.unwrap();
        assert_eq!(query(&start.url, "client_id"), "podnest");
        assert_eq!(query(&start.url, "scope"), "openid email profile");
        assert_eq!(query(&start.url, "state"), start.kept.state.expose());

        stand_in.hand_out(&start, stand_in.token()).await;
        let expected = Profile {
            subject: "user-1".into(),
            email: Some("ada@gmail.com".into()),
            email_verified: true,
            name: None,
        };
        assert_eq!(google.finish(&back(&start)).await.unwrap(), expected);
    }

    #[tokio::test]
    async fn an_email_is_verified_only_if_google_says_so() {
        for (email, said, verified) in [
            ("Ada@Gmail.com", Some(true), true),
            ("ada@gmail.com", Some(false), false),
            ("ada@gmail.com", None, false),
            // Google checked it once, but it can have a new owner since.
            ("ada@example.com", Some(true), false),
            ("ada@notgmail.com", Some(true), false),
            ("ada@gmail.com.example.com", Some(true), false),
        ] {
            let stand_in = StandIn::start("").await;
            let google = open(&stand_in);
            let start = google.start(REDIRECT).await.unwrap();
            stand_in
                .hand_out(&start, Token { email, email_verified: said, ..stand_in.token() })
                .await;
            let profile = google.finish(&back(&start)).await.unwrap();
            assert_eq!(profile.email.as_deref(), Some(email));
            assert_eq!(profile.email_verified, verified, "{email} {said:?}");
        }
    }

    #[tokio::test]
    async fn an_address_of_google_workspace_is_verified_if_google_says_so() {
        for (hosted, said, verified) in [
            (json!("example.com"), Some(true), true),
            (json!("example.com"), Some(false), false),
            (json!("example.com"), None, false),
            (json!(""), Some(true), false),
            (json!(null), Some(true), false),
            (json!(true), Some(true), false),
        ] {
            let stand_in = StandIn::start("").await;
            let google = open(&stand_in);
            let start = google.start(REDIRECT).await.unwrap();
            let token = Token {
                email: "ada@example.com",
                email_verified: said,
                hosted: Some(hosted.clone()),
                ..stand_in.token()
            };
            stand_in.hand_out(&start, token).await;
            let profile = google.finish(&back(&start)).await.unwrap();
            assert_eq!(profile.email_verified, verified, "{hosted} {said:?}");
        }
    }

    #[tokio::test]
    async fn google_refuses_what_is_not_right() {
        refuses_what_is_not_right("", "Google", open).await;
    }
}
