//! Stand-ins for what is on the other side of a company sign-in.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use axum::{
    Form, Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use openidconnect::{
    Audience, EmptyAdditionalClaims, EndUserEmail, IssuerUrl, JsonWebKeyId, Nonce,
    PrivateSigningKey, StandardClaims, SubjectIdentifier,
    core::{CoreEdDsaPrivateSigningKey, CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm},
};
use serde_json::{Value, json};

/// Who sits in front of the provider's page.
#[derive(Clone, Default)]
pub struct Person {
    pub subject: String,
    pub email: Option<String>,
    pub verified: Option<bool>,
}

/// A provider with OpenID Connect.
#[derive(Clone)]
pub struct Oidc {
    pub issuer: String,
    /// The next sign-in: who it is, and the nonce of the address they were sent to.
    next: Arc<Mutex<Option<(Person, String)>>>,
}

impl Oidc {
    pub async fn start() -> Self {
        podnest_integrations::network::allow_this_machine();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let oidc = Self { issuer, next: Arc::default() };
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(about))
            .route(
                "/keys",
                get(|| async { Json(json!({ "keys": [key().as_verification_key()] })) }),
            )
            .route("/token", post(token))
            .with_state(oidc.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        oidc
    }

    /// The person signs in at the page `url`. Returns what the provider adds to our address.
    pub fn sign_in(&self, url: &str, person: Person) -> String {
        let query = query(url);
        *self.next.lock().unwrap() = Some((person, query["nonce"].clone()));
        format!("code=c0de&state={}", query["state"])
    }
}

pub fn query(url: &str) -> BTreeMap<String, String> {
    url::Url::parse(url).unwrap().query_pairs().into_owned().collect()
}

async fn about(State(oidc): State<Oidc>) -> Json<Value> {
    let issuer = &oidc.issuer;
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "jwks_uri": format!("{issuer}/keys"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["EdDSA"],
    }))
}

/// Unlike a real provider it takes a code twice, so that Podnest's own check is what is tested.
async fn token(
    State(oidc): State<Oidc>,
    Form(form): Form<BTreeMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let next = oidc.next.lock().unwrap().clone();
    let Some((person, nonce)) = next.filter(|_| form["code"] == "c0de") else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" })));
    };
    let now = SystemTime::now();
    let claims = StandardClaims::new(SubjectIdentifier::new(person.subject))
        .set_email(person.email.map(EndUserEmail::new))
        .set_email_verified(person.verified);
    let claims = CoreIdTokenClaims::new(
        IssuerUrl::new(oidc.issuer.clone()).unwrap(),
        vec![Audience::new("podnest".into())],
        (now + Duration::from_secs(60)).into(),
        now.into(),
        claims,
        EmptyAdditionalClaims {},
    )
    .set_nonce(Some(Nonce::new(nonce)));
    let token = CoreIdToken::new(claims, &key(), CoreJwsSigningAlgorithm::EdDsa, None, None);
    let token = token.unwrap().to_string();
    (
        StatusCode::OK,
        Json(json!({ "access_token": "at", "token_type": "Bearer", "id_token": token })),
    )
}

/// Made of a fixed number, so it is worth nothing.
fn key() -> CoreEdDsaPrivateSigningKey {
    use base64::{Engine, prelude::BASE64_STANDARD};
    let start = [48, 46, 2, 1, 0, 48, 5, 6, 3, 43, 101, 112, 4, 34, 4, 32];
    let der = BASE64_STANDARD.encode([&start[..], &[1; 32]].concat());
    let kind = "PRIVATE KEY";
    let pem = format!("-----BEGIN {kind}-----\n{der}\n-----END {kind}-----\n");
    CoreEdDsaPrivateSigningKey::from_ed25519_pem(&pem, Some(JsonWebKeyId::new("k1".into())))
        .unwrap()
}

/// Every request that the SAML helper got.
pub type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Answers like `helpers/saml`. A `saml_response` is the answer to `/finish` as JSON. It forgets
/// everything, like the real one after a restart, so it takes the same answer twice.
pub fn saml_helper(folder: &Path) -> Seen {
    let seen = Seen::default();
    let folder = folder.join("saml");
    std::fs::create_dir_all(&folder).unwrap();
    let listener = tokio::net::UnixListener::bind(folder.join("saml.sock")).unwrap();
    let router = Router::new().fallback(answer).with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    seen
}

async fn answer(
    State(seen): State<Seen>,
    uri: axum::http::Uri,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let number = {
        let mut seen = seen.lock().unwrap();
        seen.push((uri.path().to_owned(), body.clone()));
        seen.len()
    };
    let refuse = |status: StatusCode, code: &str, message: &str, field: Option<&str>| {
        (status, Json(json!({ "error": { "code": code, "message": message, "field": field } })))
    };
    match uri.path() {
        "/start" => {
            let url = format!(
                "{}?SAMLRequest=x",
                body["connection"]["idp_sign_in_url"].as_str().unwrap()
            );
            (StatusCode::OK, Json(json!({ "url": url, "request_id": format!("_{number}") })))
        }
        "/finish" => {
            let response = body["saml_response"].as_str().unwrap();
            match serde_json::from_str::<Value>(response) {
                Ok(person) if person.is_object() => (StatusCode::OK, Json(person)),
                _ => refuse(StatusCode::FORBIDDEN, "refused", "The signature is missing.", None),
            }
        }
        "/provider-metadata" if body["xml"] == "<good/>" => (
            StatusCode::OK,
            Json(json!({
                "idp_issuer": "https://idp.acme.com",
                "idp_sign_in_url": "https://idp.acme.com/sso",
                "idp_certificates": ["-----BEGIN CERTIFICATE-----\nMAA=\n-----END CERTIFICATE-----\n"],
                "wants_signed_requests": true,
            })),
        ),
        "/provider-metadata" => {
            let message = "This is not SAML metadata of an identity provider.";
            refuse(StatusCode::BAD_REQUEST, "invalid", message, Some("xml"))
        }
        path => panic!("the helper has no {path}"),
    }
}
