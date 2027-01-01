//! Vault of Oracle Cloud (OCI):
//! <https://docs.oracle.com/en-us/iaas/api/#/en/secretretrieval/20190301/SecretBundle/GetSecretBundleByName>
//! Each request is signed with the API key of a user:
//! <https://docs.oracle.com/iaas/Content/API/Concepts/signingrequests.htm>
//!
//! A path is the name of a secret: `database-url`. If the secret holds JSON, `#` picks one value of
//! it: `shop#DATABASE_URL`. Only Oracle's public cloud is supported, not those of governments.

use std::{collections::BTreeMap, time::SystemTime};

use async_trait::async_trait;
use aws_lc_rs::{
    digest::{SHA256, digest},
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Error, Result, Secret};
use reqwest::RequestBuilder;
use serde::Deserialize;
use serde_json::Value;
use url::{Position, Url};

use super::SecretStore;
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

const NAME: &str = "OCI Vault";

inventory::submit! {
    Provider::<dyn SecretStore> {
        id: "oci_vault",
        name: "Oracle Cloud (OCI) Vault",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "vault_id",
                "Vault OCID",
                "On the page of the vault. It starts with ocid1.vault. A path is the name of a \
                 secret, such as database-url. If the secret holds JSON, shop#DATABASE_URL picks \
                 one value.",
            ),
            Field::text(
                "region",
                "Region",
                "From the configuration file that Oracle shows after you add an API key, such as \
                 eu-frankfurt-1.",
            ),
            Field::text("tenancy", "Tenancy OCID", "From the same file."),
            Field::text("user", "User OCID", "From the same file."),
            Field::text("fingerprint", "Fingerprint", "From the same file."),
            Field::secret(
                "private_key",
                "Private key",
                "The whole content of the .pem file of that API key. The user's group needs the \
                 policy \"read secret-bundles\".",
            ),
        ],
        open: |settings| Ok(Box::new(OciVault::new(settings)?)),
    }
}

struct OciVault {
    http: Http,
    url: Url,
    vault: String,
    /// Who signs: the tenancy, the user and the key.
    signer: String,
    key: RsaKeyPair,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bundle {
    secret_bundle_content: Content,
}

/// Oracle knows only this form today.
#[derive(Deserialize)]
struct Content {
    content: Secret,
}

impl OciVault {
    fn new(settings: Settings) -> Result<Self> {
        let region = settings.need("region")?.expose().trim().to_ascii_lowercase();
        // It becomes a part of the address, so it must not lead anywhere else.
        if region.is_empty() || !region.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(Error::invalid("region", "A region looks like eu-frankfurt-1."));
        }
        let url = format!("https://secrets.vaults.{region}.oci.oraclecloud.com");
        let ocid = |field: &str, kind: &str| {
            let id = settings.need(field)?.expose().trim().to_owned();
            let fine = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
            if !id.starts_with(&format!("ocid1.{kind}.")) || !id.bytes().all(fine) {
                let message = format!("This OCID starts with ocid1.{kind}.");
                return Err(Error::invalid(field, message));
            }
            Ok(id)
        };
        let fingerprint = settings.need("fingerprint")?.expose().trim().to_ascii_lowercase();
        if !fingerprint.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
            let message = "A fingerprint looks like 20:3b:97:13 and so on.";
            return Err(Error::invalid("fingerprint", message));
        }
        Ok(Self {
            url: Url::parse(&url).map_err(|_| Error::invalid("region", "This is no region."))?,
            vault: ocid("vault_id", "vault")?,
            signer: format!(
                "{}/{}/{fingerprint}",
                ocid("tenancy", "tenancy")?,
                ocid("user", "user")?
            ),
            key: read_key(&settings.need("private_key")?)?,
            http: Http::new(NAME, &settings)?,
        })
    }

    /// A signed request without a body. Oracle wants a `POST`, although it only reads.
    fn request(&self, url: Url, now: SystemTime) -> Result<RequestBuilder> {
        let body = BASE64_STANDARD.encode(digest(&SHA256, b""));
        let signed = [
            ("date", httpdate::fmt_http_date(now)),
            (
                "(request-target)",
                format!("post {}", &url[Position::BeforePath..Position::AfterQuery]),
            ),
            ("host", url[Position::BeforeHost..Position::AfterPort].to_owned()),
            ("content-length", "0".to_owned()),
            ("content-type", "application/json".to_owned()),
            ("x-content-sha256", body),
        ];
        let names = signed.each_ref().map(|(name, _)| *name).join(" ");
        let text = signed.each_ref().map(|(name, value)| format!("{name}: {value}")).join("\n");
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key
            .sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), text.as_bytes(), &mut signature)
            .map_err(|_| Error::invalid("private_key", "This key cannot sign."))?;
        let login = format!(
            "Signature version=\"1\",headers=\"{names}\",keyId=\"{}\",algorithm=\"rsa-sha256\",\
             signature=\"{}\"",
            self.signer,
            BASE64_STANDARD.encode(signature)
        );
        let mut request = self.http.post(url).header("authorization", login).body("");
        for (name, value) in signed {
            // The client writes the host itself.
            if !matches!(name, "(request-target)" | "host") {
                request = request.header(name, value);
            }
        }
        Ok(request)
    }
}

fn read_key(pem: &Secret) -> Result<RsaKeyPair> {
    let wrong = || {
        let message = "This is not a private key without a password. Paste the whole content of the \
                       .pem file that Oracle made for the API key.";
        Error::invalid("private_key", message)
    };
    let (_, rest) = pem.expose().split_once("PRIVATE KEY-----").ok_or_else(wrong)?;
    let (body, _) = rest.split_once("-----END").ok_or_else(wrong)?;
    let der = BASE64_STANDARD.decode(body.split_whitespace().collect::<String>());
    let der = der.map_err(|_| wrong())?;
    RsaKeyPair::from_pkcs8(&der).or_else(|_| RsaKeyPair::from_der(&der)).map_err(|_| wrong())
}

#[async_trait]
impl SecretStore for OciVault {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (secret, key) = match path.split_once('#') {
            Some((secret, key)) => (secret, Some(key)),
            None => (path, None),
        };
        let fine = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
        if secret.is_empty() || !secret.bytes().all(fine) {
            let message = "A path is the name of a secret: letters, digits, dashes, underscores \
                           and dots.";
            return Err(Error::invalid("path", message));
        }
        let mut url = join(&self.url, ["20190301", "secretbundles", "actions", "getByName"])?;
        url.query_pairs_mut().append_pair("secretName", secret).append_pair("vaultId", &self.vault);
        let missing = || Error::not_found("secret in OCI Vault");
        let request = self.request(url, SystemTime::now())?;
        let bundle = match self.http.json::<Bundle>(request).await {
            Err(Error::NotFound { .. }) => return Err(missing()),
            bundle => bundle?,
        };
        let text = BASE64_STANDARD.decode(bundle.secret_bundle_content.content.expose());
        let text = text.ok().and_then(|bytes| String::from_utf8(bytes).ok());
        let value = Secret::from(text.ok_or_else(|| {
            Error::invalid("path", "This secret is not text, so it cannot be an env var.")
        })?);
        let value = match key {
            Some(key) => {
                let Ok(mut values) =
                    serde_json::from_str::<BTreeMap<String, Value>>(value.expose())
                else {
                    let message = "This secret is not JSON with names, so leave out the # part.";
                    return Err(Error::invalid("path", message));
                };
                match values.remove(key).ok_or_else(missing)? {
                    Value::String(text) => Secret::from(text),
                    other => Secret::from(other.to_string()),
                }
            }
            None => value,
        };
        if value.expose().is_empty() {
            return Err(missing());
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use aws_lc_rs::{
        encoding::AsDer,
        rsa::KeySize,
        signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey},
    };
    use serde_json::json;
    use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::*};

    use super::*;

    const PLACE: &str = "/20190301/secretbundles/actions/getByName";

    static KEY: LazyLock<RsaKeyPair> =
        LazyLock::new(|| RsaKeyPair::generate(KeySize::Rsa2048).unwrap());

    fn pem() -> String {
        let der = AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&*KEY).unwrap();
        let text = BASE64_STANDARD.encode(der.as_ref());
        format!("-----BEGIN PRIVATE KEY-----\n{text}\n-----END PRIVATE KEY-----\nOCI_API_KEY\n")
    }

    fn settings(change: &[(&str, &str)]) -> Settings {
        let pem = pem();
        let mut all = Settings::from(
            [
                ("vault_id", "ocid1.vault.oc1.eu-frankfurt-1.abc.def"),
                ("region", " eu-frankfurt-1 "),
                ("tenancy", "ocid1.tenancy.oc1..aaa"),
                ("user", "ocid1.user.oc1..bbb"),
                ("fingerprint", "20:3B:97:13"),
                ("private_key", &*pem),
            ]
            .map(|(id, value)| (id.to_owned(), Secret::from(value))),
        );
        for (id, value) in change {
            all.insert((*id).to_owned(), Secret::from(*value));
        }
        all
    }

    fn vault(server: &MockServer) -> OciVault {
        OciVault {
            url: Url::parse(&server.uri()).unwrap(),
            ..OciVault::new(settings(&[])).unwrap()
        }
    }

    async fn holding(value: &[u8]) -> MockServer {
        let server = MockServer::start().await;
        let content = json!({ "contentType": "BASE64", "content": BASE64_STANDARD.encode(value) });
        let answer = json!({ "secretId": "x", "versionNumber": 1, "secretBundleContent": content });
        Mock::given(method("POST"))
            .and(path(PLACE))
            .and(query_param("secretName", "shop"))
            .and(query_param("vaultId", "ocid1.vault.oc1.eu-frankfurt-1.abc.def"))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
        server
    }

    /// Checks the signature from what arrived, as Oracle does.
    fn is_signed(request: &Request) -> bool {
        let header = |name: &str| request.headers[name].to_str().unwrap().to_owned();
        let login = header("authorization");
        let part = |name: &str| {
            let (_, rest) = login.split_once(&format!("{name}=\"")).unwrap();
            rest.split_once('"').unwrap().0.to_owned()
        };
        assert!(login.starts_with("Signature version=\"1\","), "{login}");
        assert_eq!(part("keyId"), "ocid1.tenancy.oc1..aaa/ocid1.user.oc1..bbb/20:3b:97:13");
        assert_eq!(part("algorithm"), "rsa-sha256");
        let names = part("headers");
        for needed in ["date", "(request-target)", "host", "x-content-sha256"] {
            assert!(names.split(' ').any(|name| name == needed), "{needed} is not signed");
        }
        let text = names.split(' ').map(|name| match name {
            "(request-target)" => {
                format!("{name}: post {PLACE}?{}", request.url.query().unwrap())
            }
            name => format!("{name}: {}", header(name)),
        });
        let text = text.collect::<Vec<_>>().join("\n");
        let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, KEY.public_key());
        let signature = BASE64_STANDARD.decode(part("signature")).unwrap();
        public.verify(text.as_bytes(), &signature).is_ok()
    }

    #[tokio::test]
    async fn oci_works_against_a_stand_in() {
        let server = holding("postgres://dä".as_bytes()).await;
        let value = vault(&server).read("shop").await.unwrap();
        assert_eq!(value.expose(), "postgres://dä");
        let sent = &server.received_requests().await.unwrap()[0];
        assert!(is_signed(sent), "{sent:?}");
    }

    #[tokio::test]
    async fn a_name_picks_one_value_of_json() {
        let server = holding(br#"{"URL":"postgres://db","PORT":5432}"#).await;
        let vault = vault(&server);
        assert_eq!(vault.read("shop#URL").await.unwrap().expose(), "postgres://db");
        assert_eq!(vault.read("shop#PORT").await.unwrap().expose(), "5432");
        assert_eq!(vault.read("shop#NOPE").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn a_value_that_cannot_be_used_is_explained_without_it() {
        for (value, path) in [(&b"stored-value"[..], "shop#URL"), (&[0xff, 0xfe][..], "shop")] {
            let error = vault(&holding(value).await).read(path).await.unwrap_err();
            assert_eq!(error.code(), "invalid");
            assert!(!format!("{error} {error:?}").contains("stored-value"), "{error:?}");
        }
    }

    #[tokio::test]
    async fn a_missing_or_empty_secret_is_not_found() {
        let server = holding(b"").await;
        let vault = vault(&server);
        for path in ["shop", "other"] {
            assert_eq!(vault.read(path).await.unwrap_err().code(), "not_found", "{path}");
        }
    }

    #[tokio::test]
    async fn a_path_that_is_not_a_name_is_not_sent() {
        let server = MockServer::start().await;
        let vault = vault(&server);
        for path in ["", "a/b", "shop?x=1", "#URL", "a b", "a&vaultId=b"] {
            assert_eq!(vault.read(path).await.unwrap_err().code(), "invalid", "{path}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn oci_explains_a_refusal() {
        for status in [400, 401, 403, 500] {
            let server = MockServer::start().await;
            let body = json!({ "code": "NotAuthenticated", "message": "no" });
            let answer = ResponseTemplate::new(status).set_body_json(body);
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = vault(&server).read("shop").await.unwrap_err();
            assert!(error.public_message().contains(NAME), "{error}");
        }
    }

    #[test]
    fn what_was_filled_in_wrong_is_named() {
        assert!(OciVault::new(settings(&[])).is_ok());
        for (field, value) in [
            ("region", "eu.thief.example/"),
            ("vault_id", "ocid1.secret.oc1..a"),
            ("tenancy", "acme"),
            ("user", "ocid1.user.oc1..a\",x=\"b"),
            ("fingerprint", "hunter2"),
            ("private_key", "hunter2"),
        ] {
            let error = OciVault::new(settings(&[(field, value)])).err().unwrap();
            let named = matches!(&error, Error::Invalid { field: named, .. } if named == field);
            assert!(named, "{field}: {error:?}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }
}
