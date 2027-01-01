//! Servers with a certificate that no public authority signed, such as a storage at home.
//!
//! A person pastes the server's own certificate, or the one of the authority that signed it. It
//! counts only for the settings it is saved with, and public certificates stay good too. The check
//! is never switched off.

use std::{error::Error as StdError, io, sync::Arc};

use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Error, Result};
use reqwest::ClientBuilder;
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use rustls_platform_verifier::Verifier;

/// The setting that holds the certificate.
pub(crate) const FIELD: &str = "certificate";

const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";

/// Makes a client also trust the certificates in `pem`.
pub(super) fn add(client: ClientBuilder, pem: &str) -> Result<ClientBuilder> {
    let given = read(pem)?;
    let mut roots = RootCertStore::empty();
    for one in &given {
        roots.add(one.clone()).map_err(|_| unreadable())?;
    }
    let provider = Arc::new(aws_lc_rs::default_provider());
    let usual = Verifier::new_with_extra_roots(given.clone(), provider.clone())
        .map_err(|error| Error::Internal(error.into()))?;
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| Error::Internal(error.into()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Trust { given, usual }))
        .with_no_client_auth();
    Ok(client.tls_backend_preconfigured(config))
}

/// Takes it in any shape that a form leaves it in, also without its line breaks.
fn read(pem: &str) -> Result<Vec<CertificateDer<'static>>> {
    // This field is shown again, so a key must not get in.
    if pem.contains("PRIVATE KEY") {
        let message = "This holds a private key. Enter only the certificate, and treat the key as \
                       known to others if you sent it anywhere.";
        return Err(Error::invalid(FIELD, message));
    }
    let mut found = Vec::new();
    let mut rest = pem;
    while let Some((_, start)) = rest.split_once(BEGIN) {
        let (text, after) = start.split_once(END).ok_or_else(unreadable)?;
        let text: String = text.split_whitespace().collect();
        found.push(BASE64_STANDARD.decode(text).map_err(|_| unreadable())?.into());
        rest = after;
    }
    if found.is_empty() { Err(unreadable()) } else { Ok(found) }
}

fn unreadable() -> Error {
    Error::invalid(FIELD, format!("This is not a certificate. It must start with {BEGIN}."))
}

/// Whether a request failed because of the server's certificate.
pub(super) fn is_cause_of(error: &(dyn StdError + 'static)) -> bool {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(rustls::Error::InvalidCertificate(_)) = error.downcast_ref() {
            return true;
        }
        next = match error.downcast_ref::<io::Error>() {
            // It leaves out the error in it when it is asked for its source.
            Some(outer) => outer.get_ref().map(|inner| inner as _),
            None => error.source(),
        };
    }
    false
}

#[derive(Debug)]
struct Trust {
    given: Vec<CertificateDer<'static>>,
    usual: Verifier,
}

impl ServerCertVerifier for Trust {
    fn verify_server_cert(
        &self,
        server: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // Exactly the certificate that the person entered. Only its owner has the key for it, which
        // the signature proves. The usual check would refuse many that a NAS or `openssl` makes for
        // itself: they are marked as an authority, or name no address.
        if self.given.iter().any(|given| given == server) {
            return Ok(ServerCertVerified::assertion());
        }
        self.usual.verify_server_cert(server, others, name, ocsp, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls12_signature(message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls13_signature(message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.usual.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, date_time_ymd,
    };
    use rustls::{ServerConfig, pki_types::PrivateKeyDer};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use tokio_rustls::TlsAcceptor;

    use super::*;
    use crate::{Settings, backup_stores::BackupStore, http::Http, open};

    fn params(name: &str, is_ca: bool) -> CertificateParams {
        let mut params = CertificateParams::new([name.to_owned()]).unwrap();
        if is_ca {
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        }
        params
    }

    /// A certificate that signed itself, as PEM, with its key.
    fn own(params: CertificateParams) -> (String, CertificateDer<'static>, KeyPair) {
        let key = KeyPair::generate().unwrap();
        let made = params.self_signed(&key).unwrap();
        (made.pem(), made.der().clone(), key)
    }

    /// A server that says yes to everything. Returns its address.
    async fn server(certificate: CertificateDer<'static>, key: &KeyPair) -> String {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .unwrap();
        let accept = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let accept = accept.clone();
                tokio::spawn(async move {
                    let Ok(mut client) = accept.accept(client).await else { return };
                    let _ = client.read(&mut [0; 4096]).await;
                    let answer =
                        b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                    let _ = client.write_all(answer).await;
                    let _ = client.shutdown().await;
                });
            }
        });
        format!("https://localhost:{port}")
    }

    async fn ask(url: &str, pem: Option<&str>) -> Result<()> {
        let pem = pem.map(|pem| (FIELD.to_owned(), Secret::from(pem)));
        let http = Http::trusting("The storage", &Settings::from_iter(pem))?;
        http.send(http.get(url)).await.map(|_| ())
    }

    #[tokio::test]
    async fn the_servers_own_certificate_is_trusted_once_it_is_entered() {
        // The last two are like those that devices make: an authority, and for another name.
        for (name, is_ca) in [("localhost", false), ("localhost", true), ("nas", true)] {
            let (pem, der, key) = own(params(name, is_ca));
            let url = server(der, &key).await;
            let error = ask(&url, None).await.unwrap_err();
            assert!(error.public_message().contains("does not trust"), "{error}");
            ask(&url, Some(&pem)).await.unwrap();
            // A field of one line joins the lines or puts spaces there.
            ask(&url, Some(&pem.replace('\n', ""))).await.unwrap();
            ask(&url, Some(&pem.replace('\n', " "))).await.unwrap();

            // Another one of the same name is refused.
            let (other, ..) = own(params(name, is_ca));
            let error = ask(&url, Some(&other)).await.unwrap_err();
            assert!(error.public_message().contains("does not trust"), "{error}");
            ask(&url, Some(&format!("{other}{pem}"))).await.unwrap();
        }
    }

    #[tokio::test]
    async fn an_own_authority_is_trusted_for_the_right_name_and_time() {
        let authority =
            CertifiedIssuer::self_signed(params("home", true), KeyPair::generate().unwrap());
        let authority = authority.unwrap();
        let old = {
            let mut old = params("localhost", false);
            old.not_after = date_time_ymd(2020, 1, 1);
            old
        };
        for (params, works) in
            [(params("localhost", false), true), (params("nas", false), false), (old, false)]
        {
            let key = KeyPair::generate().unwrap();
            let signed = params.signed_by(&key, &authority).unwrap();
            let url = server(signed.der().clone(), &key).await;
            assert!(ask(&url, None).await.is_err());
            assert_eq!(ask(&url, Some(&authority.pem())).await.is_ok(), works);
        }
    }

    #[tokio::test]
    async fn a_copied_certificate_is_worth_nothing_without_its_key() {
        let (pem, der, _) = own(params("localhost", false));
        let thief = KeyPair::generate().unwrap();
        let signer = aws_lc_rs::sign::any_supported_type(
            &PrivateKeyDer::try_from(thief.serialize_der()).unwrap(),
        );
        let certified = rustls::sign::CertifiedKey::new(vec![der], signer.unwrap());
        let provider = Arc::new(aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(certified)));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("https://localhost:{}", listener.local_addr().unwrap().port());
        tokio::spawn(async move {
            let accept = TlsAcceptor::from(Arc::new(config));
            while let Ok((client, _)) = listener.accept().await {
                assert!(accept.accept(client).await.is_err(), "the client trusted the thief");
            }
        });
        assert!(ask(&url, Some(&pem)).await.is_err());
    }

    #[test]
    fn mistakes_are_named_when_it_is_saved() {
        let (pem, _, key) = own(params("localhost", false));
        let cut = &pem[..pem.len() / 2];
        let both = format!("{pem}{}", key.serialize_pem());
        let empty = format!("{BEGIN}\n{END}");
        for (id, more) in [("s3", "bucket"), ("webdav", "username")] {
            for (wrong, says) in [
                ("hello", "not a certificate"),
                (cut, "not a certificate"),
                (&*empty, "not a certificate"),
                (&*both, "private key"),
            ] {
                let settings = Settings::from([
                    ("url".into(), Secret::from("https://nas.test")),
                    (more.into(), Secret::from("backups")),
                    ("access_key".into(), Secret::from("key")),
                    ("secret_key".into(), Secret::from("secret")),
                    (FIELD.into(), Secret::from(wrong)),
                ]);
                let error = open::<dyn BackupStore>(id, settings).err().unwrap();
                assert!(
                    matches!(&error, Error::Invalid { field, .. } if field == FIELD),
                    "{error}"
                );
                assert!(error.public_message().contains(says), "{error}");
            }
        }
    }
}
