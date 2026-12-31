//! OpenID Connect, which most company logins offer: <https://openid.net/specs/openid-connect-core-1_0.html>
//!
//! A provider that is OpenID Connect with a fixed address can use `Oidc::new` in its own file.

use std::pin::Pin;

use async_trait::async_trait;
use openidconnect::{
    AccessTokenHash, AdditionalClaims, AsyncHttpClient, AuthorizationCode, Client, ClientId,
    ClientSecret, CsrfToken, DiscoveryError, EmptyExtraTokenFields, EndpointNotSet, HttpRequest,
    HttpResponse, IdTokenFields, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, RequestTokenError, Scope, StandardErrorResponse,
    StandardTokenResponse, TokenResponse, UserInfoError,
    core::{
        CoreAuthDisplay, CoreAuthPrompt, CoreAuthenticationFlow, CoreErrorResponseType,
        CoreGenderClaim, CoreJsonWebKey, CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm, CoreProviderMetadata, CoreRevocableToken,
        CoreRevocationErrorResponse, CoreTokenIntrospectionResponse, CoreTokenType,
        CoreUserInfoClaims,
    },
};
use podnest_core::{Error, Result, Secret};
use serde::{Deserialize, Serialize};
use url::Url;

use super::{Callback, Kept, Profile, SignInProvider, SignInStart};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn SignInProvider> {
        id: "oidc",
        name: "OpenID Connect",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "issuer",
                "Issuer",
                "The provider's address, such as https://login.example.com. Below it, there must \
                 be /.well-known/openid-configuration.",
            ),
            Field::text("client_id", "Client ID", "From the app you registered at the provider."),
            Field::secret("client_secret", "Client secret", "From the same app."),
        ],
        open: |settings| {
            let issuer = settings.url("issuer")?;
            Ok(Box::new(Oidc::new("OpenID Connect", issuer, settings)?))
        },
    }
}

/// Claims that are not part of the standard.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Extra {
    /// Any value is read, because another provider could mean something else by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hd: Option<serde_json::Value>,
}

impl AdditionalClaims for Extra {}

/// The library's `CoreClient`, but its ID tokens have `Extra`.
type OidcClient<
    AuthUrl = EndpointNotSet,
    DeviceAuthUrl = EndpointNotSet,
    IntrospectionUrl = EndpointNotSet,
    RevocationUrl = EndpointNotSet,
    TokenUrl = EndpointNotSet,
    UserInfoUrl = EndpointNotSet,
> = Client<
    Extra,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    StandardTokenResponse<
        IdTokenFields<
            Extra,
            EmptyExtraTokenFields,
            CoreGenderClaim,
            CoreJweContentEncryptionAlgorithm,
            CoreJwsSigningAlgorithm,
        >,
        CoreTokenType,
    >,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    AuthUrl,
    DeviceAuthUrl,
    IntrospectionUrl,
    RevocationUrl,
    TokenUrl,
    UserInfoUrl,
>;

pub(super) struct Oidc {
    http: Http,
    issuer: Url,
    client_id: ClientId,
    client_secret: ClientSecret,
}

impl Oidc {
    /// Takes the settings `client_id` and `client_secret`.
    pub(super) fn new(name: &'static str, issuer: Url, settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new(name, &settings)?,
            issuer,
            client_id: ClientId::new(settings.need("client_id")?.expose().to_owned()),
            client_secret: ClientSecret::new(settings.need("client_secret")?.expose().to_owned()),
        })
    }

    /// Sends the library's requests with `Http`, so that errors are the same as everywhere.
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let request = reqwest::Request::try_from(request).map_err(|e| self.http.failed(e))?;
        let answer = self.http.execute(request).await?;
        let (status, headers) = (answer.status(), answer.headers().clone());
        let body = answer.bytes().await.map_err(|error| self.http.failed(error))?;
        let mut response = HttpResponse::new(body.into());
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        Ok(response)
    }

    async fn metadata(&self) -> Result<CoreProviderMetadata> {
        // Providers differ in whether their address ends with a slash, and it must match exactly.
        // `Url` adds one to an address without a path, so that one is taken off again.
        let issuer = match self.issuer.path() {
            "/" => self.issuer.as_str().trim_end_matches('/'),
            _ => self.issuer.as_str(),
        };
        let issuer = IssuerUrl::new(issuer.to_owned())
            .map_err(|_| Error::invalid("issuer", "This is not an address."))?;
        CoreProviderMetadata::discover_async(issuer, self).await.map_err(|error| match error {
            DiscoveryError::Request(Error::NotFound { .. }) => {
                self.http.error("was not found at this address. Check the issuer.")
            }
            DiscoveryError::Request(error) => error,
            DiscoveryError::Validation(_) => {
                self.http.error("calls itself by another address. Enter exactly that one.")
            }
            _ => self.unclear(),
        })
    }

    fn unclear(&self) -> Error {
        self.http.error("gave an answer that Podnest does not understand.")
    }

    fn redirect(redirect: &str) -> Result<RedirectUrl> {
        RedirectUrl::new(redirect.to_owned())
            .map_err(|_| Error::invalid("redirect", "This is not an address."))
    }
}

impl<'c> AsyncHttpClient<'c> for Oidc {
    type Error = Error;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(self.send(request))
    }
}

#[async_trait]
impl SignInProvider for Oidc {
    async fn start(&self, redirect: &str) -> Result<SignInStart> {
        let client = OidcClient::from_provider_metadata(
            self.metadata().await?,
            self.client_id.clone(),
            Some(self.client_secret.clone()),
        )
        .set_redirect_uri(Self::redirect(redirect)?);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .add_scope(Scope::new("email".into()))
            .add_scope(Scope::new("profile".into()))
            .set_pkce_challenge(challenge)
            .url();
        // The dashboard opens it, and `javascript:` would run there.
        if !matches!(url.scheme(), "https" | "http") {
            return Err(self.http.error("names a login page that is not a web address."));
        }
        Ok(SignInStart {
            url: url.into(),
            kept: Kept {
                state: Secret::from(state.secret().as_str()),
                nonce: Secret::from(nonce.secret().as_str()),
                verifier: Secret::from(verifier.secret().as_str()),
                redirect: redirect.to_owned(),
            },
        })
    }

    async fn finish(&self, callback: &Callback) -> Result<Profile> {
        Ok(self.finish_with_domain(callback).await?.0)
    }
}

impl Oidc {
    /// Does the work of `finish`. Also returns the claim `hd` of the checked ID token, which is
    /// Google's name for the domain of a company's account.
    pub(super) async fn finish_with_domain(
        &self,
        callback: &Callback,
    ) -> Result<(Profile, Option<String>)> {
        let kept = callback.kept();
        let client = OidcClient::from_provider_metadata(
            self.metadata().await?,
            self.client_id.clone(),
            Some(self.client_secret.clone()),
        )
        .set_redirect_uri(Self::redirect(&kept.redirect)?);

        let tokens = client
            .exchange_code(AuthorizationCode::new(callback.code().expose().to_owned()))
            .map_err(|_| self.unclear())?
            .set_pkce_verifier(PkceCodeVerifier::new(kept.verifier.expose().to_owned()))
            .request_async(self)
            .await
            .map_err(|error| match error {
                RequestTokenError::Request(error) => error,
                _ => self.unclear(),
            })?;

        // This checks who signed the token, for whom, for how long, and for which sign-in.
        let untrusted = || self.http.error("sent a sign-in that is not valid. Please start again.");
        let token = tokens.id_token().ok_or_else(untrusted)?;
        let verifier = client.id_token_verifier();
        let nonce = Nonce::new(kept.nonce.expose().to_owned());
        let claims = token.claims(&verifier, &nonce).map_err(|_| untrusted())?;
        if let Some(expected) = claims.access_token_hash() {
            let algorithm = token.signing_alg().map_err(|_| untrusted())?;
            let key = token.signing_key(&verifier).map_err(|_| untrusted())?;
            let actual = AccessTokenHash::from_token(tokens.access_token(), algorithm, key)
                .map_err(|_| untrusted())?;
            if actual != *expected {
                return Err(untrusted());
            }
        }
        let hd = claims.additional_claims().hd.as_ref().and_then(|hd| hd.as_str());
        let domain = hd.filter(|hd| !hd.is_empty()).map(str::to_owned);
        let mut profile = Profile {
            subject: claims.subject().to_string(),
            email: claims.email().map(|email| email.to_string()),
            email_verified: claims.email_verified().unwrap_or(false),
            name: claims.name().and_then(|name| name.get(None)).map(|name| name.to_string()),
        };

        // Some providers keep the email out of the token.
        if profile.email.is_none()
            && let Ok(request) =
                client.user_info(tokens.access_token().clone(), Some(claims.subject().clone()))
        {
            let info: CoreUserInfoClaims =
                request.request_async(self).await.map_err(|error| match error {
                    UserInfoError::Request(error) => error,
                    _ => self.unclear(),
                })?;
            profile.email = info.email().map(|email| email.to_string());
            profile.email_verified = info.email_verified().unwrap_or(false);
            let name = info.name().and_then(|name| name.get(None)).map(|name| name.to_string());
            profile.name = name.or(profile.name);
        }
        Ok((profile, domain))
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use openidconnect::{
        Audience, EmptyAdditionalClaims, EndUserEmail, JsonWebKeyId, PrivateSigningKey,
        StandardClaims, SubjectIdentifier,
        core::{
            CoreEdDsaPrivateSigningKey, CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm,
        },
    };
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::open;

    const REDIRECT: &str = "https://deploy.example.com/api/v1/sso/c1/callback";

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

    /// A provider that answers everything except the last step, which needs the nonce.
    async fn provider() -> MockServer {
        let server = MockServer::start().await;
        let at = |path: &str| format!("{}{path}", server.uri());
        let about = json!({
            "issuer": server.uri(),
            "authorization_endpoint": at("/authorize"),
            "token_endpoint": at("/token"),
            "userinfo_endpoint": at("/userinfo"),
            "jwks_uri": at("/keys"),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["EdDSA"],
        });
        Mock::given(path("/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(about))
            .mount(&server)
            .await;
        let keys = json!({ "keys": [signing_key(1).as_verification_key()] });
        Mock::given(path("/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(keys))
            .mount(&server)
            .await;
        server
    }

    fn oidc(server: &MockServer) -> Box<dyn SignInProvider> {
        let settings = Settings::from([
            ("issuer".into(), Secret::from(server.uri())),
            ("client_id".into(), Secret::from("podnest")),
            ("client_secret".into(), Secret::from("hunter2")),
        ]);
        open("oidc", settings).unwrap()
    }

    /// Lets the provider hand out an ID token.
    async fn hand_out(server: &MockServer, key: u8, nonce: &str, audience: &str, email: bool) {
        let now = SystemTime::now();
        let mut claims = StandardClaims::new(SubjectIdentifier::new("user-1".into()));
        if email {
            claims = claims
                .set_email(Some(EndUserEmail::new("ada@example.com".into())))
                .set_email_verified(Some(true));
        }
        let claims = CoreIdTokenClaims::new(
            IssuerUrl::new(server.uri()).unwrap(),
            vec![Audience::new(audience.into())],
            (now + std::time::Duration::from_secs(60)).into(),
            now.into(),
            claims,
            EmptyAdditionalClaims {},
        )
        .set_nonce(Some(Nonce::new(nonce.into())));
        let alg = CoreJwsSigningAlgorithm::EdDsa;
        let token = CoreIdToken::new(claims, &signing_key(key), alg, None, None).unwrap();
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(basic_auth("podnest", "hunter2"))
            .and(body_string_contains("code=c0de"))
            .and(body_string_contains("code_verifier="))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "at", "token_type": "Bearer", "id_token": token.to_string(),
            })))
            .mount(server)
            .await;
    }

    fn back(start: &SignInStart) -> Callback {
        Callback::new(Secret::from("c0de"), &start.kept.state, start.kept.clone()).unwrap()
    }

    /// The dashboard opens this address, so the wrong kind would run as a script in it. Whoever owns
    /// a team chooses its provider.
    #[tokio::test]
    async fn a_login_page_that_is_a_script_is_refused() {
        for page in ["javascript:alert(document.domain)//", "data:text/html,hi", "file:///etc"] {
            let server = MockServer::start().await;
            let about = json!({
                "issuer": server.uri(),
                "authorization_endpoint": page,
                "token_endpoint": format!("{}/token", server.uri()),
                "jwks_uri": format!("{}/keys", server.uri()),
                "response_types_supported": ["code"],
                "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["EdDSA"],
            });
            Mock::given(path("/.well-known/openid-configuration"))
                .respond_with(ResponseTemplate::new(200).set_body_json(about))
                .mount(&server)
                .await;
            Mock::given(path("/keys"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "keys": [] })))
                .mount(&server)
                .await;
            let start = oidc(&server).start(REDIRECT).await;
            assert!(start.is_err(), "{}", start.unwrap().url);
        }
    }

    #[tokio::test]
    async fn oidc_works_against_a_stand_in() {
        let server = provider().await;
        let oidc = oidc(&server);
        let start = oidc.start(REDIRECT).await.unwrap();
        let url = Url::parse(&start.url).unwrap();
        let query: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
        assert_eq!(url.path(), "/authorize");
        assert_eq!(query["client_id"], "podnest");
        assert_eq!(query["redirect_uri"], REDIRECT);
        assert_eq!(query["scope"], "openid email profile");
        assert_eq!(query["state"], start.kept.state.expose());
        assert_eq!(query["nonce"], start.kept.nonce.expose());
        assert_eq!(query["code_challenge_method"], "S256");
        assert!(!start.url.contains(start.kept.verifier.expose()));

        hand_out(&server, 1, start.kept.nonce.expose(), "podnest", true).await;
        let profile = oidc.finish(&back(&start)).await.unwrap();
        assert_eq!(
            profile,
            Profile {
                subject: "user-1".into(),
                email: Some("ada@example.com".into()),
                email_verified: true,
                name: None,
            }
        );
    }

    #[tokio::test]
    async fn an_email_outside_the_token_is_asked_for() {
        let server = provider().await;
        let oidc = oidc(&server);
        let start = oidc.start(REDIRECT).await.unwrap();
        hand_out(&server, 1, start.kept.nonce.expose(), "podnest", false).await;
        let info = json!({ "sub": "user-1", "email": "ada@example.com", "name": "Ada" });
        Mock::given(path("/userinfo"))
            .and(header("authorization", "Bearer at"))
            .respond_with(ResponseTemplate::new(200).set_body_json(info))
            .mount(&server)
            .await;
        let profile = oidc.finish(&back(&start)).await.unwrap();
        assert_eq!(profile.email.as_deref(), Some("ada@example.com"));
        assert!(!profile.email_verified, "the provider did not say that it is");
        assert_eq!(profile.name.as_deref(), Some("Ada"));
    }

    #[tokio::test]
    async fn a_token_that_is_not_for_this_sign_in_is_refused() {
        for (key, nonce, audience) in
            [(2, None, "podnest"), (1, Some("other"), "podnest"), (1, None, "other-app")]
        {
            let server = provider().await;
            let oidc = oidc(&server);
            let start = oidc.start(REDIRECT).await.unwrap();
            let nonce = nonce.unwrap_or(start.kept.nonce.expose());
            hand_out(&server, key, nonce, audience, true).await;
            let error = oidc.finish(&back(&start)).await.unwrap_err();
            assert!(error.public_message().contains("OpenID Connect"), "{error}");
        }
    }

    #[tokio::test]
    async fn oidc_explains_a_refusal() {
        let server = provider().await;
        let oidc = oidc(&server);
        let start = oidc.start(REDIRECT).await.unwrap();
        Mock::given(path("/token"))
            .respond_with(ResponseTemplate::new(401).set_body_string("no hunter2"))
            .mount(&server)
            .await;
        let error = oidc.finish(&back(&start)).await.unwrap_err();
        assert!(error.public_message().contains("OpenID Connect"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));

        let nowhere = MockServer::start().await;
        let error = self::oidc(&nowhere).start(REDIRECT).await.unwrap_err();
        assert!(error.public_message().contains("OpenID Connect"), "{error}");
    }
}
