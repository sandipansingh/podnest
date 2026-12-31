//! The SAML side of a connection: our key, our metadata, and the helper that reads the answers.

use std::{path::PathBuf, time::Duration};

use base64::{Engine, prelude::BASE64_STANDARD};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use podnest_actions::areas::sso::Settings;
use podnest_core::{Config, Error, OrInternal, Result, Secret};
use podnest_db::entities::sso_connections;
use rcgen::{
    CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_RSA_SHA256, RsaKeySize,
    date_time_ymd,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{net::UnixStream, time::timeout};
use url::Url;

use crate::AppState;

const WAIT: Duration = Duration::from_secs(10);
const PROVIDER: [&str; 3] = ["idp_issuer", "idp_sign_in_url", "idp_certificates"];

/// Our own side of a connection.
pub struct Service {
    pub entity_id: String,
    pub callback_url: String,
    pub certificate: String,
    private_key: Secret,
}

/// Who signed in, as the provider says.
#[derive(Debug, Deserialize)]
pub struct Person {
    pub name_id: String,
    pub email: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Start {
    pub url: String,
    pub request_id: String,
}

/// Why the helper did not do it.
pub enum Failure {
    /// The provider's answer is not good enough. The text is for the owner of the connection.
    Refused(String),
    Other(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

/// Whether the provider's side was filled in.
pub fn is_ready(settings: &Settings) -> bool {
    PROVIDER.iter().all(|name| settings.contains_key(*name))
}

/// Every connection signs with its own key, because Keycloak refuses requests without a signature.
pub async fn new_key() -> Result<Settings> {
    let make = || -> Result<_, rcgen::Error> {
        let key = KeyPair::generate_rsa_for(&PKCS_RSA_SHA256, RsaKeySize::_2048)?;
        let mut params = CertificateParams::default();
        params.distinguished_name = DistinguishedName::new();
        params.distinguished_name.push(DnType::CommonName, "Podnest");
        // Providers know the key by this certificate, so its dates mean nothing.
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(2099, 1, 1);
        Ok((params.self_signed(&key)?.pem(), key.serialize_pem()))
    };
    let (certificate, key) = tokio::task::spawn_blocking(make).await.internal()?.internal()?;
    Ok(Settings::from([
        ("certificate".to_owned(), Secret::from(certificate)),
        ("private_key".to_owned(), Secret::from(key)),
    ]))
}

/// Puts what a person filled in over the old settings. Metadata stands for the other three.
pub async fn merge(state: &AppState, old: Settings, mut new: Settings) -> Result<Settings> {
    if let Some(xml) = new.remove("metadata") {
        #[derive(Deserialize)]
        struct Provider {
            idp_issuer: String,
            idp_sign_in_url: String,
            idp_certificates: Vec<String>,
        }
        let body = json!({ "xml": xml.expose() });
        let provider = ask(&state.config, "/provider-metadata", &body).await;
        let provider: Provider = provider.map_err(|failure| match failure {
            Failure::Other(Error::Invalid { message, .. }) | Failure::Refused(message) => {
                Error::invalid("metadata", message)
            }
            Failure::Other(error) => error,
        })?;
        new.insert("idp_issuer".into(), provider.idp_issuer.into());
        new.insert("idp_sign_in_url".into(), provider.idp_sign_in_url.into());
        new.insert("idp_certificates".into(), provider.idp_certificates.join("\n").into());
    }
    if let Some(url) = new.get("idp_sign_in_url") {
        // Browsers are sent there, so `javascript:` and the like must not get through.
        let url = Url::parse(url.expose()).ok();
        if !url.is_some_and(|url| matches!(url.scheme(), "http" | "https")) {
            let message = "This must be a full address that starts with https:// or http://.";
            return Err(Error::invalid("idp_sign_in_url", message));
        }
    }
    if let Some(text) = new.get("idp_certificates")
        && !certificates(text.expose()).iter().all(|one| looks_like_a_certificate(one))
    {
        let message = "This is not a certificate. Paste it as the provider shows it.";
        return Err(Error::invalid("idp_certificates", message));
    }
    let mut settings = old;
    settings.extend(new);
    Ok(settings)
}

/// Splits the text into its certificates. There is more than one while a provider changes its key.
fn certificates(text: &str) -> Vec<String> {
    if !text.contains("-----BEGIN") {
        return vec![text.trim().to_owned()];
    }
    let parts = text.split_inclusive("-----END CERTIFICATE-----").map(str::trim);
    parts.filter(|part| !part.is_empty()).map(str::to_owned).collect()
}

/// The helper reads it properly. This finds a wrong text while the person is still at the form.
fn looks_like_a_certificate(text: &str) -> bool {
    let inside: String = text
        .replace("-----BEGIN CERTIFICATE-----", "")
        .replace("-----END CERTIFICATE-----", "")
        .split_whitespace()
        .collect();
    // Every certificate is a "sequence", which starts with this byte.
    BASE64_STANDARD.decode(inside).is_ok_and(|bytes| bytes.first() == Some(&0x30))
}

pub fn service(
    config: &Config,
    row: &sso_connections::Model,
    settings: &Settings,
) -> Result<Service> {
    let address = |page| {
        super::address(config, &row.id, page)
            .ok_or_else(|| Error::conflict("Podnest needs its own domain for company login."))
    };
    let need = |name: &str| {
        let value = settings.get(name).cloned();
        value.ok_or_else(|| Error::Internal(anyhow::anyhow!("{} has no {name}", row.id)))
    };
    Ok(Service {
        entity_id: address("metadata")?,
        callback_url: address("callback")?,
        certificate: need("certificate")?.expose().to_owned(),
        private_key: need("private_key")?,
    })
}

/// Written here and not by the helper, because the provider needs it before the helper runs.
pub fn metadata(service: &Service) -> String {
    let lines = service.certificate.lines().filter(|line| !line.starts_with("-----"));
    let certificate: Vec<_> = lines.collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<EntityDescriptor xmlns="urn:oasis:names:tc:SAML:2.0:metadata" entityID="{entity_id}">
  <SPSSODescriptor AuthnRequestsSigned="true" WantAssertionsSigned="true" protocolSupportEnumeration="urn:oasis:names:tc:SAML:2.0:protocol">
    <KeyDescriptor use="signing">
      <KeyInfo xmlns="http://www.w3.org/2000/09/xmldsig#">
        <X509Data>
          <X509Certificate>{certificate}</X509Certificate>
        </X509Data>
      </KeyInfo>
    </KeyDescriptor>
    <AssertionConsumerService index="1" isDefault="true" Binding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST" Location="{callback_url}"/>
  </SPSSODescriptor>
</EntityDescriptor>
"#,
        entity_id = escape(&service.entity_id),
        callback_url = escape(&service.callback_url),
        certificate = certificate.join("\n"),
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

pub async fn start(
    config: &Config,
    row: &sso_connections::Model,
    settings: &Settings,
) -> Result<Start, Failure> {
    let connection = connection(&service(config, row, settings)?, settings)?;
    // `web` knows by a cookie which sign-in an answer belongs to, so this is not used for it.
    ask(config, "/start", &json!({ "connection": connection, "relay_state": "podnest" })).await
}

pub async fn finish(
    config: &Config,
    row: &sso_connections::Model,
    settings: &Settings,
    request_id: &str,
    response: &str,
) -> Result<Person, Failure> {
    let connection = connection(&service(config, row, settings)?, settings)?;
    let body = json!({
        "connection": connection, "request_id": request_id, "saml_response": response,
    });
    ask(config, "/finish", &body).await
}

fn connection(service: &Service, settings: &Settings) -> Result<Value> {
    let need = |name: &str| {
        let value = settings.get(name).map(Secret::expose);
        value.ok_or_else(|| Error::conflict("This company login has no metadata yet."))
    };
    Ok(json!({
        "entity_id": service.entity_id,
        "callback_url": service.callback_url,
        "certificate": service.certificate,
        "private_key": service.private_key.expose(),
        "idp_issuer": need("idp_issuer")?,
        "idp_sign_in_url": need("idp_sign_in_url")?,
        "idp_certificates": certificates(need("idp_certificates")?),
    }))
}

/// Where `engine` lets the helper listen: in a folder of its own, next to `engine`'s socket.
fn socket(config: &Config) -> PathBuf {
    config.engine_socket.with_file_name("saml").join("saml.sock")
}

#[derive(Deserialize)]
struct Refusal {
    error: Reason,
}

#[derive(Deserialize)]
struct Reason {
    code: String,
    message: String,
    field: Option<String>,
}

async fn ask<T: DeserializeOwned>(config: &Config, path: &str, body: &Value) -> Result<T, Failure> {
    let answer = async {
        let stream = UnixStream::connect(socket(config)).await.map_err(|error| {
            tracing::warn!("the SAML helper does not answer: {error}");
            Error::conflict(
                "The SAML helper is not running yet. It starts by itself soon after the first \
                 SAML connection was added. Please try again in a minute.",
            )
        })?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.internal()?;
        // Ends by itself as soon as the answer has been read.
        tokio::spawn(connection);
        let request = Request::post(path)
            .header("host", "saml")
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(body.to_string())))
            .internal()?;
        let answer = sender.send_request(request).await.internal()?;
        let status = answer.status();
        let body = Limited::new(answer.into_body(), 4 * 1024 * 1024).collect().await;
        let body = body.map_err(|error| anyhow::anyhow!(error))?.to_bytes();
        Ok::<_, Error>((status, body))
    };
    let (status, body) = timeout(WAIT, answer).await.internal()??;
    if status.is_success() {
        return Ok(serde_json::from_slice(&body).internal()?);
    }
    let Refusal { error } = serde_json::from_slice(&body).internal()?;
    Err(match error.code.as_str() {
        "refused" => Failure::Refused(error.message),
        "invalid" => Error::invalid(error.field.unwrap_or_default(), error.message).into(),
        "too_large" => Failure::Refused("The provider's answer is too large.".to_owned()),
        code => Error::Internal(anyhow::anyhow!("the SAML helper answered {code}")).into(),
    })
}
