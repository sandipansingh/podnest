//! AWS Systems Manager Parameter Store:
//! <https://docs.aws.amazon.com/systems-manager/latest/APIReference/API_GetParameters.html>
//!
//! A path is the parameter's name or ARN, such as `/shop/production/DATABASE_URL`. The first `/`
//! can be left out. If the parameter holds a JSON object, `#` picks one value of it:
//! `/shop/production#DATABASE_URL`.

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde::Deserialize;
use serde_json::json;

use super::{
    SecretStore,
    aws_secrets_manager::{
        ACCESS_KEY_ID, Aws, REGION, SECRET_ACCESS_KEY, SESSION_TOKEN, Service, pick, split,
    },
};
use crate::{Field, Label, Provider};

inventory::submit! {
    Provider::<dyn SecretStore> {
        id: "aws_parameter_store",
        name: "AWS Parameter Store",
        label: Label::Experimental,
        fields: &[
            Field {
                help: "Where the parameters are kept, such as eu-west-1. Paths then look like \
                       /shop/production/DATABASE_URL. The keys need the permission \
                       ssm:GetParameters.",
                ..REGION
            },
            ACCESS_KEY_ID,
            SECRET_ACCESS_KEY,
            SESSION_TOKEN,
        ],
        open: |settings| Ok(Box::new(ParameterStore(Aws::new(SERVICE, settings)?))),
    }
}

const SERVICE: Service = Service { name: "AWS Parameter Store", id: "ssm" };

struct ParameterStore(Aws);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    #[serde(default)]
    parameters: Vec<Parameter>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Parameter {
    value: String,
}

#[async_trait]
impl SecretStore for ParameterStore {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (name, value) = split(path)?;
        // AWS wants the first `/` of a path, and people often leave it out.
        let name = if name.contains('/') && !name.starts_with('/') && !name.starts_with("arn:") {
            format!("/{name}")
        } else {
            name.to_owned()
        };
        let body = json!({ "Names": [name], "WithDecryption": true });
        let answer: Answer = self.0.call("AmazonSSM.GetParameters", body).await?;
        // A name that is not there is listed apart, without an error.
        let found = answer.parameters.into_iter().next();
        let found = found.ok_or_else(|| Error::not_found("parameter in AWS Parameter Store"))?;
        pick(found.value, value)
    }
}

#[cfg(test)]
mod tests {
    use url::Url;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::{
        super::aws_secrets_manager::tests::{TOKEN, assert_holds_no_key, settings},
        *,
    };

    fn store(server: &MockServer) -> ParameterStore {
        let mut aws = Aws::new(SERVICE, settings("eu-west-1")).unwrap();
        aws.url = Url::parse(&server.uri()).unwrap();
        ParameterStore(aws)
    }

    async fn holding(name: &str, value: &str) -> MockServer {
        let server = MockServer::start().await;
        // GetParameters, not GetParameter, because it names what is missing without an error.
        Mock::given(method("POST"))
            .and(header("x-amz-target", "AmazonSSM.GetParameters"))
            .and(header("x-amz-security-token", TOKEN))
            .and(body_json(json!({ "Names": [name], "WithDecryption": true })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "Parameters": [{ "Name": name, "Type": "SecureString", "Value": value }],
                "InvalidParameters": [],
            })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn aws_parameter_store_works_against_a_stand_in() {
        let server = holding("/shop/production/URL", "postgres://db").await;
        let store = store(&server);
        for path in ["/shop/production/URL", "shop/production/URL"] {
            assert_eq!(store.read(path).await.unwrap().expose(), "postgres://db", "{path}");
        }
    }

    #[tokio::test]
    async fn a_single_word_and_an_arn_are_sent_as_they_are() {
        for name in ["DATABASE_URL", "arn:aws:ssm:eu-west-1:1:parameter/shop/URL"] {
            let server = holding(name, "value").await;
            assert_eq!(store(&server).read(name).await.unwrap().expose(), "value");
        }
    }

    #[tokio::test]
    async fn a_name_picks_from_a_json_value() {
        let server = holding("/shop", r#"{"A":"one","B":"two"}"#).await;
        assert_eq!(store(&server).read("/shop#B").await.unwrap().expose(), "two");
        let error = store(&server).read("/shop#C").await.unwrap_err();
        assert_eq!(error.code(), "not_found");
    }

    #[tokio::test]
    async fn a_missing_parameter_is_not_found() {
        let server = MockServer::start().await;
        let answer = json!({ "Parameters": [], "InvalidParameters": ["/shop/staging"] });
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
        let error = store(&server).read("/shop/staging").await.unwrap_err();
        assert_eq!(error.code(), "not_found");
    }

    #[tokio::test]
    async fn an_empty_path_is_not_sent() {
        let server = MockServer::start().await;
        for path in ["", " ", "#A"] {
            let error = store(&server).read(path).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{path:?}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn aws_parameter_store_explains_a_refusal_without_keys() {
        let server = MockServer::start().await;
        let answer = json!({ "__type": "UnrecognizedClientException", "message": TOKEN });
        Mock::given(any())
            .respond_with(ResponseTemplate::new(400).set_body_json(answer))
            .mount(&server)
            .await;
        let error = store(&server).read("/shop").await.unwrap_err();
        assert!(error.public_message().contains("AWS Parameter Store"), "{error}");
        assert_holds_no_key(&error);
    }
}
