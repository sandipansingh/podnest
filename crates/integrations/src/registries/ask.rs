//! Asks a registry about an image without downloading it: which version it has, and under which names.
//!
//! The version is the digest: the checksum of everything in the image. A person types the name of
//! the image, and its registry says where to sign in, so every address is checked before Podnest
//! connects there. Nothing that the other side answers is shown to anybody.

use std::{cmp::Ordering, time::Duration};

use podnest_core::{Error, OrInternal, Result, Secret};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, header, redirect::Policy};
use serde::Deserialize;
use serde_json::Value;
use url::{Host, Url};

use super::{Checked, DOCKER_HUB, ImageRegistry, Login, login_for, registry_of};
use crate::{
    http::join,
    network::{Reach, Unreachable},
};

/// A list for several kinds of computers, or one image. In the same order always, because the
/// answer depends on it.
const KINDS: &str = "application/vnd.oci.image.index.v1+json, \
                     application/vnd.docker.distribution.manifest.list.v2+json, \
                     application/vnd.oci.image.manifest.v1+json, \
                     application/vnd.docker.distribution.manifest.v2+json";
/// Longer answers to a sign-in are not read.
const MOST_BYTES: usize = 64 * 1024;
/// For all pages of a list together.
const MOST_BYTES_OF_TAGS: usize = 4 * 1024 * 1024;
/// Some images have a name for each of their many thousand builds.
const MOST_TAGS: usize = 5_000;
const MOST_PAGES: usize = 50;
/// What describes an image is some kilobytes long.
const MOST_BYTES_ABOUT: usize = 1024 * 1024;

/// Where to ask for an image.
#[derive(Debug, PartialEq)]
struct Place {
    /// Of the registry, such as `https://ghcr.io/v2/`.
    base: Url,
    /// The name of the image inside its registry.
    repo: String,
    tag: String,
}

impl Place {
    fn url(&self, what: &[&str]) -> Result<Url> {
        join(&self.base, self.repo.split('/').chain(what.iter().copied()))
    }
}

/// The digest of the newest image with this name.
pub async fn newest(image: &str, reach: Reach, login: Option<&Login>) -> Result<String> {
    let place = place(image)?;
    let asker = Asker::new(image, reach)?;
    let url = place.url(&["manifests", &place.tag])?;
    let ask = || asker.client.request(Method::HEAD, url.clone()).header(header::ACCEPT, KINDS);
    let (answer, _) = asker.ask(&place, login, ask).await?;
    match answer.status() {
        StatusCode::OK => {}
        _ => return Err(asker.explain(answer.status())),
    }
    let digest = answer.headers().get("docker-content-digest").and_then(|d| d.to_str().ok());
    digest.filter(|digest| is_digest(digest)).map(str::to_owned).ok_or_else(|| asker.odd())
}

/// The names of all versions of an image, the newest-looking first. `image` may have one already. It
/// must be in this registry, or its login would go elsewhere.
pub async fn tags(registry: &dyn ImageRegistry, image: &str, reach: Reach) -> Result<Vec<String>> {
    let place = place(image)?;
    let login = login_for(registry, image).await?;
    let asker = Asker::new(image, reach)?;
    let mut url = place.url(&["tags", "list"])?;
    url.set_query(Some("n=1000"));
    let (mut tags, mut way) = (Vec::new(), Way::Open);
    let mut left = MOST_BYTES_OF_TAGS;
    for _ in 0..MOST_PAGES {
        let ask = || way.apply(asker.client.get(url.clone()));
        let (answer, found) = asker.ask(&place, Some(&login), ask).await?;
        if answer.status() != StatusCode::OK {
            return Err(asker.explain(answer.status()));
        }
        let next = next_page(&answer);
        #[derive(Deserialize)]
        struct Tags {
            tags: Option<Vec<String>>,
        }
        let body = asker.body(answer, left).await?;
        left -= body.len();
        let page: Tags = serde_json::from_slice(&body).map_err(|_| asker.odd())?;
        // A registry can answer anything, and these become part of an image's name.
        let page = page.tags.unwrap_or_default();
        tags.extend(page.into_iter().filter(|tag| tag.len() <= 128 && is_part(tag)));
        if let Some(found) = found {
            way = found;
        }
        match next {
            Some(query) if tags.len() < MOST_TAGS => url.set_query(Some(&query)),
            _ => break,
        }
    }
    tags.sort_by(|a, b| newest_first(a, b));
    tags.dedup();
    tags.truncate(MOST_TAGS);
    Ok(tags)
}

/// Whether a registry takes the saved login. It cannot say whether that may read a certain image.
pub async fn check_login(registry: &dyn ImageRegistry, reach: Reach) -> Result<()> {
    let address = registry.address();
    let login = registry.login(Checked(())).await?;
    let asker = Asker::new(address, reach)?;
    let url = base(address)?;
    let place = Place { base: url.clone(), repo: String::new(), tag: String::new() };
    let answer = match asker.ask(&place, Some(&login), || asker.client.get(url.clone())).await {
        Ok((answer, _)) => answer,
        Err(Error::Conflict { message }) if message == asker.refused().public_message() => {
            return Err(wrong_login(address));
        }
        Err(error) => return Err(error),
    };
    match answer.status() {
        StatusCode::OK => Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(wrong_login(address)),
        status => Err(asker.explain(status)),
    }
}

/// A label of the newest image with this name, such as its version. Nobody signs in, and the registry
/// is not told which version of Podnest asks.
pub async fn label(image: &str, reach: Reach, label: &str) -> Result<String> {
    let place = place(image)?;
    let asker = Asker::named("Podnest", image, reach)?;
    let accept = |url: Url| asker.client.get(url).header(header::ACCEPT, KINDS);
    let url = place.url(&["manifests", &place.tag])?;
    let (found, way) = asker.ask(&place, None, || accept(url.clone())).await?;
    let way = way.unwrap_or(Way::Open);
    let get = async |kind: &str, digest: &Value| {
        let digest = digest.as_str().filter(|digest| is_digest(digest));
        let url = place.url(&[kind, digest.ok_or_else(|| asker.odd())?])?;
        let answer = asker.send(way.apply(accept(url))).await?;
        if !answer.status().is_redirection() {
            return asker.about(answer).await;
        }
        // Registries keep the contents elsewhere. The token does not go there.
        let to = answer.headers().get(header::LOCATION).and_then(|to| to.to_str().ok());
        let to = to.and_then(|to| Url::parse(to).ok()).filter(|to| to.scheme() == "https");
        let to = to.ok_or_else(|| asker.odd())?;
        asker.about(asker.send(asker.client.get(to)).await?).await
    };

    let mut image = asker.about(found).await?;
    // A list for several kinds of computers. All of them are the same version.
    if let Some(one) = image["manifests"].get(0) {
        image = get("manifests", &one["digest"]).await?;
    }
    let about = get("blobs", &image["config"]["digest"]).await?;
    let value = about["config"]["Labels"][label].as_str().map(str::to_owned);
    value.ok_or_else(|| asker.odd())
}

fn wrong_login(address: &str) -> Error {
    let message =
        format!("{address} refused the login. Check the user name and the password or token.");
    Error::invalid("connection", message)
}

/// How a registry wanted to be asked, for the next question about the same image.
enum Way {
    Open,
    Basic(Login),
    Token(Secret),
}

impl Way {
    fn apply(&self, ask: RequestBuilder) -> RequestBuilder {
        match self {
            Self::Open => ask,
            Self::Basic(login) => ask.basic_auth(&login.username, Some(login.password.expose())),
            Self::Token(token) => ask.bearer_auth(token.expose()),
        }
    }
}

struct Asker<'a> {
    client: Client,
    reach: Reach,
    image: &'a str,
}

impl<'a> Asker<'a> {
    fn new(image: &'a str, reach: Reach) -> Result<Self> {
        Self::named(concat!("Podnest/", env!("CARGO_PKG_VERSION")), image, reach)
    }

    fn named(user_agent: &str, image: &'a str, reach: Reach) -> Result<Self> {
        let client = Client::builder()
            .user_agent(user_agent)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            // One could lead into this network, or hand the login to somebody else.
            .redirect(Policy::none());
        Ok(Self { client: reach.guard(client).build().internal()?, reach, image })
    }

    /// Asks, and signs in if the registry wants that. Also says how, if it did.
    async fn ask(
        &self,
        place: &Place,
        login: Option<&Login>,
        ask: impl Fn() -> RequestBuilder,
    ) -> Result<(Response, Option<Way>)> {
        let answer = self.send(ask()).await?;
        if answer.status() != StatusCode::UNAUTHORIZED {
            return Ok((answer, None));
        }
        let way = match (challenge(&answer), login) {
            (Some(Challenge::Basic), Some(login)) => Way::Basic(login.clone()),
            (Some(Challenge::Bearer { realm, service }), _) => {
                Way::Token(self.token(place, &realm, service.as_deref(), login).await?)
            }
            _ => return Err(self.refused()),
        };
        let answer = self.send(way.apply(ask())).await?;
        Ok((answer, Some(way)))
    }

    fn explain(&self, status: StatusCode) -> Error {
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => self.refused(),
            StatusCode::NOT_FOUND => {
                Error::conflict(format!("The registry has no image {}.", self.image))
            }
            StatusCode::TOO_MANY_REQUESTS => {
                Error::conflict("The registry was asked too often. Podnest asks again later.")
            }
            _ => self.odd(),
        }
    }

    async fn body(&self, mut answer: Response, most: usize) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        while let Some(part) = answer.chunk().await.map_err(|_| self.failed(None))? {
            if body.len() + part.len() > most {
                return Err(self.odd());
            }
            body.extend_from_slice(&part);
        }
        Ok(body)
    }

    /// What describes an image.
    async fn about(&self, answer: Response) -> Result<Value> {
        if answer.status() != StatusCode::OK {
            return Err(self.odd());
        }
        let body = self.body(answer, MOST_BYTES_ABOUT).await?;
        serde_json::from_slice(&body).map_err(|_| self.odd())
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let request = request.build().internal()?;
        // The client checks names, but not an address that stands in the URL.
        self.reach.check_url(request.url()).map_err(|error| self.failed(Some(error)))?;
        self.client.execute(request).await.map_err(|error| self.failed(Unreachable::within(&error)))
    }

    /// Signs in as Docker does. With a login it goes only where nobody on the way can read it.
    async fn token(
        &self,
        place: &Place,
        realm: &str,
        service: Option<&str>,
        login: Option<&Login>,
    ) -> Result<Secret> {
        let mut url = Url::parse(realm).map_err(|_| self.odd())?;
        let safe = url.scheme() == "https"
            || (url.scheme() == "http" && place.base.scheme() == "http" && is_here(&url));
        if !safe {
            return Err(self.odd());
        }
        if !place.repo.is_empty() {
            let scope = format!("repository:{}:pull", place.repo);
            url.query_pairs_mut().append_pair("scope", &scope);
        }
        if let Some(service) = service {
            url.query_pairs_mut().append_pair("service", service);
        }
        let mut ask = self.client.get(url);
        if let Some(login) = login {
            ask = ask.basic_auth(&login.username, Some(login.password.expose()));
        }
        let answer = self.send(ask).await?;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(self.refused()),
            _ => return Err(self.odd()),
        }
        let body = self.body(answer, MOST_BYTES).await?;
        #[derive(Deserialize)]
        struct Token {
            token: Option<Secret>,
            access_token: Option<Secret>,
        }
        let token: Token = serde_json::from_slice(&body).map_err(|_| self.odd())?;
        token.token.or(token.access_token).ok_or_else(|| self.odd())
    }

    fn refused(&self) -> Error {
        Error::conflict(format!(
            "The registry does not let Podnest read {}. If it is private, choose its connection in \
             the app's settings.",
            self.image
        ))
    }

    fn odd(&self) -> Error {
        Error::conflict(format!(
            "The registry of {} gave an answer that makes no sense.",
            self.image
        ))
    }

    fn failed(&self, why: Option<Unreachable>) -> Error {
        let refusal = why.and_then(|why| why.refusal("The registry"));
        refusal.unwrap_or_else(|| {
            Error::conflict(format!("The registry of {} does not answer.", self.image))
        })
    }
}

fn is_digest(text: &str) -> bool {
    text.strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Docker, too, leaves out the encryption only on the same machine. `Reach` lets nobody go there,
/// so this is for tests.
fn is_here(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn place(image: &str) -> Result<Place> {
    let wrong = || {
        let message = format!("\"{image}\" is not a valid name. It looks like postgres:17.");
        Error::invalid("image", message)
    };
    let registry = registry_of(image);
    let first = image.split('/').next().unwrap_or_default();
    let is_hub = registry == DOCKER_HUB;
    let names_it = first.eq_ignore_ascii_case(&registry) || first == "index.docker.io";
    let rest = if names_it { image.split_once('/').map_or("", |(_, rest)| rest) } else { image };
    let slash = rest.rfind('/').map_or(0, |slash| slash + 1);
    let (repo, tag) = match rest[slash..].split_once(':') {
        Some((name, tag)) => (format!("{}{name}", &rest[..slash]), tag),
        None => (rest.to_owned(), "latest"),
    };
    let repo = if is_hub && !repo.contains('/') { format!("library/{repo}") } else { repo };
    if !repo.split('/').all(is_part) || !is_part(tag) {
        return Err(wrong());
    }
    let (base, tag) = (base(&registry).map_err(|_| wrong())?, tag.to_owned());
    Ok(Place { base, repo, tag })
}

fn is_part(text: &str) -> bool {
    !matches!(text, "" | "." | "..")
        && text.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Where a registry answers questions.
fn base(registry: &str) -> Result<Url> {
    let host = if registry == DOCKER_HUB { "registry-1.docker.io" } else { registry };
    let url = |scheme| {
        Url::parse(&format!("{scheme}://{host}/v2/"))
            .map_err(|_| Error::invalid("address", "This is not the address of a registry."))
    };
    match url("https")? {
        safe if is_here(&safe) => url("http"),
        safe => Ok(safe),
    }
}

/// The question for the next page, in `Link: </v2/shop/tags/list?last=1.2&n=1000>; rel="next"`. Only
/// the question is taken from it, so it always goes to the same place.
fn next_page(answer: &Response) -> Option<String> {
    let link = answer.headers().get(header::LINK)?.to_str().ok()?;
    let (to, rest) = link.trim().strip_prefix('<')?.split_once('>')?;
    let is_next = rest.to_ascii_lowercase().replace('"', "").contains("rel=next");
    to.split_once('?').filter(|_| is_next).map(|(_, query)| query.to_owned())
}

/// `latest`, then by the numbers in the names, so that 1.10 comes before 1.9.
fn newest_first(a: &str, b: &str) -> Ordering {
    let is_latest = |tag: &str| tag == "latest";
    is_latest(b).cmp(&is_latest(a)).then_with(|| {
        let (mut a, mut b) = (a, b);
        loop {
            let ((first, rest), (second, other)) = (piece(a), piece(b));
            if first.is_empty() || second.is_empty() {
                return b.len().cmp(&a.len());
            }
            let number = |text: &str| text.parse::<u128>().ok();
            let order = match (number(first), number(second)) {
                (Some(first), Some(second)) => second.cmp(&first),
                // Names that begin with a number are versions.
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => first.cmp(second),
            };
            if order != Ordering::Equal {
                return order;
            }
            (a, b) = (rest, other);
        }
    })
}

/// The digits that a text begins with, or everything before the next digit.
fn piece(text: &str) -> (&str, &str) {
    let digits = text.starts_with(|c: char| c.is_ascii_digit());
    text.split_at(text.find(|c: char| c.is_ascii_digit() != digits).unwrap_or(text.len()))
}

#[derive(Debug, PartialEq)]
enum Challenge {
    Basic,
    Bearer { realm: String, service: Option<String> },
}

/// How the registry wants to be asked.
fn challenge(answer: &Response) -> Option<Challenge> {
    let all = answer.headers().get_all(header::WWW_AUTHENTICATE);
    all.iter().filter_map(|value| read_challenge(value.to_str().ok()?)).next()
}

fn read_challenge(text: &str) -> Option<Challenge> {
    let (kind, mut rest) = text.trim().split_once(' ').unwrap_or((text.trim(), ""));
    if kind.eq_ignore_ascii_case("basic") {
        return Some(Challenge::Basic);
    }
    if !kind.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let (mut realm, mut service) = (None, None);
    // A value can hold a comma, so it is read up to its quote.
    while let Some((name, after)) = rest.split_once('=') {
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => after.split_once(',').unwrap_or((after, "")),
        };
        match name.trim_matches([' ', ',']).to_ascii_lowercase().as_str() {
            "realm" => realm = Some(value.to_owned()),
            "service" => service = Some(value.to_owned()),
            _ => {}
        }
        rest = next;
    }
    Some(Challenge::Bearer { realm: realm?, service })
}

#[cfg(test)]
mod tests {
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path, query_param, query_param_is_missing},
    };

    use super::*;

    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn an_image_is_asked_for_where_docker_would() {
        for (image, url) in [
            ("ghost:6", "https://registry-1.docker.io/v2/library/ghost/manifests/6"),
            ("ghost", "https://registry-1.docker.io/v2/library/ghost/manifests/latest"),
            ("docker.io/a/b:1", "https://registry-1.docker.io/v2/a/b/manifests/1"),
            ("index.docker.io/a/b:1", "https://registry-1.docker.io/v2/a/b/manifests/1"),
            ("ghcr.io/a/b/c:v1.2", "https://ghcr.io/v2/a/b/c/manifests/v1.2"),
            ("shop.example:5000/a", "https://shop.example:5000/v2/a/manifests/latest"),
            ("127.0.0.1:5000/a:1", "http://127.0.0.1:5000/v2/a/manifests/1"),
        ] {
            let place = place(image).unwrap();
            let found = place.url(&["manifests", &place.tag]).unwrap();
            assert_eq!(found.as_str(), url, "{image}");
        }
        for wrong in ["", "a/../b", "ghcr.io/", "ghcr.io/a?x=1", "a:b c", "a//b", "a:", "é"] {
            assert_eq!(place(wrong).unwrap_err().code(), "invalid", "{wrong}");
        }
    }

    #[test]
    fn a_registry_says_where_to_sign_in() {
        let bearer = |realm: &str, service: Option<&str>| {
            Some(Challenge::Bearer { realm: realm.into(), service: service.map(Into::into) })
        };
        let hub = "Bearer realm=\"https://auth.docker.io/token\",service=\"registry.docker.io\",\
                   scope=\"repository:a/b:pull,push\"";
        let expected = bearer("https://auth.docker.io/token", Some("registry.docker.io"));
        assert_eq!(read_challenge(hub), expected);
        assert_eq!(read_challenge("bearer realm=x, service=y"), bearer("x", Some("y")));
        assert_eq!(read_challenge("Basic realm=\"test\""), Some(Challenge::Basic));
        assert_eq!(read_challenge("Bearer service=\"x\""), None);
        assert_eq!(read_challenge("Bearer realm=\"x"), None);
        assert_eq!(read_challenge("Negotiate"), None);
    }

    async fn registry() -> (MockServer, String) {
        let server = MockServer::start().await;
        let image = format!("{}/team/shop:1", server.address());
        (server, image)
    }

    fn login() -> Login {
        let password = Secret::from("hunter2");
        Login { registry: "any".into(), username: "dana".into(), password }
    }

    fn found() -> ResponseTemplate {
        ResponseTemplate::new(200).insert_header("Docker-Content-Digest", DIGEST)
    }

    /// Asks for a token first, and gives one only to dana.
    async fn wants_token(server: &MockServer, realm: &str) {
        let place = "/v2/team/shop/manifests/1";
        let known = Mock::given(method("HEAD")).and(path(place));
        known
            .and(header("authorization", "Bearer t0ken"))
            .respond_with(found())
            .mount(server)
            .await;
        let how = format!("Bearer realm=\"{realm}\",service=\"here\"");
        let ask = ResponseTemplate::new(401).insert_header("WWW-Authenticate", &*how);
        Mock::given(method("HEAD")).and(path(place)).respond_with(ask).mount(server).await;
        Mock::given(method("GET"))
            .and(path("/token"))
            .and(query_param("scope", "repository:team/shop:pull"))
            .and(query_param("service", "here"))
            .and(header("authorization", "Basic ZGFuYTpodW50ZXIy"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{\"token\":\"t0ken\"}"))
            .mount(server)
            .await;
        Mock::given(path("/token")).respond_with(ResponseTemplate::new(401)).mount(server).await;
    }

    #[tokio::test]
    async fn a_private_image_is_read_with_its_login() {
        let (server, image) = registry().await;
        wants_token(&server, &format!("{}/token", server.uri())).await;
        let reach = Reach::new(false);
        assert_eq!(newest(&image, reach, Some(&login())).await.unwrap(), DIGEST);
        let error = newest(&image, reach, None).await.unwrap_err().public_message();
        assert!(error.contains("If it is private"), "{error}");
    }

    #[tokio::test]
    async fn a_registry_cannot_send_podnest_into_its_own_network() {
        let (server, image) = registry().await;
        for realm in [
            "https://169.254.169.254/token",
            "http://169.254.169.254/token",
            "https://10.0.0.5/token",
            "http://auth.example/token",
            "file:///etc/passwd",
            "token",
        ] {
            server.reset().await;
            wants_token(&server, realm).await;
            let error = newest(&image, Reach::new(false), Some(&login())).await.unwrap_err();
            assert!(!format!("{error:?}").contains("hunter2"), "{realm}");
            let asked = server.received_requests().await.unwrap();
            assert_eq!(asked.len(), 1, "{realm}");
            assert!(!asked[0].headers.contains_key("authorization"), "{realm}");
        }
        // It does not follow either.
        server.reset().await;
        let elsewhere = ResponseTemplate::new(307).insert_header("Location", "/other");
        Mock::given(path("/v2/team/shop/manifests/1")).respond_with(elsewhere).mount(&server).await;
        Mock::given(path("/other")).respond_with(found()).expect(0).mount(&server).await;
        newest(&image, Reach::new(true), None).await.unwrap_err();
        newest("169.254.169.254/a:1", Reach::new(true), None).await.unwrap_err();
        newest("10.0.0.5/a:1", Reach::new(false), None).await.unwrap_err();
    }

    #[tokio::test]
    async fn an_answer_that_is_no_digest_is_not_believed_or_shown() {
        let (server, image) = registry().await;
        let long = "x".repeat(MOST_BYTES + 1);
        for (answer, says) in [
            (ResponseTemplate::new(200), "makes no sense"),
            (found().insert_header("Docker-Content-Digest", "sha256:SECRET"), "makes no sense"),
            (ResponseTemplate::new(404).set_body_string("SECRET"), "has no image"),
            (ResponseTemplate::new(429), "too often"),
            (ResponseTemplate::new(500).set_body_string("SECRET"), "makes no sense"),
            (ResponseTemplate::new(403), "If it is private"),
        ] {
            server.reset().await;
            Mock::given(method("HEAD")).respond_with(answer).mount(&server).await;
            let error = newest(&image, Reach::new(true), None).await.unwrap_err().public_message();
            assert!(error.contains(says) && !error.contains("SECRET"), "{error}");
        }
        server.reset().await;
        wants_token(&server, &format!("{}/long", server.uri())).await;
        let answer = ResponseTemplate::new(200).set_body_string(long);
        Mock::given(path("/long")).respond_with(answer).mount(&server).await;
        let error = newest(&image, Reach::new(true), None).await.unwrap_err().public_message();
        assert!(error.contains("makes no sense"), "{error}");
        let error =
            newest("127.0.0.1:9/a:1", Reach::new(true), None).await.unwrap_err().public_message();
        assert!(error.contains("does not answer"), "{error}");
    }

    struct Own(Login);

    #[async_trait::async_trait]
    impl ImageRegistry for Own {
        fn address(&self) -> &str {
            &self.0.registry
        }

        async fn login(&self, _: Checked) -> Result<Login> {
            Ok(self.0.clone())
        }
    }

    fn own(server: &MockServer) -> Own {
        Own(Login { registry: server.address().to_string(), ..login() })
    }

    #[tokio::test]
    async fn all_versions_of_a_private_image_are_listed() {
        let (server, image) = registry().await;
        let place = "/v2/team/shop/tags/list";
        let page = |tags: &[&str]| {
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "tags": tags }))
        };
        // The address in it is not followed, only its question.
        let more = "<https://thief.example/v2/x/tags/list?last=1.9&n=1000>; rel=\"next\"";
        for (last, answer) in [
            (None, page(&["1.10", "1.9", "a b", "latest"]).insert_header("Link", more)),
            (Some("1.9"), page(&["beta", "2", "1.10-slim"])),
        ] {
            let known = Mock::given(method("GET")).and(path(place));
            let known = known.and(header("authorization", "Bearer t0ken"));
            let known = match last {
                Some(last) => known.and(query_param("last", last)),
                None => known.and(query_param_is_missing("last")),
            };
            known.respond_with(answer).expect(1).mount(&server).await;
        }
        let how = format!("Bearer realm=\"{}/token\",service=\"here\"", server.uri());
        let ask = ResponseTemplate::new(401).insert_header("WWW-Authenticate", &*how);
        Mock::given(path(place)).respond_with(ask).expect(1).mount(&server).await;
        Mock::given(path("/token"))
            .and(query_param("scope", "repository:team/shop:pull"))
            .and(header("authorization", "Basic ZGFuYTpodW50ZXIy"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{\"token\":\"t0ken\"}"))
            .expect(1)
            .mount(&server)
            .await;
        let found = tags(&own(&server), &image, Reach::new(false)).await.unwrap();
        assert_eq!(found, ["latest", "2", "1.10-slim", "1.10", "1.9", "beta"]);
    }

    #[tokio::test]
    async fn all_pages_together_have_one_limit() {
        let (server, image) = registry().await;
        // Each page is small enough by itself, and the list never ends.
        let filler = "x".repeat(MOST_BYTES_OF_TAGS / 3);
        let page = ResponseTemplate::new(200)
            .set_body_json(serde_json::json!({ "tags": ["1"], "filler": filler }))
            .insert_header("Link", "</v2/team/shop/tags/list?last=1>; rel=\"next\"");
        Mock::given(path("/v2/team/shop/tags/list"))
            .respond_with(page)
            .expect(3)
            .mount(&server)
            .await;
        let error = tags(&own(&server), &image, Reach::new(false)).await.unwrap_err();
        assert!(error.public_message().contains("makes no sense"), "{error}");
    }

    #[tokio::test]
    async fn a_login_never_goes_to_another_registry() {
        let (server, _) = registry().await;
        for image in ["ghcr.io/team/shop", "nginx", "127.0.0.1:9/team/shop"] {
            let error = tags(&own(&server), image, Reach::new(true)).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{image}");
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_login_is_tried_without_an_image() {
        for (basic, good) in [(true, true), (true, false), (false, true), (false, false)] {
            let (server, _) = registry().await;
            let right = if good { "Basic ZGFuYTpodW50ZXIy" } else { "Basic other" };
            let token = ResponseTemplate::new(200).set_body_string("{\"access_token\":\"t\"}");
            Mock::given(path("/token"))
                .and(header("authorization", right))
                .and(query_param_is_missing("scope"))
                .respond_with(token)
                .mount(&server)
                .await;
            Mock::given(path("/token"))
                .respond_with(ResponseTemplate::new(401))
                .mount(&server)
                .await;
            Mock::given(path("/v2/"))
                .and(header("authorization", if basic { right } else { "Bearer t" }))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
            let how = if basic {
                "Basic realm=\"x\"".to_owned()
            } else {
                format!("Bearer realm=\"{}/token\"", server.uri())
            };
            let ask = ResponseTemplate::new(401).insert_header("WWW-Authenticate", &*how);
            Mock::given(path("/v2/")).respond_with(ask).mount(&server).await;
            let done = check_login(&own(&server), Reach::new(true)).await;
            assert_eq!(done.is_ok(), good, "{how}");
            if let Err(error) = done {
                assert_eq!(error.code(), "invalid");
                assert!(error.public_message().contains("refused the login"), "{error}");
            }
        }
        // That says nothing about the login.
        let (server, _) = registry().await;
        Mock::given(path("/v2/")).respond_with(ResponseTemplate::new(503)).mount(&server).await;
        let error = check_login(&own(&server), Reach::new(true)).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
    }
}
