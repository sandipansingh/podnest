//! Matrix, into a room: <https://spec.matrix.org/latest/client-server-api/#put_matrixclientv3roomsroomidsendeventtypetxnid>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::Method;
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;

use super::{Fact, Level, Notice, Notifier};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join},
    settings::Read,
};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "matrix",
        name: "Matrix",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Server address",
                "The address of your homeserver, such as https://matrix-client.matrix.org.",
            ),
            Field::secret(
                "token",
                "Access token",
                "The token of the account that sends. Use an account made only for this.",
            ),
            Field::text(
                "room_id",
                "Room ID",
                "It starts with ! and stands in the room's settings. The account must be in the \
                 room, and the room must not be encrypted.",
            ),
        ],
        open: |settings| Ok(Box::new(Matrix::new(settings)?)),
    }
}

struct Matrix {
    http: Http,
    /// Without the number of the message.
    url: Url,
    token: Secret,
}

impl Matrix {
    fn new(settings: Settings) -> Result<Self> {
        let room = settings.need("room_id")?;
        let room = room.expose().trim();
        if !room.starts_with('!') {
            let message = "The room ID starts with !. A name that starts with # is not it.";
            return Err(Error::invalid("room_id", message));
        }
        let parts = ["_matrix", "client", "v3", "rooms", room, "send", "m.room.message"];
        Ok(Self {
            http: Http::new("Matrix", &settings)?,
            url: join(&settings.url("url")?, parts)?,
            token: settings.need("token")?,
        })
    }
}

/// Plain text, so nothing in it is read as formatting. A whole event may have 65,536 bytes.
fn body(notice: &Notice) -> String {
    let sign = match notice.level {
        Level::Info => "ℹ️",
        Level::Success => "✅",
        Level::Warning => "⚠️",
        Level::Error => "🔴",
    };
    let facts: Vec<_> =
        notice.facts.iter().map(|Fact { name, value }| format!("{name}: {value}")).collect();
    let parts = [
        format!("{sign} {}", notice.title),
        notice.text.clone(),
        facts.join("\n"),
        notice.url.clone().unwrap_or_default(),
    ];
    let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    cut(parts.join("\n\n"), 30_000)
}

fn cut(mut text: String, bytes: usize) -> String {
    if text.len() > bytes {
        let end = (0..=bytes - '…'.len_utf8()).rev().find(|at| text.is_char_boundary(*at));
        text.truncate(end.unwrap_or(0));
        text.push('…');
    }
    text
}

#[async_trait]
impl Notifier for Matrix {
    async fn send(&self, notice: &Notice) -> Result<()> {
        // The server drops a second message with the same number, so a retry is not shown twice.
        let notice_json =
            serde_json::to_vec(notice).map_err(|error| Error::Internal(error.into()))?;
        let number = hex::encode(Sha256::digest(notice_json));
        let url = join(&self.url, [number.as_str()])?;
        let message = json!({
            "msgtype": "m.text",
            "body": body(notice),
            // A commit message with "@room" in it must not ping anybody.
            "m.mentions": {},
        });
        let request = self.http.request(Method::PUT, url).bearer_auth(self.token.expose().trim());
        match self.http.send(request.json(&message)).await {
            Err(Error::NotFound { .. }) => Err(self.http.error(
                "found nothing at this address. Enter the address of the homeserver itself.",
            )),
            result => result.map(drop),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{notifications::sample, open};

    fn settings(url: &str, room: &str) -> Settings {
        [("url", url), ("token", "hunter2"), ("room_id", room)]
            .iter()
            .map(|(id, value)| ((*id).to_owned(), Secret::from(*value)))
            .collect()
    }

    fn matrix(server: &MockServer) -> Box<dyn Notifier> {
        open("matrix", settings(&server.uri(), " !ops:example.org ")).unwrap()
    }

    #[tokio::test]
    async fn matrix_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path_regex(
                "^/_matrix/client/v3/rooms/!ops:example\\.org/send/m\\.room\\.message/[0-9a-f]{64}$",
            ))
            .and(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "event_id": "$1" })))
            .expect(3)
            .mount(&server)
            .await;
        matrix(&server).send(&sample()).await.unwrap();
        matrix(&server).send(&sample()).await.unwrap();
        let mut later = sample();
        later.at_ms += 1;
        matrix(&server).send(&later).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests[0].body_json::<Value>().unwrap(),
            json!({
                "msgtype": "m.text",
                "body": "🔴 my-shop did not deploy\n\n\
                         Fix <cart> & \"checkout\"\nThe app never opened its port.\n\n\
                         Branch: main\n\n\
                         https://deploy.example.com/deploys/dpl_1",
                "m.mentions": {},
            })
        );
        // A retry keeps its number, and another message has another one.
        assert_eq!(requests[0].url.path(), requests[1].url.path());
        assert_ne!(requests[0].url.path(), requests[2].url.path());
    }

    #[test]
    fn matrix_shortens_what_is_too_long() {
        let mut notice = sample();
        notice.text = "🚀".repeat(30_000);
        let body = body(&notice);
        assert!(body.len() <= 30_000 && body.ends_with('…'), "{}", body.len());
    }

    #[tokio::test]
    async fn a_token_pasted_with_a_line_break_works() {
        let server = MockServer::start().await;
        Mock::given(header("authorization", "Bearer hunter2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "event_id": "$1" })))
            .expect(1)
            .mount(&server)
            .await;
        let mut settings = settings(&server.uri(), "!ops:example.org");
        settings.insert("token".into(), Secret::from(" hunter2\n"));
        open::<dyn Notifier>("matrix", settings).unwrap().send(&sample()).await.unwrap();
    }

    #[test]
    fn matrix_wants_the_id_of_the_room() {
        let error = Matrix::new(settings("https://a.test", "#ops:example.org")).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "room_id"), "{error}");
    }

    #[tokio::test]
    async fn matrix_explains_a_refusal() {
        for (status, expected) in [(401, "refused"), (403, "refused"), (404, "homeserver")] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status)
                .set_body_json(json!({ "errcode": "M_FORBIDDEN", "error": "no, hunter2" }));
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = matrix(&server).send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Matrix"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }
}
