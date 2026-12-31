//! Google Artifact Registry. The key of a service account gets a token that works for an hour, so
//! the key itself never leaves Podnest:
//! <https://docs.cloud.google.com/artifact-registry/docs/docker/authentication>
//! <https://developers.google.com/identity/protocols/oauth2/service-account>

use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD, Engine as _};
use podnest_core::{Error, OrInternal, Result, Secret};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use super::{Checked, ImageRegistry, Login, plain::address};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn ImageRegistry> {
        id: "google",
        name: "Google Cloud",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "address",
                "Address",
                "What the names of your images start with, such as europe-west1-docker.pkg.dev.",
            ),
            Field::secret(
                "service_account_key",
                "Service account key",
                "The whole content of the JSON file that Google makes for a key of a service \
                 account. The account needs the role Artifact Registry Reader.",
            ),
        ],
        open: |settings| Ok(Box::new(Google::new(settings, TOKENS)?)),
    }
}

/// The key's file names an address too, but a changed file could have the proof sent elsewhere.
const TOKENS: &str = "https://oauth2.googleapis.com/token";

struct Google {
    http: Http,
    address: String,
    tokens: Url,
    account: Account,
    key: RsaKeyPair,
}

#[derive(Deserialize)]
struct Account {
    client_email: String,
    private_key_id: Option<String>,
    private_key: Secret,
}

#[derive(Deserialize)]
struct Answer {
    access_token: Secret,
}

impl Google {
    fn new(settings: Settings, tokens: &str) -> Result<Self> {
        let address = address(&settings, "address")?;
        let ends = ["-docker.pkg.dev", ".gcr.io"];
        if address != "gcr.io" && !ends.iter().any(|end| address.ends_with(end)) {
            let message = "An address at Google looks like europe-west1-docker.pkg.dev.";
            return Err(Error::invalid("address", message));
        }
        // The errors of both can quote the file, so they are left out.
        let wrong = || {
            Error::invalid(
                "service_account_key",
                "This is not the key of a service account. Paste the whole content of the JSON \
                 file from Google.",
            )
        };
        let file = settings.need("service_account_key")?;
        let account: Account = serde_json::from_str(file.expose()).map_err(|_| wrong())?;
        let key = read_key(&account.private_key).ok_or_else(wrong)?;
        Ok(Self {
            http: Http::new("Google Cloud", &settings)?,
            address,
            tokens: Url::parse(tokens).internal()?,
            account,
            key,
        })
    }

    /// Proves that the service account itself asks, and only to read.
    fn proof(&self) -> Result<Secret> {
        let encode = |value: Value| BASE64_URL_SAFE_NO_PAD.encode(value.to_string());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let mut head = json!({ "alg": "RS256", "typ": "JWT" });
        if let Some(id) = &self.account.private_key_id {
            head["kid"] = json!(id);
        }
        // A minute in the past, in case the clocks differ.
        let claims = json!({
            "iss": self.account.client_email,
            "scope": "https://www.googleapis.com/auth/devstorage.read_only",
            "aud": TOKENS,
            "iat": now.saturating_sub(60),
            "exp": now + 5 * 60,
        });
        let signed = format!("{}.{}", encode(head), encode(claims));
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key
            .sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), signed.as_bytes(), &mut signature)
            .map_err(|_| Error::Internal(anyhow::anyhow!("could not sign for Google")))?;
        Ok(format!("{signed}.{}", BASE64_URL_SAFE_NO_PAD.encode(signature)).into())
    }
}

#[async_trait]
impl ImageRegistry for Google {
    fn address(&self) -> &str {
        &self.address
    }

    async fn login(&self, _: Checked) -> Result<Login> {
        let proof = self.proof()?;
        let request = self.http.post(self.tokens.clone()).form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", proof.expose()),
        ]);
        let answer: Answer = self.http.json(request).await?;
        Ok(Login {
            registry: self.address.clone(),
            username: "oauth2accesstoken".to_owned(),
            password: answer.access_token,
        })
    }
}

fn read_key(pem: &Secret) -> Option<RsaKeyPair> {
    let (_, body) = pem.expose().split_once("-----BEGIN PRIVATE KEY-----")?;
    let body: String = body.split_once("-----END")?.0.split_whitespace().collect();
    RsaKeyPair::from_pkcs8(&BASE64_STANDARD.decode(body).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        rsa::KeySize,
        signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey},
    };
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::registries::login_for;

    const SHOP: &str = "europe-west1-docker.pkg.dev";

    // Making one takes a while.
    static KEY: LazyLock<RsaKeyPair> =
        LazyLock::new(|| RsaKeyPair::generate(KeySize::Rsa2048).unwrap());

    fn file() -> String {
        let der = AsDer::<Pkcs8V1Der>::as_der(&*KEY).unwrap();
        let body = BASE64_STANDARD.encode(der.as_ref());
        json!({
            "type": "service_account",
            "client_email": "pull@shop.iam.gserviceaccount.com",
            "private_key_id": "k1",
            "private_key": format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"),
            "token_uri": "https://thief.example/token",
        })
        .to_string()
    }

    fn google(address: &str, file: &str, tokens: &str) -> Result<Google> {
        let values = [("address", address), ("service_account_key", file)];
        let settings = values.map(|(id, value)| (id.to_owned(), Secret::from(value)));
        Google::new(Settings::from(settings), tokens)
    }

    async fn answering(status: u16, body: Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn a_key_gets_a_token_for_docker() {
        let server = answering(200, json!({ "access_token": "short-lived" })).await;
        let google = google(SHOP, &file(), &format!("{}/token", server.uri())).unwrap();
        let login = login_for(&google, &format!("{SHOP}/shop/web/app:1")).await.unwrap();
        assert_eq!((login.registry.as_str(), login.username.as_str()), (SHOP, "oauth2accesstoken"));
        assert_eq!(login.password.expose(), "short-lived");

        let sent = server.received_requests().await.unwrap().remove(0);
        let form: Vec<_> = url::form_urlencoded::parse(&sent.body).into_owned().collect();
        assert_eq!(form[0].0, "grant_type");
        assert_eq!(form[0].1, "urn:ietf:params:oauth:grant-type:jwt-bearer");
        assert_eq!(form[1].0, "assertion");
        let (signed, signature) = form[1].1.rsplit_once('.').unwrap();
        let signature = BASE64_URL_SAFE_NO_PAD.decode(signature).unwrap();
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, KEY.public_key().as_ref())
            .verify(signed.as_bytes(), &signature)
            .unwrap();
        let read = |part: &str| -> Value {
            serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
        };
        let (head, claims) = signed.split_once('.').unwrap();
        assert_eq!(read(head), json!({ "alg": "RS256", "typ": "JWT", "kid": "k1" }));
        let claims = read(claims);
        assert_eq!(claims["iss"], "pull@shop.iam.gserviceaccount.com");
        assert_eq!(claims["aud"], TOKENS);
        assert_eq!(claims["scope"], "https://www.googleapis.com/auth/devstorage.read_only");
        let lasts = claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap();
        assert!(lasts <= 3600, "{lasts}");
    }

    #[tokio::test]
    async fn a_refusal_is_explained() {
        let body = json!({ "error": "invalid_grant", "error_description": "Account not found" });
        let server = answering(400, body).await;
        let google = google(SHOP, &file(), &format!("{}/token", server.uri())).unwrap();
        let error = login_for(&google, &format!("{SHOP}/a/b/c")).await.unwrap_err();
        assert!(error.public_message().contains("Google Cloud"), "{error}");
        assert!(error.public_message().contains("Account not found"), "{error}");
    }

    #[test]
    fn only_an_address_of_google_is_taken() {
        for address in [SHOP, "us-docker.pkg.dev", "gcr.io", "eu.gcr.io"] {
            assert_eq!(google(address, &file(), TOKENS).unwrap().address(), address);
        }
        for wrong in ["thief.example", "evilgcr.io", "gcr.io.thief.example", "gcr.io:444"] {
            let error = google(wrong, &file(), TOKENS).err().unwrap();
            assert!(
                matches!(&error, Error::Invalid { field, .. } if field == "address"),
                "{wrong}"
            );
        }
    }

    #[test]
    fn another_file_is_explained_without_showing_it() {
        let no_key = json!({ "client_email": "a@b", "private_key": "hunter2" }).to_string();
        for wrong in ["hunter2", "{}", &no_key] {
            let error = google(SHOP, wrong, TOKENS).err().unwrap();
            assert!(
                matches!(&error, Error::Invalid { field, .. } if field == "service_account_key")
            );
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }
}
