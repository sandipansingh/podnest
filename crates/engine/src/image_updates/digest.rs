//! Asks a registry which version of an image it has, without downloading it.
//!
//! The version is the digest: the checksum of everything in the image. A person types the name of
//! the image, and its registry says where to sign in, so every address is checked before Podnest
//! connects there. Nothing that the other side answers is shown to anybody.

use std::time::Duration;

use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_integrations::{
    network::{Reach, Unreachable},
    registries::{Login, registry_of},
};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, header, redirect::Policy};
use serde::Deserialize;
use url::{Host, Url};

use crate::host::registry;

/// A list for several kinds of computers, or one image. In the same order always, because the
/// answer depends on it.
pub(crate) const KINDS: &str = "application/vnd.oci.image.index.v1+json, \
                     application/vnd.docker.distribution.manifest.list.v2+json, \
                     application/vnd.oci.image.manifest.v1+json, \
                     application/vnd.docker.distribution.manifest.v2+json";
/// Longer answers to a sign-in are not read.
const MOST_BYTES: usize = 64 * 1024;

/// Where to ask for an image.
#[derive(Debug, PartialEq)]
pub(crate) struct Place {
    pub(crate) url: Url,
    /// The name of the image inside its registry.
    repo: String,
}

/// The digest of the newest image with this name.
pub async fn newest(image: &str, reach: Reach, login: Option<&Login>) -> Result<String> {
    registry::check(image, reach).await?;
    let place = place(image)?;
    let client = Client::builder()
        .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        // One could lead into this network, or hand the login to somebody else.
        .redirect(Policy::none());
    let asker = Asker { client: reach.guard(client).build().internal()?, reach, image };
    let ask =
        || asker.client.request(Method::HEAD, place.url.clone()).header(header::ACCEPT, KINDS);
    let mut answer = asker.send(ask()).await?;
    if answer.status() == StatusCode::UNAUTHORIZED {
        let ask = match challenge(&answer) {
            Some(Challenge::Basic) => match login {
                Some(login) => ask().basic_auth(&login.username, Some(login.password.expose())),
                None => return Err(asker.refused()),
            },
            Some(Challenge::Bearer { realm, service }) => {
                let token = asker.token(&place, &realm, service.as_deref(), login).await?;
                ask().bearer_auth(token.expose())
            }
            None => return Err(asker.refused()),
        };
        answer = asker.send(ask).await?;
    }
    match answer.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(asker.refused()),
        StatusCode::NOT_FOUND => {
            return Err(Error::conflict(format!("The registry has no image {image}.")));
        }
        StatusCode::TOO_MANY_REQUESTS => {
            return Err(Error::conflict(
                "The registry was asked too often. Podnest asks again later.",
            ));
        }
        _ => return Err(asker.odd()),
    }
    let digest = answer.headers().get("docker-content-digest").and_then(|d| d.to_str().ok());
    digest.filter(|digest| is_digest(digest)).map(str::to_owned).ok_or_else(|| asker.odd())
}

pub(crate) struct Asker<'a> {
    pub(crate) client: Client,
    pub(crate) reach: Reach,
    pub(crate) image: &'a str,
}

impl Asker<'_> {
    pub(crate) async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let request = request.build().internal()?;
        // The client checks names, but not an address that stands in the URL.
        self.reach.check_url(request.url()).map_err(|error| self.failed(Some(error)))?;
        self.client.execute(request).await.map_err(|error| self.failed(Unreachable::within(&error)))
    }

    /// Signs in as Docker does. With a login it goes only where nobody on the way can read it.
    pub(crate) async fn token(
        &self,
        place: &Place,
        realm: &str,
        service: Option<&str>,
        login: Option<&Login>,
    ) -> Result<Secret> {
        let mut url = Url::parse(realm).map_err(|_| self.odd())?;
        let safe = url.scheme() == "https"
            || (url.scheme() == "http" && place.url.scheme() == "http" && is_here(&url));
        if !safe {
            return Err(self.odd());
        }
        let scope = format!("repository:{}:pull", place.repo);
        url.query_pairs_mut().append_pair("scope", &scope);
        if let Some(service) = service {
            url.query_pairs_mut().append_pair("service", service);
        }
        let mut ask = self.client.get(url);
        if let Some(login) = login {
            ask = ask.basic_auth(&login.username, Some(login.password.expose()));
        }
        let mut answer = self.send(ask).await?;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(self.refused()),
            _ => return Err(self.odd()),
        }
        let mut body = Vec::new();
        while let Some(part) = answer.chunk().await.map_err(|_| self.failed(None))? {
            if body.len() + part.len() > MOST_BYTES {
                return Err(self.odd());
            }
            body.extend_from_slice(&part);
        }
        #[derive(Deserialize)]
        struct Token {
            token: Option<Secret>,
            access_token: Option<Secret>,
        }
        let token: Token = serde_json::from_slice(&body).map_err(|_| self.odd())?;
        token.token.or(token.access_token).ok_or_else(|| self.odd())
    }

    pub(crate) fn refused(&self) -> Error {
        Error::conflict(format!(
            "The registry does not let Podnest read {}. If it is private, choose its connection in \
             the app's settings.",
            self.image
        ))
    }

    pub(crate) fn odd(&self) -> Error {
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

pub(crate) fn place(image: &str) -> Result<Place> {
    let wrong = || {
        let message = format!("\"{image}\" is not a valid name. It looks like postgres:17.");
        Error::invalid("image", message)
    };
    let registry = registry_of(image);
    let first = image.split('/').next().unwrap_or_default();
    let is_hub = registry == "docker.io";
    let names_it = first.eq_ignore_ascii_case(&registry) || first == "index.docker.io";
    let rest = if names_it { image.split_once('/').map_or("", |(_, rest)| rest) } else { image };
    let slash = rest.rfind('/').map_or(0, |slash| slash + 1);
    let (repo, tag) = match rest[slash..].split_once(':') {
        Some((name, tag)) => (format!("{}{name}", &rest[..slash]), tag),
        None => (rest.to_owned(), "latest"),
    };
    let repo = if is_hub && !repo.contains('/') { format!("library/{repo}") } else { repo };
    let part = |text: &str| {
        !matches!(text, "" | "." | "..")
            && text.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    };
    if !repo.split('/').all(part) || !part(tag) {
        return Err(wrong());
    }
    let host = if is_hub { "registry-1.docker.io" } else { &*registry };
    let url = |scheme| {
        Url::parse(&format!("{scheme}://{host}/v2/{repo}/manifests/{tag}")).map_err(|_| wrong())
    };
    let url = match url("https")? {
        safe if is_here(&safe) => url("http")?,
        safe => safe,
    };
    Ok(Place { url, repo })
}

#[derive(Debug, PartialEq)]
pub(crate) enum Challenge {
    Basic,
    Bearer { realm: String, service: Option<String> },
}

/// How the registry wants to be asked.
pub(crate) fn challenge(answer: &Response) -> Option<Challenge> {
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
    use podnest_integrations::network::allow_this_machine;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path, query_param},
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
            assert_eq!(place(image).unwrap().url.as_str(), url, "{image}");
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
        allow_this_machine();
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
}
