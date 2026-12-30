//! Pretends to be a provider, for the tests of the providers in this folder.
#![cfg(test)]

use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime},
};

use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use openidconnect::{
    Audience, EmptyAdditionalClaims, EndUserEmail, IssuerUrl, JsonWebKeyId, Nonce,
    PrivateSigningKey, StandardClaims, SubjectIdentifier,
    core::{CoreEdDsaPrivateSigningKey, CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm},
};
use podnest_core::Secret;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::*};

use super::{Callback, Profile, SignInProvider, SignInStart};
use crate::Settings;

pub(super) const REDIRECT: &str = "https://deploy.example.com/api/v1/sso/c1/callback";

pub(super) fn settings() -> Settings {
    Settings::from([
        ("client_id".into(), Secret::from("podnest")),
        ("client_secret".into(), Secret::from("hunter2")),
    ])
}

pub(super) fn address(server: &MockServer) -> Url {
    Url::parse(&server.uri()).unwrap()
}

/// What `start` put into the address that the person is sent to.
pub(super) fn query(start: &SignInStart) -> BTreeMap<String, String> {
    Url::parse(&start.url).unwrap().query_pairs().into_owned().collect()
}

/// The person comes back from the provider.
pub(super) fn back(start: &SignInStart) -> Callback {
    Callback::new(Secret::from("c0de"), &start.kept.state, start.kept.clone()).unwrap()
}

/// Exchanges the code of this sign-in for `answer`, once, as a real provider does. Everything has
/// to be right: the app, the address to come back to, and the secret half of PKCE.
pub(super) async fn exchange_once(
    server: &MockServer,
    at: &str,
    start: &SignInStart,
    answer: Value,
) {
    let challenge = query(start).remove("code_challenge").expect("a PKCE challenge");
    let right = move |request: &Request| {
        let form: BTreeMap<_, _> =
            url::form_urlencoded::parse(&request.body).into_owned().collect();
        let sent = |key: &str| form.get(key).map(String::as_str).unwrap_or_default();
        sent("grant_type") == "authorization_code"
            && sent("code") == "c0de"
            && sent("redirect_uri") == REDIRECT
            && BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(sent("code_verifier"))) == challenge
    };
    Mock::given(method("POST"))
        .and(path(at))
        .and(basic_auth("podnest", "hunter2"))
        .and(right)
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(server)
        .await;
    let refusal = json!({ "error": "invalid_grant", "error_description": "The code is not valid" });
    Mock::given(path(at))
        .respond_with(ResponseTemplate::new(400).set_body_json(refusal))
        .mount(server)
        .await;
}

/// What is wrong with the ID token that the OpenID Connect stand-in hands out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wrong {
    Nothing,
    SignedBySomebodyElse,
    NotSigned,
    ForAnotherSignIn,
    ForAnotherApp,
    FromAnotherProvider,
    TooOld,
    Missing,
}

/// The provider's signing key. It is made of a fixed number, so it is worth nothing.
fn signing_key(number: u8) -> CoreEdDsaPrivateSigningKey {
    let start = [48, 46, 2, 1, 0, 48, 5, 6, 3, 43, 101, 112, 4, 34, 4, 32];
    let der = [&start[..], &[number; 32]].concat();
    let kind = "PRIVATE KEY";
    let pem =
        format!("-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n", BASE64_STANDARD.encode(der));
    CoreEdDsaPrivateSigningKey::from_ed25519_pem(&pem, Some(JsonWebKeyId::new("k1".into())))
        .unwrap()
}

/// An OpenID Connect provider that answers everything except the last step.
async fn oidc() -> MockServer {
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
    let keys = json!({ "keys": [signing_key(1).as_verification_key()] });
    for (at, answer) in [("/.well-known/openid-configuration", about), ("/keys", keys)] {
        Mock::given(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
    }
    server
}

fn id_token(issuer: &str, nonce: &str, verified: Option<bool>, wrong: Wrong) -> String {
    let now = SystemTime::now();
    let hour = Duration::from_secs(3600);
    let either = |bad: Wrong, is: &str, otherwise: &str| {
        if wrong == bad { is.to_owned() } else { otherwise.to_owned() }
    };
    let issuer = either(Wrong::FromAnotherProvider, "https://evil.example.com", issuer);
    let audience = either(Wrong::ForAnotherApp, "other-app", "podnest");
    let nonce = either(Wrong::ForAnotherSignIn, "other", nonce);
    let expires = if wrong == Wrong::TooOld { now - hour } else { now + hour };
    let claims = StandardClaims::new(SubjectIdentifier::new("user-1".into()))
        .set_email(Some(EndUserEmail::new("ada@example.com".into())))
        .set_email_verified(verified);
    let claims = CoreIdTokenClaims::new(
        IssuerUrl::new(issuer).unwrap(),
        vec![Audience::new(audience)],
        expires.into(),
        now.into(),
        claims,
        EmptyAdditionalClaims {},
    )
    .set_nonce(Some(Nonce::new(nonce)));
    let key = signing_key(if wrong == Wrong::SignedBySomebodyElse { 2 } else { 1 });
    let token = CoreIdToken::new(claims, &key, CoreJwsSigningAlgorithm::EdDsa, None, None).unwrap();
    let token = token.to_string();
    if wrong == Wrong::NotSigned {
        let header = BASE64_URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        return format!("{header}.{}.", token.split('.').nth(1).unwrap());
    }
    token
}

async fn hand_out(server: &MockServer, start: &SignInStart, verified: Option<bool>, wrong: Wrong) {
    let mut answer = json!({ "access_token": "at", "token_type": "Bearer" });
    if wrong != Wrong::Missing {
        let nonce = start.kept.nonce.expose();
        answer["id_token"] = id_token(&server.uri(), nonce, verified, wrong).into();
    }
    exchange_once(server, "/token", start, answer).await;
}

/// Checks a provider that is OpenID Connect. `open` opens it at the stand-in's address.
pub(super) async fn check_oidc(name: &str, open: impl Fn(Url) -> Box<dyn SignInProvider>) {
    // It works, and an email counts as verified only if the provider says so.
    for (said, verified) in [(Some(true), true), (Some(false), false), (None, false)] {
        let server = oidc().await;
        let provider = open(address(&server));
        let start = provider.start(REDIRECT).await.unwrap();
        let sent = query(&start);
        assert_eq!(sent["client_id"], "podnest");
        assert_eq!(sent["redirect_uri"], REDIRECT);
        assert_eq!(sent["scope"], "openid email profile");
        assert_eq!(sent["code_challenge_method"], "S256");
        assert_eq!(sent["state"], start.kept.state.expose());
        hand_out(&server, &start, said, Wrong::Nothing).await;
        let expected = Profile {
            subject: "user-1".into(),
            email: Some("ada@example.com".into()),
            email_verified: verified,
            name: None,
        };
        assert_eq!(provider.finish(&back(&start)).await.unwrap(), expected);

        refuses_a_used_code(name, &*provider, &start).await;
    }

    for wrong in [
        Wrong::SignedBySomebodyElse,
        Wrong::NotSigned,
        Wrong::ForAnotherSignIn,
        Wrong::ForAnotherApp,
        Wrong::FromAnotherProvider,
        Wrong::TooOld,
        Wrong::Missing,
    ] {
        let server = oidc().await;
        let provider = open(address(&server));
        let start = provider.start(REDIRECT).await.unwrap();
        hand_out(&server, &start, Some(true), wrong).await;
        let error = provider.finish(&back(&start)).await.expect_err(&format!("{wrong:?}"));
        assert!(error.public_message().contains(name), "{error}");
    }

    let server = oidc().await;
    refuses_a_wrong_state(&*open(address(&server))).await;
}

/// Call it after a sign-in that worked.
pub(super) async fn refuses_a_used_code(
    name: &str,
    provider: &dyn SignInProvider,
    start: &SignInStart,
) {
    let error = provider.finish(&back(start)).await.unwrap_err();
    assert!(error.public_message().contains(name), "{error}");
    assert!(!format!("{error:?}").contains("hunter2"));
}

/// Somebody else's sign-in cannot be slipped to this person, and no two sign-ins share a secret.
pub(super) async fn refuses_a_wrong_state(provider: &dyn SignInProvider) {
    let mine = provider.start(REDIRECT).await.unwrap();
    let other = provider.start(REDIRECT).await.unwrap();
    assert!(mine.kept.state.expose().len() >= 22, "128 random bits");
    assert!(!mine.url.contains(mine.kept.verifier.expose()));
    assert_ne!(mine.kept.verifier.expose(), other.kept.verifier.expose());
    for state in [other.kept.state, Secret::from("")] {
        assert!(Callback::new(Secret::from("c0de"), &state, mine.kept.clone()).is_err());
    }
}
