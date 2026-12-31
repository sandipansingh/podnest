//! Amazon ECR. A person's keys get a password that works for 12 hours:
//! <https://docs.aws.amazon.com/AmazonECR/latest/APIReference/API_GetAuthorizationToken.html>

use std::time::SystemTime;

use async_trait::async_trait;
use base64::prelude::{BASE64_STANDARD, Engine as _};
use http::HeaderValue;
use podnest_core::{Error, OrInternal, Result, Secret};
use reqwest::Method;
use serde::Deserialize;
use url::Url;

use super::{Checked, ImageRegistry, Login, plain::address};
use crate::{Field, Label, Provider, Settings, aws::Signer, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn ImageRegistry> {
        id: "amazon_ecr",
        name: "Amazon ECR",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "address",
                "Address",
                "What the names of your images start with, such as \
                 123456789012.dkr.ecr.eu-west-1.amazonaws.com.",
            ),
            Field::secret(
                "access_key_id",
                "Access key ID",
                "Of an IAM user with the policy AmazonEC2ContainerRegistryPullOnly. Create the \
                 key in the AWS console under IAM, Users, Security credentials.",
            ),
            Field::secret(
                "secret_access_key",
                "Secret access key",
                "AWS shows it once, when the access key is created.",
            ),
        ],
        open: |settings| Ok(Box::new(Ecr::new(settings)?)),
    }
}

const NAME: &str = "Amazon ECR";

struct Ecr {
    http: Http,
    address: String,
    api: Url,
    signer: Signer,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    authorization_data: Vec<Authorization>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Authorization {
    authorization_token: Secret,
}

impl Ecr {
    fn new(mut settings: Settings) -> Result<Self> {
        // Trimmed first, so that the values hidden from errors are the ones that are sent.
        for value in settings.values_mut() {
            *value = Secret::from(value.expose().trim());
        }
        let address = address(&settings, "address")?;
        let (region, end) = region_of(&address).ok_or_else(|| {
            let message = "An address at Amazon ECR looks like \
                           123456789012.dkr.ecr.eu-west-1.amazonaws.com.";
            Error::invalid("address", message)
        })?;
        Ok(Self {
            http: Http::new(NAME, &settings)?,
            api: Url::parse(&format!("https://ecr.{region}.{end}/")).internal()?,
            signer: Signer {
                access_key_id: settings.need("access_key_id")?,
                secret_access_key: settings.need("secret_access_key")?,
                session_token: None,
                region: region.to_owned(),
                service: "ecr",
            },
            address,
        })
    }
}

#[async_trait]
impl ImageRegistry for Ecr {
    fn address(&self) -> &str {
        &self.address
    }

    async fn login(&self, _: Checked) -> Result<Login> {
        let body = b"{}";
        let given = [
            ("content-type", "application/x-amz-json-1.1"),
            ("x-amz-target", "AmazonEC2ContainerRegistry_V20150921.GetAuthorizationToken"),
        ];
        let mut request = self.http.post(self.api.clone());
        for (name, value) in
            self.signer.sign(&Method::POST, &self.api, &given, body, SystemTime::now())
        {
            // Nobody can use keys that HTTP cannot carry, so they are wrong.
            let mut value = HeaderValue::try_from(value).map_err(|_| {
                Error::invalid("connection", format!("The access key for {NAME} is wrong."))
            })?;
            value.set_sensitive(name == "authorization");
            request = request.header(name, value);
        }
        let answer: Answer = self.http.json(request.body(&body[..])).await?;
        // The user name and the password, with a colon in between.
        let read = |one: &Authorization| {
            let text = BASE64_STANDARD.decode(one.authorization_token.expose()).ok()?;
            let (username, password) = str::from_utf8(&text).ok()?.split_once(':')?;
            Some(Login {
                registry: self.address.clone(),
                username: username.to_owned(),
                password: password.into(),
            })
        };
        answer
            .authorization_data
            .first()
            .and_then(read)
            .ok_or_else(|| self.http.error("gave an answer that Podnest does not understand."))
    }
}

/// The region in an address, and the end of all addresses there. Both become a part of another
/// address, so nothing else may be in them.
fn region_of(address: &str) -> Option<(&str, &str)> {
    let (account, rest) = address.split_once(".dkr.ecr.")?;
    let (region, end) = rest.split_once('.')?;
    let fine = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    let ok = account.len() == 12
        && account.bytes().all(|byte| byte.is_ascii_digit())
        && !region.is_empty()
        && region.bytes().all(fine)
        && matches!(end, "amazonaws.com" | "amazonaws.com.cn");
    ok.then_some((region, end))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::registries::login_for;

    const SHOP: &str = "123456789012.dkr.ecr.eu-west-1.amazonaws.com";

    fn ecr(address: &str) -> Result<Ecr> {
        let values = [
            ("address", address),
            ("access_key_id", "AKIDEXAMPLE"),
            ("secret_access_key", " hunter2\n"),
        ];
        Ecr::new(Settings::from(values.map(|(id, v)| (id.to_owned(), Secret::from(v)))))
    }

    async fn answering(status: u16, body: serde_json::Value) -> (Ecr, MockServer) {
        let server = MockServer::start().await;
        let target = "AmazonEC2ContainerRegistry_V20150921.GetAuthorizationToken";
        Mock::given(method("POST"))
            .and(path("/"))
            .and(header("x-amz-target", target))
            .and(header("content-type", "application/x-amz-json-1.1"))
            .and(body_string("{}"))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        (Ecr { api: server.uri().parse().unwrap(), ..ecr(SHOP).unwrap() }, server)
    }

    #[tokio::test]
    async fn keys_get_a_password_for_docker() {
        let token = BASE64_STANDARD.encode("AWS:short:lived");
        let (ecr, server) =
            answering(200, json!({ "authorizationData": [{ "authorizationToken": token }] })).await;
        let login = login_for(&ecr, &format!("{SHOP}/shop:1")).await.unwrap();
        assert_eq!((login.registry.as_str(), login.username.as_str()), (SHOP, "AWS"));
        assert_eq!(login.password.expose(), "short:lived");
        let sent = &server.received_requests().await.unwrap()[0];
        let signature = sent.headers["authorization"].to_str().unwrap();
        assert!(signature.contains("Credential=AKIDEXAMPLE/"), "{signature}");
        assert!(signature.contains("/eu-west-1/ecr/aws4_request"), "{signature}");
    }

    #[tokio::test]
    async fn a_refusal_and_a_strange_answer_are_explained_without_the_keys() {
        let refusal = json!({ "__type": "UnrecognizedClientException",
            "message": "The token hunter2 is invalid." });
        let strange = json!({ "authorizationData": [{ "authorizationToken": "hunter2?" }] });
        let empty = json!({ "authorizationData": [] });
        for (status, body) in [(400, refusal), (200, strange), (200, empty)] {
            let (ecr, _server) = answering(status, body).await;
            let error = login_for(&ecr, &format!("{SHOP}/shop:1")).await.unwrap_err();
            assert!(error.public_message().contains("Amazon ECR"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }

    #[test]
    fn the_region_comes_from_the_address() {
        for (address, api) in [
            (SHOP, "https://ecr.eu-west-1.amazonaws.com/"),
            (
                "123456789012.dkr.ecr.cn-north-1.amazonaws.com.cn",
                "https://ecr.cn-north-1.amazonaws.com.cn/",
            ),
        ] {
            assert_eq!(ecr(address).unwrap().api.as_str(), api);
        }
        for wrong in [
            "thief.example",
            "123456789012.dkr.ecr.eu-west-1.amazonaws.com.thief.example",
            "123456789012.dkr.ecr.a.thief.amazonaws.com",
            "1234.dkr.ecr.eu-west-1.amazonaws.com",
            "123456789012.dkr.ecr.eu-west-1.amazonaws.com:444",
            "123456789012.dkr.ecr..amazonaws.com",
            "public.ecr.aws",
        ] {
            let error = ecr(wrong).err().unwrap();
            assert!(
                matches!(&error, Error::Invalid { field, .. } if field == "address"),
                "{wrong}"
            );
        }
    }
}
