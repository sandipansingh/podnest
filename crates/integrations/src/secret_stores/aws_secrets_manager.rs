//! AWS Secrets Manager:
//! <https://docs.aws.amazon.com/secretsmanager/latest/apireference/API_GetSecretValue.html>
//!
//! A path is the secret's name or ARN, such as `shop/production`. If the secret holds a JSON
//! object, `#` picks one value of it: `shop/production#DATABASE_URL`. Without `#`, the whole text is
//! read.
//!
//! `Aws`, which signs and sends the requests, is also used by `aws_parameter_store.rs`.

use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use hmac::{Hmac, KeyInit, Mac};
use podnest_core::{Error, OrInternal, Result, Secret};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use super::SecretStore;
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

pub(super) const REGION: Field = Field::text(
    "region",
    "Region",
    "Where the secrets are kept, such as eu-west-1. The AWS console shows it at the top right.",
);
pub(super) const ACCESS_KEY_ID: Field = Field::secret(
    "access_key_id",
    "Access key ID",
    "Of an IAM user. Create one in the AWS console under IAM, Users, Security credentials.",
);
pub(super) const SECRET_ACCESS_KEY: Field = Field::secret(
    "secret_access_key",
    "Secret access key",
    "AWS shows it once, when the access key is created.",
);
pub(super) const SESSION_TOKEN: Field = Field::secret(
    "session_token",
    "Session token",
    "Only for temporary keys, which stop working after some hours. Leave empty otherwise.",
)
.optional();

inventory::submit! {
    Provider::<dyn SecretStore> {
        id: "aws_secrets_manager",
        name: "AWS Secrets Manager",
        label: Label::Experimental,
        fields: &[
            Field {
                help: "Where the secrets are kept, such as eu-west-1. Paths then look like \
                       shop/production or shop/production#DATABASE_URL. The keys need the \
                       permission secretsmanager:GetSecretValue.",
                ..REGION
            },
            ACCESS_KEY_ID,
            SECRET_ACCESS_KEY,
            SESSION_TOKEN,
        ],
        open: |settings| Ok(Box::new(SecretsManager(Aws::new(SERVICE, settings)?))),
    }
}

const CONTENT_TYPE: &str = "application/x-amz-json-1.1";
const SERVICE: Service = Service { name: "AWS Secrets Manager", id: "secretsmanager" };

pub(super) struct Service {
    pub(super) name: &'static str,
    /// The first part of its address, which is also what a signature names.
    pub(super) id: &'static str,
}

/// One service of AWS, with a person's keys.
pub(super) struct Aws {
    pub(super) http: Http,
    service: Service,
    pub(super) url: Url,
    region: String,
    access_key_id: Secret,
    secret_access_key: Secret,
    session_token: Option<Secret>,
}

impl Aws {
    pub(super) fn new(service: Service, mut settings: Settings) -> Result<Self> {
        // Keys are often copied with a space or a new line around them. They are trimmed first,
        // so that the values hidden from errors are the ones that are sent.
        for value in settings.values_mut() {
            *value = Secret::from(value.expose().trim());
        }
        let region = settings.need("region")?.expose().to_owned();
        // It becomes a part of the address, so nothing may lead elsewhere.
        if !region.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            return Err(Error::invalid("region", "A region looks like eu-west-1."));
        }
        let end = if region.starts_with("cn-") { "amazonaws.com.cn" } else { "amazonaws.com" };
        let url = Url::parse(&format!("https://{}.{region}.{end}/", service.id)).internal()?;
        Ok(Self {
            http: Http::new(service.name, &settings)?,
            service,
            url,
            region,
            access_key_id: settings.need("access_key_id")?,
            secret_access_key: settings.need("secret_access_key")?,
            session_token: settings.optional("session_token"),
        })
    }

    /// Calls one action of the JSON API.
    pub(super) async fn call<T: DeserializeOwned>(&self, target: &str, body: Value) -> Result<T> {
        let body = body.to_string().into_bytes();
        let mut request = self.http.post(self.url.clone()).header("content-type", CONTENT_TYPE);
        for (name, value) in self.sign(target, &body, SystemTime::now()) {
            request = request.header(name, value);
        }
        // Not `Http::send`, because AWS says what is wrong in the body of a 400, under names that
        // `Http` does not read.
        let answer = request.body(body).send().await.map_err(|error| self.http.failed(error))?;
        let status = answer.status();
        let bytes = answer.bytes().await.map_err(|error| self.http.failed(error))?;
        if !status.is_success() {
            return Err(self.refusal(status.as_u16(), &bytes));
        }
        // The error of serde can quote the answer, so it is left out.
        serde_json::from_slice(&bytes)
            .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))
    }

    fn refusal(&self, status: u16, body: &[u8]) -> Error {
        let body: Refusal = serde_json::from_slice(body).unwrap_or_default();
        // Some services put their own name in front: `com.amazon.coral#ExpiredTokenException`.
        let kind = body.kind.rsplit('#').next().unwrap_or_default();
        let said = self.without_keys(body.message.or(body.capital_message).unwrap_or_default());
        match kind {
            "ResourceNotFoundException" => {
                Error::not_found(format!("secret in {}", self.service.name))
            }
            "ThrottlingException" => self.http.error("wants fewer requests. Try again later."),
            // Their text quotes the request back, so it is left out.
            "InvalidSignatureException" | "IncompleteSignatureException" => self.sign_in(""),
            "AccessDeniedException" | "UnrecognizedClientException" | "ExpiredTokenException" => {
                self.sign_in(&said)
            }
            _ if status == 401 || status == 403 => self.sign_in(&said),
            _ if said.is_empty() => self.http.error(&format!("answered with the error {status}.")),
            _ => self.http.error(&format!("answered: {said}")),
        }
    }

    fn sign_in(&self, said: &str) -> Error {
        let mut message = format!(
            "{} refused the sign-in details. Check that the keys are right, not expired, and may \
             read this secret.",
            self.service.name
        );
        if !said.is_empty() {
            message = format!("{message} AWS says: {said}");
        }
        Error::invalid("connection", message)
    }

    fn without_keys(&self, text: String) -> String {
        let keys =
            [Some(&self.secret_access_key), self.session_token.as_ref(), Some(&self.access_key_id)];
        let text =
            keys.into_iter().flatten().fold(text, |text, key| text.replace(key.expose(), "***"));
        text.trim().chars().take(300).collect()
    }

    /// Signature Version 4:
    /// <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html>
    /// Returns the headers to add to a `POST /`.
    fn sign(&self, target: &str, body: &[u8], now: SystemTime) -> Vec<(&'static str, String)> {
        let time = amz_date(now);
        let date = &time[..8];
        let mut headers = vec![("x-amz-date", time.clone())];
        if let Some(token) = &self.session_token {
            headers.push(("x-amz-security-token", token.expose().to_owned()));
        }
        headers.push(("x-amz-target", target.to_owned()));

        // Signed with the two headers that the request has anyway, all sorted by name.
        let host = self.url.host_str().unwrap_or_default();
        let host = match self.url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let mut signed = vec![("content-type", CONTENT_TYPE.to_owned()), ("host", host)];
        signed.extend(headers.iter().cloned());
        let names: Vec<_> = signed.iter().map(|(name, _)| *name).collect();
        let names = names.join(";");
        let lines: String =
            signed.iter().map(|(name, value)| format!("{name}:{value}\n")).collect();
        let request = format!("POST\n/\n\n{lines}\n{names}\n{}", hex::encode(Sha256::digest(body)));

        let scope = format!("{date}/{}/{}/aws4_request", self.region, self.service.id);
        let to_sign =
            format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", hex::encode(Sha256::digest(request)));
        let start = format!("AWS4{}", self.secret_access_key.expose()).into_bytes();
        let key = [date, &self.region, self.service.id, "aws4_request"]
            .into_iter()
            .fold(start, |key, part| hmac(&key, part));
        let signature = hex::encode(hmac(&key, &to_sign));

        let id = self.access_key_id.expose();
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={id}/{scope}, SignedHeaders={names}, Signature={signature}"
        );
        headers.push(("authorization", authorization));
        headers
    }
}

fn hmac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// The time in UTC as AWS writes it, such as `20261231T123456Z`.
fn amz_date(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Days since 1 March of the year 0, so that a leap day is the last day of its year. From
    // Howard Hinnant, <https://howardhinnant.github.io/date_algorithms.html#civil_from_days>.
    let days = days + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// What AWS answers when it says no.
#[derive(Default, Deserialize)]
struct Refusal {
    #[serde(rename = "__type", default)]
    kind: String,
    message: Option<String>,
    #[serde(rename = "Message")]
    capital_message: Option<String>,
}

/// Splits `name#value`.
pub(super) fn split(path: &str) -> Result<(&str, Option<&str>)> {
    let (name, value) = match path.split_once('#') {
        Some((name, value)) => (name, Some(value)),
        None => (path, None),
    };
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::invalid("path", "Enter the name of the secret."));
    }
    Ok((name, value))
}

/// Picks `#name` out of a text that holds a JSON object. Without a name, the text is the secret.
pub(super) fn pick(text: String, name: Option<&str>) -> Result<Secret> {
    let Some(name) = name else {
        return Ok(Secret::from(text));
    };
    // The error of serde can quote the secret, so it is left out.
    let mut values: Map<String, Value> = serde_json::from_str(&text).map_err(|_| {
        Error::invalid("path", "This secret is not a JSON object. Remove the # and what follows.")
    })?;
    let value = values.remove(name).ok_or_else(|| Error::not_found("value in this secret"))?;
    Ok(match value {
        Value::String(text) => Secret::from(text),
        other => Secret::from(other.to_string()),
    })
}

struct SecretsManager(Aws);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    secret_string: Option<String>,
}

#[async_trait]
impl SecretStore for SecretsManager {
    async fn read(&self, path: &str) -> Result<Secret> {
        let (name, value) = split(path)?;
        let answer: Answer =
            self.0.call("secretsmanager.GetSecretValue", json!({ "SecretId": name })).await?;
        let text = answer.secret_string.ok_or_else(|| {
            Error::invalid("path", "This secret holds binary data. Podnest reads only text.")
        })?;
        pick(text, value)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::time::Duration;

    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    pub(crate) const KEY_ID: &str = "AKIDEXAMPLE";
    pub(crate) const KEY: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
    pub(crate) const TOKEN: &str = "session/token+example=";

    pub(crate) fn settings(region: &str) -> Settings {
        Settings::from([
            ("region".into(), Secret::from(region)),
            ("access_key_id".into(), Secret::from(KEY_ID)),
            ("secret_access_key".into(), Secret::from(KEY)),
            ("session_token".into(), Secret::from(TOKEN)),
        ])
    }

    /// No error or log line may hold any of the keys.
    pub(crate) fn assert_holds_no_key(error: &Error) {
        let text = format!("{error} {error:?} {}", error.public_message());
        for secret in [KEY_ID, KEY, TOKEN] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    fn store(server: &MockServer) -> SecretsManager {
        let mut aws = Aws::new(SERVICE, settings("eu-west-1")).unwrap();
        aws.url = Url::parse(&server.uri()).unwrap();
        SecretsManager(aws)
    }

    async fn answering(status: u16, body: Value) -> MockServer {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(status).set_body_json(body);
        Mock::given(any()).respond_with(answer).mount(&server).await;
        server
    }

    async fn holding(text: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("x-amz-target", "secretsmanager.GetSecretValue"))
            .and(header("content-type", "application/x-amz-json-1.1"))
            .and(header("x-amz-security-token", TOKEN))
            .and(header_exists("authorization"))
            .and(header_exists("x-amz-date"))
            .and(body_json(json!({ "SecretId": "shop/production" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "SecretString": text })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn aws_secrets_manager_works_against_a_stand_in() {
        let server = holding(r#"{"URL":"postgres://db","PORT":5432}"#).await;
        let store = store(&server);
        let url = store.read("shop/production#URL").await.unwrap();
        assert_eq!(url.expose(), "postgres://db");
        assert_eq!(store.read("shop/production#PORT").await.unwrap().expose(), "5432");
        let whole = store.read("shop/production").await.unwrap();
        assert_eq!(whole.expose(), r#"{"URL":"postgres://db","PORT":5432}"#);
    }

    #[tokio::test]
    async fn a_missing_value_or_secret_is_not_found() {
        let server = holding(r#"{"A":"one"}"#).await;
        let error = store(&server).read("shop/production#B").await.unwrap_err();
        assert_eq!(error.code(), "not_found");

        // What AWS answers when there is no such secret.
        let server = answering(
            400,
            json!({
                "__type": "ResourceNotFoundException",
                "Message": "Secrets Manager can't find the specified secret.",
            }),
        )
        .await;
        let error = store(&server).read("shop/staging").await.unwrap_err();
        assert_eq!(error.code(), "not_found");

        let server = answering(
            400,
            json!({
                "__type": "ResourceNotFoundException",
                "message": "Secrets Manager can't find the specified secret.",
            }),
        )
        .await;
        let error = store(&server).read("shop/staging").await.unwrap_err();
        assert_eq!(error.code(), "not_found");
    }

    #[tokio::test]
    async fn a_name_needs_a_json_object() {
        let server = holding("hunter2").await;
        let error = store(&server).read("shop/production#A").await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
    }

    #[tokio::test]
    async fn binary_secrets_are_refused_with_a_reason() {
        let server = answering(200, json!({ "SecretBinary": "aHVudGVyMg==" })).await;
        let error = store(&server).read("shop/production").await.unwrap_err();
        assert!(error.public_message().contains("binary"), "{error}");
    }

    #[tokio::test]
    async fn an_empty_path_is_not_sent() {
        let server = MockServer::start().await;
        for path in ["", "  ", "#A"] {
            let error = store(&server).read(path).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{path:?}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn aws_secrets_manager_explains_a_refusal_without_keys() {
        // AWS answers a refusal with 400, and often quotes what was sent.
        let message = format!("{KEY_ID} may not do this with {TOKEN} and {KEY}");
        for field in ["message", "Message"] {
            let server =
                answering(400, json!({ "__type": "AccessDeniedException", field: message })).await;
            let error = store(&server).read("shop/production").await.unwrap_err();
            assert!(error.public_message().contains("AWS Secrets Manager"), "{error}");
            assert_holds_no_key(&error);
        }
        let server = answering(400, json!({ "__type": "AccessDeniedException" })).await;
        let error = store(&server).read("shop/production").await.unwrap_err();
        assert!(error.public_message().contains("keys"), "{error}");
        assert_holds_no_key(&error);
    }

    #[tokio::test]
    async fn space_around_a_pasted_key_is_neither_sent_nor_shown() {
        let server = answering(400, json!({ "message": format!("bad {KEY}") })).await;
        let mut pasted = settings("eu-west-1");
        pasted.insert("secret_access_key".into(), Secret::from(format!(" {KEY}\n")));
        let mut aws = Aws::new(SERVICE, pasted).unwrap();
        aws.url = Url::parse(&server.uri()).unwrap();
        assert_eq!(aws.secret_access_key.expose(), KEY);
        let error = SecretsManager(aws).read("shop").await.unwrap_err();
        assert_holds_no_key(&error);
    }

    // The expected signatures were made with AWS's own library, botocore 1.45.11.
    fn at() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_798_720_496) // 2026-12-31 12:34:56 UTC
    }

    #[test]
    fn requests_are_signed_like_aws_signs_them() {
        let mut long_lived = settings("eu-west-1");
        long_lived.remove("session_token");
        let aws = Aws::new(SERVICE, long_lived).unwrap();
        let body = br#"{"SecretId":"shop/production"}"#;
        let headers = aws.sign("secretsmanager.GetSecretValue", body, at());
        assert!(headers.contains(&("x-amz-date", "20261231T123456Z".into())));
        assert!(headers.contains(&(
            "authorization",
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261231/eu-west-1/secretsmanager/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date;x-amz-target, \
             Signature=863a00b7f6c48797ee06a642b16eda87f456f62d66c203809acf292ff2c13a65"
                .into()
        )));

        let ssm = Service { name: "AWS Parameter Store", id: "ssm" };
        let aws = Aws::new(ssm, settings("us-east-1")).unwrap();
        let body = br#"{"Names":["/shop/URL"],"WithDecryption":true}"#;
        let headers = aws.sign("AmazonSSM.GetParameters", body, at());
        assert!(
            headers.contains(&(
                "authorization",
                "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261231/us-east-1/ssm/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date;x-amz-security-token;x-amz-target, \
             Signature=898416e42b911bc83ca5d7309e7bdd312aadc37d5e375cc196f12951d03d2de8"
                    .into()
            ))
        );
    }

    #[test]
    fn dates_are_right_around_leap_days() {
        for (seconds, expected) in [
            (0, "19700101T000000Z"),
            (951_782_400, "20000229T000000Z"),
            (1_709_251_199, "20240229T235959Z"),
            (1_735_689_600, "20250101T000000Z"),
            (4_107_542_400, "21000301T000000Z"),
        ] {
            assert_eq!(amz_date(UNIX_EPOCH + Duration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn a_region_cannot_change_where_the_keys_go() {
        for bad in ["evil.test/", "eu-west-1.evil.test", "a@b", "EU-WEST-1", "eu west"] {
            let error = Aws::new(SERVICE, settings(bad)).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "region"), "{bad}");
        }
        let china = Aws::new(SERVICE, settings("cn-north-1")).unwrap();
        assert_eq!(china.url.as_str(), "https://secretsmanager.cn-north-1.amazonaws.com.cn/");
    }
}
