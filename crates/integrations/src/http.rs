//! How providers talk to the outside.

pub(crate) mod trust;

use std::{
    cell::Cell,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bytes::{Bytes, BytesMut};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use podnest_core::{Error, Result, Secret};
use reqwest::{
    Client, IntoUrl, Method, RequestBuilder, Response, StatusCode,
    header::{HeaderMap, RETRY_AFTER},
    redirect::Policy,
};
use serde::de::DeserializeOwned;
use url::Url;

use crate::{
    Settings,
    network::{Reach, Unreachable},
    settings::Read,
};

/// The longest answer that is read, in bytes, unless a caller sets another limit.
const MOST: usize = 16 * 1024 * 1024;

/// What an error says if there were too many requests.
pub(crate) const LIMITED: &str = "wants fewer requests";

/// The longest list, in pages and in items.
const MOST_PAGES: usize = 5_000;
const MOST_ITEMS: usize = 500_000;
/// For a list that `web` asks for while a person waits. A short item takes far more memory than it
/// has letters.
const MOST_SHOWN: usize = 50_000;

tokio::task_local! {
    /// How many more bytes may be read, see `at_most`.
    static LEFT: Cell<usize>;
}

/// Reads at most `bytes` for everything that `question` asks together, such as all pages of a list.
/// It does not reach into tasks that `question` starts.
pub async fn at_most<T>(bytes: usize, question: impl Future<Output = T>) -> T {
    LEFT.scope(Cell::new(bytes), question).await
}

/// Whether so many bytes may still be read. After a no, nothing may.
fn may_read(bytes: usize) -> bool {
    let take = |left: &Cell<usize>| {
        let rest = left.get().checked_sub(bytes);
        left.set(rest.unwrap_or(0));
        rest.is_some()
    };
    LEFT.try_with(take).unwrap_or(true)
}

/// Sends requests for one provider. Every error names the provider, and none holds a setting.
///
/// It connects only where the owner of the settings may, see `network`. For that, send each request
/// with a method of this type and not with `RequestBuilder::send`.
pub(crate) struct Http {
    provider: &'static str,
    client: Client,
    settings: Vec<Secret>,
    reach: Reach,
}

impl Http {
    pub(crate) fn new(provider: &'static str, settings: &Settings) -> Result<Self> {
        Self::build(provider, settings, None)
    }

    /// Like `new`, for a provider with the field `trust::FIELD`: a server of a person's own, whose
    /// certificate no public authority signed.
    pub(crate) fn trusting(provider: &'static str, settings: &Settings) -> Result<Self> {
        Self::build(provider, settings, settings.optional(trust::FIELD))
    }

    fn build(
        provider: &'static str,
        settings: &Settings,
        certificate: Option<Secret>,
    ) -> Result<Self> {
        let reach = settings.reach;
        let client = Client::builder()
            .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            // For the whole answer. A large upload sets its own with `RequestBuilder::timeout`.
            .timeout(Duration::from_secs(30))
            // Following one could hand a token to somebody else, or lead into this network.
            .redirect(Policy::none());
        let client = match certificate {
            Some(pem) => trust::add(client, pem.expose())?,
            None => client,
        };
        let client = reach.guard(client).build().map_err(|error| Error::Internal(error.into()))?;
        let mut settings: Vec<_> = settings.values().cloned().collect();
        // The longest first, in case one is a part of another.
        settings.sort_by_key(|value| std::cmp::Reverse(value.expose().len()));
        Ok(Self { provider, client, settings, reach })
    }

    pub(crate) fn get(&self, url: impl IntoUrl) -> RequestBuilder {
        self.client.get(url)
    }

    pub(crate) fn post(&self, url: impl IntoUrl) -> RequestBuilder {
        self.client.post(url)
    }

    pub(crate) fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
        self.client.request(method, url)
    }

    /// Any answer but a 2xx is an error. A 404 is `Error::NotFound`.
    pub(crate) async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let request = request.build().map_err(|error| self.failed(error))?;
        self.execute(request).await
    }

    /// Any answer is fine, also one that is an error.
    pub(crate) async fn ask(&self, request: reqwest::Request) -> Result<Response> {
        if let Err(error) = self.reach.check_url(request.url())
            && let Some(refusal) = error.refusal(self.provider)
        {
            return Err(refusal);
        }
        self.client.execute(request).await.map_err(|error| self.failed(error))
    }

    pub(crate) async fn execute(&self, request: reqwest::Request) -> Result<Response> {
        let answer = self.ask(request).await?;
        self.checked(answer).await
    }

    /// Any answer but a 2xx is an error. For an answer of `ask`.
    pub(crate) async fn checked(&self, answer: Response) -> Result<Response> {
        let status = answer.status();
        if status.is_success() {
            return Ok(answer);
        }
        // GitHub says it with a 403, which otherwise means a wrong key.
        let is_limited = status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::FORBIDDEN && says_limit(answer.headers());
        Err(match status {
            _ if is_limited => {
                let when = match minutes_to_wait(answer.headers()) {
                    Some(1) => "in 1 minute".to_owned(),
                    Some(minutes) => format!("in {minutes} minutes"),
                    None => "later".to_owned(),
                };
                self.error(&format!("{LIMITED}. Try again {when}."))
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Error::invalid(
                "connection",
                format!(
                    "{} refused the sign-in details. Check that they are right and allow this.",
                    self.provider
                ),
            ),
            StatusCode::NOT_FOUND => Error::not_found(format!("item at {}", self.provider)),
            _ if status.is_redirection() => {
                self.error("sent Podnest to another address. Enter the final address instead.")
            }
            _ => {
                let text = self.explanation(answer).await.unwrap_or_default();
                self.answered(status, &text)
            }
        })
    }

    pub(crate) async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        let answer = self.send(request).await?;
        self.read(answer).await
    }

    /// Like `json`, for an answer of `ask`.
    pub(crate) async fn read<T: DeserializeOwned>(&self, answer: Response) -> Result<T> {
        let answer = self.checked(answer).await?;
        let bytes = self.body(answer).await?;
        // The error of serde can quote the answer, so it is left out.
        serde_json::from_slice(&bytes)
            .map_err(|_| self.error("gave an answer that Podnest does not understand."))
    }

    /// The whole answer, if it is not longer than usual.
    pub(crate) async fn body(&self, answer: Response) -> Result<Bytes> {
        self.up_to(answer, MOST).await
    }

    /// The whole answer, if it has at most `most` bytes. Use this, `body`, `text` or `json` of `Http`
    /// for every answer, never those of `Response`.
    pub(crate) async fn up_to(&self, mut answer: Response, most: usize) -> Result<Bytes> {
        let mut body = BytesMut::new();
        while let Some(piece) = answer.chunk().await.map_err(|error| self.failed(error))? {
            if body.len() + piece.len() > most || !may_read(piece.len()) {
                return Err(self.error("gave an answer that is too long."));
            }
            body.extend_from_slice(&piece);
        }
        Ok(body.freeze())
    }

    /// Like `body`, for an answer in XML.
    pub(crate) async fn text(&self, answer: Response) -> Result<String> {
        let body = self.body(answer).await?;
        // Some start with a mark that says it is UTF-8.
        Ok(String::from_utf8_lossy(&body).trim_start_matches('\u{feff}').to_owned())
    }

    /// Call it after each page of a list, with all pages and items so far.
    pub(crate) fn check_length(&self, pages: usize, items: usize) -> Result<()> {
        if pages > MOST_PAGES || items > MOST_ITEMS {
            return Err(self.error("gave a list that is too long."));
        }
        Ok(())
    }

    /// Like `check_length`, for a list that a person chooses from, such as repositories.
    pub(crate) fn check_shown(&self, pages: usize, items: usize) -> Result<()> {
        self.check_length(pages, items.saturating_add(MOST_ITEMS - MOST_SHOWN))
    }

    /// The provider's own words, but only for the first team. Any other could use them to read
    /// what Podnest can reach and they cannot. Take secrets out of `text` first.
    pub(crate) fn answered(&self, status: StatusCode, text: &str) -> Error {
        if text.is_empty() || !self.reach.first_team {
            self.error(&format!("answered with the error {}.", status.as_u16()))
        } else {
            self.error(&format!("answered: {text}"))
        }
    }

    /// Whether errors may repeat what the provider said.
    pub(crate) fn may_quote(&self) -> bool {
        self.reach.first_team
    }

    /// An error that a person can read: the provider's name, then `text`.
    pub(crate) fn error(&self, text: &str) -> Error {
        Error::conflict(format!("{} {text}", self.provider))
    }

    /// The address is left out, because it can hold a token.
    pub(crate) fn failed(&self, error: reqwest::Error) -> Error {
        if let Some(refusal) =
            Unreachable::within(&error).and_then(|error| error.refusal(self.provider))
        {
            refusal
        } else if error.is_timeout() {
            self.error("did not answer in time.")
        } else if trust::is_cause_of(&error) {
            self.error("has a certificate that Podnest does not trust.")
        } else if error.is_connect() {
            self.error("could not be reached. Check the address and the network.")
        } else {
            self.error("could not be asked, or its answer was cut off.")
        }
    }

    /// The provider's own words for what is wrong.
    async fn explanation(&self, mut answer: Response) -> Option<String> {
        let mut body = Vec::new();
        while let Ok(Some(piece)) = answer.chunk().await {
            body.extend_from_slice(&piece);
            if body.len() > 64 * 1024 {
                break;
            }
        }
        let text = match serde_json::from_slice::<serde_json::Value>(&body) {
            Ok(json) => [
                "/error/message",
                "/errors/0/message",
                "/errors/0",
                "/error_description",
                "/message",
                "/messages/0",
                "/error",
                "/description",
            ]
            .iter()
            .find_map(|place| json.pointer(place)?.as_str().map(str::to_owned))?,
            Err(_) => {
                let text = String::from_utf8_lossy(&body);
                xml_message(&text).unwrap_or_else(|| text.into_owned())
            }
        };
        let text = self.without_settings(text.trim());
        (!text.is_empty() && !text.starts_with('<')).then(|| text.chars().take(300).collect())
    }

    fn without_settings(&self, text: &str) -> String {
        let values = self.settings.iter().map(Secret::expose).filter(|value| !value.is_empty());
        values.fold(text.to_owned(), |text, value| text.replace(value, "***"))
    }
}

fn says_limit(headers: &HeaderMap) -> bool {
    headers.contains_key(RETRY_AFTER)
        || headers.get("x-ratelimit-remaining").is_some_and(|left| left == "0")
}

/// As the provider says, if it makes sense.
fn minutes_to_wait(headers: &HeaderMap) -> Option<u64> {
    let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
    let seconds = number("retry-after").or_else(|| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        number("x-ratelimit-reset")?.checked_sub(now)
    })?;
    (1..=24 * 60 * 60).contains(&seconds).then(|| seconds.div_ceil(60))
}

/// The error text of S3, Route 53 and others that answer in XML.
fn xml_message(xml: &str) -> Option<String> {
    let text = xml.split_once("<Message>")?.1.split_once("</Message>")?.0;
    // `&amp;` comes last, so that nothing is decoded twice.
    let marks = [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")];
    Some(marks.iter().fold(text.to_owned(), |text, (from, to)| text.replace(from, to)))
}

/// Adds parts to the path of an address. Each stays one part, whatever it holds.
pub(crate) fn join<'a>(base: &Url, parts: impl IntoIterator<Item = &'a str>) -> Result<Url> {
    let mut url = base.clone();
    {
        let mut path = url
            .path_segments_mut()
            .map_err(|()| Error::invalid("url", "This address cannot have a path."))?;
        path.pop_if_empty();
        for part in parts {
            if matches!(part, "" | "." | "..") {
                return Err(Error::invalid("path", "This path is not allowed."));
            }
            path.push(part);
        }
    }
    Ok(url)
}

/// Puts a name and password into an address. `Url` alone would leave a `%` in them as it is.
pub(crate) fn set_login(url: &mut Url, username: &str, password: &Secret) -> Result<()> {
    let encode = |text: &str| utf8_percent_encode(text, NON_ALPHANUMERIC).to_string();
    url.set_username(&encode(username))
        .and_then(|()| url.set_password(Some(&encode(password.expose()))))
        .map_err(|()| Error::invalid("url", "This address cannot have a password."))
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

    use super::*;

    fn http() -> Http {
        let settings = Settings::from([("token".into(), Secret::from("hunter2"))]);
        Http::new("Acme DNS", &settings).unwrap()
    }

    async fn answer(status: u16, body: &str) -> Error {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(status)
            .insert_header("location", "/hunter2")
            .set_body_string(body);
        Mock::given(any()).respond_with(answer).mount(&server).await;
        let http = http();
        http.send(http.get(server.uri())).await.err().unwrap()
    }

    #[tokio::test]
    async fn a_refusal_names_the_provider_and_no_secret() {
        for status in [401, 403] {
            let error = answer(status, "bad token hunter2").await;
            assert_eq!(error.code(), "invalid");
            assert!(error.public_message().contains("Acme DNS"));
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    #[tokio::test]
    async fn a_limit_is_not_taken_for_a_wrong_key() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let (soon, never) = ((now + 10 * 60).to_string(), "99999999999999".to_owned());
        let none = ("x-ratelimit-remaining", "0");
        for (status, headers, words) in [
            (403, vec![none], "fewer requests. Try again later."),
            (
                403,
                vec![none, ("x-ratelimit-reset", &*soon)],
                "fewer requests. Try again in 10 minutes.",
            ),
            (403, vec![none, ("x-ratelimit-reset", &*never)], "fewer requests. Try again later."),
            (403, vec![("retry-after", "20")], "fewer requests. Try again in 1 minute."),
            (429, vec![("retry-after", "61")], "fewer requests. Try again in 2 minutes."),
            (429, vec![("retry-after", "Fri, 01 Jan 2027 10:00:00 GMT")], "Try again later."),
            (403, vec![("x-ratelimit-remaining", "12")], "refused the sign-in details"),
        ] {
            let server = MockServer::start().await;
            let answer = headers.iter().fold(ResponseTemplate::new(status), |it, (name, value)| {
                it.insert_header(*name, *value)
            });
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let http = http();
            let error = http.send(http.get(server.uri())).await.err().unwrap();
            assert!(error.public_message().contains(words), "{headers:?}: {error}");
            let code = if words.starts_with("refused") { "invalid" } else { "conflict" };
            assert_eq!(error.code(), code, "{headers:?}");
        }
    }

    #[tokio::test]
    async fn the_providers_own_words_are_passed_on_without_secrets() {
        for (body, expected) in [
            (r#"{"errors":[{"message":"no zone for hunter2"}]}"#, "no zone for ***"),
            (r#"{"error":{"message":"name is taken"}}"#, "name is taken"),
            (r#"{"errors":["disk is full"]}"#, "disk is full"),
            (r#"{"message":"wrong size"}"#, "wrong size"),
            (r#"{"ok":false,"description":"chat not found"}"#, "chat not found"),
            (r#"{"error":"invalid_grant","error_description":"code expired"}"#, "code expired"),
            (r#"{"messages":["no such project"],"success":false}"#, "no such project"),
            ("entry too far behind", "entry too far behind"),
            (
                "<?xml version=\"1.0\"?><Error><Code>X</Code>\
                 <Message>The key &quot;hunter2&quot; &amp;lt; is wrong</Message></Error>",
                "The key \"***\" &lt; is wrong",
            ),
        ] {
            let error = answer(400, body).await;
            assert!(error.public_message().contains(expected), "{error}");
            assert!(error.public_message().contains("Acme DNS"));
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    #[tokio::test]
    async fn a_web_page_as_an_error_is_not_shown() {
        let error = answer(502, "<html><body>Bad gateway</body></html>").await;
        assert!(!error.public_message().contains("html"), "{error}");
        assert!(error.public_message().contains("502"), "{error}");
    }

    #[tokio::test]
    async fn a_long_error_is_cut() {
        assert!(answer(500, &"ä".repeat(100_000)).await.public_message().len() < 1_000);
    }

    /// A provider that answers with `size` bytes, without saying before how many there are.
    async fn endless(size: usize) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = socket.read(&mut [0; 4096]).await.unwrap();
                    let start = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
                    socket.write_all(start).await.unwrap();
                    for _ in 0..size / 1024 {
                        if socket.write_all(&[b' '; 1024]).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn an_answer_is_read_only_up_to_its_limit() {
        let http = http();
        let url = endless(64 * 1024).await;
        let answer = http.send(http.get(&url)).await.unwrap();
        assert_eq!(http.up_to(answer, 64 * 1024).await.unwrap().len(), 64 * 1024);
        let answer = http.send(http.get(&url)).await.unwrap();
        let error = http.up_to(answer, 64 * 1024 - 1).await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");

        // Two answers fit, and the third one not.
        let url = endless(64 * 1024).await;
        let get = async || http.up_to(http.send(http.get(&url)).await?, MOST).await;
        let all = at_most(2 * 64 * 1024, async {
            get().await.unwrap();
            get().await.unwrap();
            get().await.unwrap_err()
        });
        assert!(all.await.public_message().contains("too long"));
        get().await.unwrap();

        let url = endless(MOST + 1024).await;
        let error = http.json::<serde_json::Value>(http.get(&url)).await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
    }

    #[tokio::test]
    async fn missing_and_moved_things_are_told_apart() {
        assert_eq!(answer(404, "").await.code(), "not_found");
        // Following a redirect would hand the token to whoever is at the other end.
        let moved = answer(302, "").await;
        assert!(moved.public_message().contains("another address"), "{moved}");
        assert!(!format!("{moved:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn an_unreachable_provider_does_not_show_its_address() {
        // Some providers have the token in the address.
        let http = http();
        let error = http.send(http.get("http://127.0.0.1:1/bot-hunter2/send")).await.err().unwrap();
        assert!(error.public_message().contains("Acme DNS"));
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
    }

    /// `Http` as in the real program, and a stand-in on this machine that must hear nothing.
    async fn real(first_team: bool) -> (Http, MockServer) {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(500).set_body_string("inside");
        Mock::given(any()).respond_with(answer).mount(&server).await;
        let settings = Settings::from([("token".into(), Secret::from("hunter2"))]);
        (Http::new("Acme DNS", &settings.real(first_team)).unwrap(), server)
    }

    #[tokio::test]
    async fn this_server_is_never_asked_however_its_address_is_written() {
        for first_team in [true, false] {
            let (http, server) = real(first_team).await;
            let port = server.address().port();
            for host in [
                "127.0.0.1",
                "localhost",
                "LOCALHOST",
                "127.1",
                "0x7f.1",
                "2130706433",
                "0.0.0.0",
                "[::1]",
                "[::]",
                "[::ffff:127.0.0.1]",
                "[::ffff:7f00:1]",
            ] {
                let url = format!("http://{host}:{port}/hunter2");
                let error = http.send(http.get(&url)).await.err().unwrap();
                let text = error.public_message();
                assert!(text.contains("Acme DNS") && text.contains("itself"), "{host}: {error}");
                assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
            }
            assert!(server.received_requests().await.unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn a_private_network_is_only_for_the_first_team() {
        let (http, _server) = real(false).await;
        for url in ["http://10.0.0.5", "https://192.168.1.1:8443/x", "http://[fd12::1]"] {
            let error = http.send(http.get(url)).await.err().unwrap();
            assert!(error.public_message().contains("private network"), "{url}: {error}");
        }
        // Nobody answers there, but it was tried.
        let (http, _server) = real(true).await;
        let request = http.get("http://10.255.255.1").timeout(Duration::from_millis(200));
        let error = http.send(request).await.err().unwrap();
        assert!(!error.public_message().contains("private network"), "{error}");
    }

    #[tokio::test]
    async fn a_redirect_leads_nowhere() {
        let inside = MockServer::start().await;
        let outside = MockServer::start().await;
        let answer = ResponseTemplate::new(302).insert_header("location", inside.uri());
        Mock::given(any()).respond_with(answer).mount(&outside).await;
        let http = http();
        let error = http.send(http.get(outside.uri())).await.err().unwrap();
        assert!(error.public_message().contains("another address"), "{error}");
        assert!(inside.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn other_teams_do_not_see_what_was_answered() {
        for (body, status) in [("inside", 500), (r#"{"message":"inside"}"#, 400)] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status).set_body_string(body);
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = |first_team| {
                let mut settings = Settings::new();
                settings.reach.first_team = first_team;
                let http = Http::new("Acme DNS", &settings).unwrap();
                let request = http.get(server.uri());
                async move { http.send(request).await.err().unwrap() }
            };
            assert!(error(true).await.public_message().contains("inside"));
            let error = error(false).await;
            assert!(!format!("{error:?}").contains("inside"), "{error:?}");
            assert!(error.public_message().contains(&status.to_string()), "{error}");
        }
    }

    #[test]
    fn parts_of_an_address_cannot_leave_their_place() {
        let base = Url::parse("https://acme.test/v1/").unwrap();
        let url = join(&base, ["zones", "a/b?c#d"]).unwrap();
        assert_eq!(url.as_str(), "https://acme.test/v1/zones/a%2Fb%3Fc%23d");
        for bad in ["", ".", ".."] {
            assert!(join(&base, ["zones", bad]).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn sign_in_details_survive_being_put_in_an_address() {
        let mut url = Url::parse("https://acme.test/shop.git").unwrap();
        set_login(&mut url, "a@b", &Secret::from("p%41/:@")).unwrap();
        assert_eq!(url.as_str(), "https://a%40b:p%2541%2F%3A%40@acme.test/shop.git");
    }
}
