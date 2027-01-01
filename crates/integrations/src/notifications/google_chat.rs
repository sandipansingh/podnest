//! Google Chat, through a space's incoming webhook:
//! <https://developers.google.com/workspace/chat/quickstart/webhooks>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use serde_json::{Value, json};
use url::Url;

use super::{Level, Notice, Notifier};
use crate::{Field, Label, Provider, Settings, http::Http, settings::Read};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "google_chat",
        name: "Google Chat",
        label: Label::Experimental,
        fields: &[Field::secret(
            "url",
            "Webhook address",
            "On a computer, open the menu of the space in Google Chat, choose Apps & integrations, \
             add a webhook and copy its link. This needs a paid Google Workspace account that \
             allows webhooks.",
        )],
        open: |settings| Ok(Box::new(GoogleChat::new(settings, "https://chat.googleapis.com")?)),
    }
}

/// Google takes at most 32,000 bytes. These limits keep a message below that.
const TITLE_BYTES: usize = 300;
const TEXT_BYTES: usize = 6_000;
const FACTS: usize = 10;

struct GoogleChat {
    http: Http,
    url: Url,
}

impl GoogleChat {
    /// `host` is where every webhook of Google Chat is.
    fn new(mut settings: Settings, host: &str) -> Result<Self> {
        let host = Url::parse(host).map_err(|error| Error::Internal(error.into()))?;
        let url = settings.url("url")?;
        let value = |name: &str| {
            url.query_pairs().find(|(key, value)| key == name && !value.is_empty()).map(|(_, v)| v)
        };
        let is_webhook = url.origin() == host.origin()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path().starts_with("/v1/spaces/")
            && url.path().ends_with("/messages");
        let (Some(key), Some(token), true) = (value("key"), value("token"), is_webhook) else {
            let message = "This is not the address of a webhook in Google Chat. It starts with \
                           https://chat.googleapis.com/v1/spaces/ and holds a key and a token.";
            return Err(Error::invalid("url", message));
        };
        // `Http` hides every setting in what Google answers, so it must know these by themselves.
        settings.insert("key".into(), Secret::from(key.into_owned()));
        settings.insert("token".into(), Secret::from(token.into_owned()));
        Ok(Self { http: Http::new("Google Chat", &settings)?, url })
    }
}

/// Text in a card is a small part of HTML. Mentions and links need a `<`, so none gets through.
/// Drops control characters, such as the color codes in log lines, and cuts to `limit` bytes.
fn escape(text: &str, limit: usize) -> String {
    let mut escaped = String::new();
    for c in text.trim_end().chars() {
        let mut buffer = [0; 4];
        let piece = match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '\n' => "<br>",
            '\t' => " ",
            c if c.is_control() => continue,
            c => c.encode_utf8(&mut buffer),
        };
        if escaped.len() + piece.len() > limit {
            escaped.push('…');
            break;
        }
        escaped.push_str(piece);
    }
    escaped
}

fn message(notice: &Notice) -> Value {
    let color = match notice.level {
        Level::Info => "#2563eb",
        Level::Success => "#16a34a",
        Level::Warning => "#d97706",
        Level::Error => "#d92d20",
    };
    let paragraph = |text: String| json!({ "textParagraph": { "text": text } });
    let title = escape(&notice.title, TITLE_BYTES);
    let mut widgets = vec![paragraph(format!("<b><font color=\"{color}\">{title}</font></b>"))];
    if !notice.text.is_empty() {
        widgets.push(paragraph(escape(&notice.text, TEXT_BYTES)));
    }
    if !notice.facts.is_empty() {
        let facts: Vec<_> = notice
            .facts
            .iter()
            .take(FACTS)
            .map(|fact| format!("<b>{}:</b> {}", escape(&fact.name, 100), escape(&fact.value, 600)))
            .collect();
        widgets.push(paragraph(facts.join("<br>")));
    }
    if let Some(url) = &notice.url {
        widgets.push(json!({ "buttonList": { "buttons": [{
            "text": "Open in Podnest",
            "onClick": { "openLink": { "url": url } },
        }]}}));
    }
    // Shown where a card cannot be, such as in a phone's notification. It is plain text, but a
    // mention in plain text starts with `<`, so that one is swapped for a sign that looks like it.
    let plain: String = notice.title.chars().filter(|c| !c.is_control()).take(150).collect();
    json!({
        "fallbackText": plain.replace('<', "‹"),
        "cardsV2": [{ "cardId": "podnest", "card": { "sections": [{ "widgets": widgets }] } }],
    })
}

#[async_trait]
impl Notifier for GoogleChat {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let request = self.http.post(self.url.clone()).json(&message(notice));
        match self.http.send(request).await {
            Err(Error::NotFound { .. }) => Err(self.http.error(
                "found nothing at this address. Check it, or create a new webhook for the space.",
            )),
            result => result.map(drop),
        }
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{
        notifications::{Fact, sample},
        open,
    };

    const PATH: &str = "/v1/spaces/AAAA/messages?key=k3y-of-google&token=hunter2";

    fn settings(url: &str) -> Settings {
        Settings::from([("url".into(), Secret::from(url))])
    }

    fn google_chat(server: &MockServer) -> GoogleChat {
        let url = format!("{}{PATH}", server.uri());
        GoogleChat::new(settings(&url), &server.uri()).unwrap()
    }

    #[tokio::test]
    async fn google_chat_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/spaces/AAAA/messages"))
            .and(query_param("key", "k3y-of-google"))
            .and(query_param("token", "hunter2"))
            .and(body_json(json!({
                "fallbackText": "my-shop did not deploy",
                "cardsV2": [{ "cardId": "podnest", "card": { "sections": [{ "widgets": [
                    { "textParagraph": {
                        "text": "<b><font color=\"#d92d20\">my-shop did not deploy</font></b>",
                    }},
                    { "textParagraph": {
                        "text": "Fix &lt;cart&gt; &amp; \"checkout\"<br>The app never opened its port.",
                    }},
                    { "textParagraph": { "text": "<b>Branch:</b> main" } },
                    { "buttonList": { "buttons": [{
                        "text": "Open in Podnest",
                        "onClick": { "openLink": {
                            "url": "https://deploy.example.com/deploys/dpl_1",
                        }},
                    }]}},
                ]}]}}],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "name": "x" })))
            .expect(1)
            .mount(&server)
            .await;
        google_chat(&server).send(&sample()).await.unwrap();
    }

    #[test]
    fn only_a_webhook_of_google_chat_is_taken() {
        let good = format!(" https://chat.googleapis.com{PATH} ");
        assert!(open::<dyn Notifier>("google_chat", settings(&good)).is_ok());
        for bad in [
            &format!("http://chat.googleapis.com{PATH}"),
            &format!("https://chat.googleapis.com:8443{PATH}"),
            &format!("https://chat.googleapis.com.example.com{PATH}"),
            &format!("https://chat.googleapis.com@example.com{PATH}"),
            &format!("https://example.com{PATH}"),
            &format!("https://me:hunter2@chat.googleapis.com{PATH}"),
            "https://chat.googleapis.com/v1/spaces/AAAA/messages?key=k",
            "https://chat.googleapis.com/v1/spaces/AAAA/messages?token=hunter2",
            "https://chat.googleapis.com/v1/spaces/AAAA/members?key=k&token=hunter2",
            "https://chat.googleapis.com/v1/spaces?key=k&token=hunter2",
        ] {
            let error = open::<dyn Notifier>("google_chat", settings(bad)).err().expect(bad);
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "url"), "{bad}");
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }

    #[tokio::test]
    async fn google_chat_explains_a_refusal() {
        for (status, expected) in [
            (400, "bad key"),
            (401, "refused"),
            (403, "refused"),
            (404, "new webhook"),
            (429, "Try again later"),
            (503, "bad key"),
        ] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status).set_body_json(json!({ "error": {
                "code": status, "message": "bad key k3y-of-google or token hunter2",
            }}));
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = google_chat(&server).send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("Google Chat"), "{error}");
            assert!(error.public_message().contains(expected), "{error}");
            for secret in ["hunter2", "k3y-of-google"] {
                assert!(!format!("{error:?}").contains(secret), "{error:?}");
            }
        }
    }

    #[test]
    fn a_long_message_stays_below_what_google_takes() {
        for filler in ["\"", "<", "\n", "ä", "\u{1b}", "&\n\""] {
            let mut notice = sample();
            notice.title = filler.repeat(100_000);
            notice.text = filler.repeat(100_000);
            let fact = Fact { name: filler.repeat(9_000), value: filler.repeat(9_000) };
            notice.facts = vec![fact; 100];
            let length = message(&notice).to_string().len();
            assert!(length < 32_000, "{filler:?}: {length}");
        }
    }

    #[test]
    fn a_name_cannot_call_everyone_or_add_a_link() {
        let mut notice = sample();
        let bad = "<users/all> <a href=\"https://bad.example\">x</a>";
        notice.title = bad.into();
        notice.text = bad.into();
        notice.facts = vec![Fact { name: bad.into(), value: bad.into() }];
        let message = message(&notice).to_string();
        assert!(!message.contains("<users/"), "{message}");
        assert!(!message.contains("<a "), "{message}");
    }

    #[test]
    fn a_cut_never_leaves_half_of_an_escaped_character() {
        let mut notice = sample();
        notice.text = "<".repeat(100_000);
        let message = message(&notice);
        let text = &message["cardsV2"][0]["card"]["sections"][0]["widgets"][1]["textParagraph"];
        assert!(text["text"].as_str().unwrap().ends_with("&lt;…"));
    }

    #[test]
    fn a_short_message_has_no_empty_parts() {
        let mut notice = sample();
        notice.text = String::new();
        notice.facts = Vec::new();
        notice.url = None;
        let message = message(&notice);
        let widgets = &message["cardsV2"][0]["card"]["sections"][0]["widgets"];
        assert_eq!(widgets.as_array().unwrap().len(), 1);
    }
}
