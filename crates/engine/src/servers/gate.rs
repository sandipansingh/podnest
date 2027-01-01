//! Lets the Caddy of another server ask `web` whether a visitor may open an app.
//!
//! The other server opens a socket that leads back here through SSH. Only its Caddy can use that
//! socket, and no app: it is a file, not a port. What comes through is not trusted. Only the
//! questions of the login gate, and the one that wakes an app up, go on to `web`, and only about apps on that server, so that nobody
//! there gets a way into Podnest's own API.

use std::{
    collections::HashSet,
    convert::Infallible,
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{Context, anyhow};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::Bytes,
    client::conn::http1 as client,
    header::{self, HeaderName},
    server::conn::http1 as server,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::link::Link;

/// The folder of the socket, as Caddy sees it.
pub const INSIDE: &str = "/run/podnest-gate";
pub const SOCKET: &str = "web.sock";

const SERVICE: &str = "x-podnest-service";
const PATHS: [&str; 3] = ["/api/v1/gate/check", "/api/v1/gate/enter", ASLEEP];
/// Here `web` holds the answer until an app is awake.
const ASLEEP: &str = "/api/v1/gate/asleep";
/// Everything that `web` answers here is a redirect or a short text.
const LARGEST_ANSWER: usize = 64 * 1024;
const LONGEST_ANSWER: Duration = Duration::from_secs(10);
const LONGEST_START: Duration = Duration::from_secs(40);
/// Caddy keeps few connections, and uses each for many requests.
const CONNECTIONS: usize = 256;
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

type Services = Arc<RwLock<HashSet<String>>>;

/// The way back from one server. It ends when this is dropped.
pub struct Gate {
    services: Services,
    _stop: DropGuard,
}

impl Gate {
    /// `folder` is on the other server. `web` is an address such as `podnest-web:3000`.
    pub fn open(link: Arc<Link>, folder: String, web: String, services: HashSet<String>) -> Self {
        let services: Services = Arc::new(RwLock::new(services));
        let stop = CancellationToken::new();
        let (allowed, stopped) = (services.clone(), stop.clone());
        tokio::spawn(async move {
            stopped.run_until_cancelled(keep_open(&link, &folder, &web, &allowed)).await;
        });
        Self { services, _stop: stop.drop_guard() }
    }

    /// The gated apps on the server, and those that may sleep.
    pub fn set(&self, services: HashSet<String>) {
        *self.services.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = services;
    }
}

async fn keep_open(link: &Link, folder: &str, web: &str, services: &Services) {
    let mut pause = FIRST_PAUSE;
    loop {
        match serve(link, folder, web, services).await {
            // It worked until now, so the server may only have restarted.
            Ok(()) => pause = FIRST_PAUSE,
            Err(error) => {
                tracing::warn!(
                    "apps with a login gate on {} are closed for everyone, because this server \
                     cannot ask Podnest: {error:#}",
                    link.login().host
                );
            }
        }
        sleep(pause).await;
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// Answers until the connection is lost.
async fn serve(link: &Link, folder: &str, web: &str, services: &Services) -> anyhow::Result<()> {
    let mut visitors = link.listen(folder, SOCKET).await?;
    let room = Arc::new(Semaphore::new(CONNECTIONS));
    while let Some(channel) = visitors.next().await {
        let Ok(place) = room.clone().acquire_owned().await else { break };
        let (web, services) = (web.to_owned(), services.clone());
        tokio::spawn(async move {
            answer_all(channel.into_stream(), &web, &services).await;
            drop(place);
        });
    }
    Ok(())
}

async fn answer_all(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    web: &str,
    services: &Services,
) {
    let answer = service_fn(async |request: Request<hyper::body::Incoming>| {
        let head = request.map(drop);
        let answer = match question(&head, services) {
            Some(question) => {
                let longest = match question.uri().path() {
                    ASLEEP => LONGEST_START,
                    _ => LONGEST_ANSWER,
                };
                let asked = timeout(longest, ask(web, question)).await;
                asked.map_err(|_| anyhow!("no answer in time")).flatten().unwrap_or_else(|error| {
                    tracing::warn!("the login gate cannot ask {web}: {error:#}");
                    empty(StatusCode::BAD_GATEWAY)
                })
            }
            None => empty(StatusCode::NOT_FOUND),
        };
        Ok::<_, Infallible>(answer)
    });
    let mut server = server::Builder::new();
    server.timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(300));
    if let Err(error) = server.serve_connection(TokioIo::new(stream), answer).await {
        tracing::debug!("a question of the login gate: {error}");
    }
}

/// What `web` is asked. `None` if it is not one of the gate's questions about an app over there.
fn question(asked: &Request<()>, services: &Services) -> Option<Request<Full<Bytes>>> {
    let mut named = asked.headers().get_all(SERVICE).iter();
    let (service, others) = (named.next()?.to_str().ok()?, named.next());
    let known = services.read().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(service);
    let path = PATHS.contains(&asked.uri().path());
    if !known || others.is_some() || !path || asked.method() != Method::GET {
        return None;
    }
    // A key or another way to sign in has no meaning here.
    let mut headers = passed_on(asked.headers());
    headers.remove(header::AUTHORIZATION);
    let target = asked.uri().path_and_query()?.as_str();
    let mut question = Request::get(target).body(Full::default()).ok()?;
    *question.headers_mut() = headers;
    Some(question)
}

async fn ask(web: &str, question: Request<Full<Bytes>>) -> anyhow::Result<Response<Full<Bytes>>> {
    let stream = TcpStream::connect(web).await?;
    let (mut sender, connection) = client::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection);
    let (head, body) = sender.send_request(question).await?.into_parts();
    let body = Limited::new(body, LARGEST_ANSWER).collect().await;
    let body = body.map_err(|error| anyhow!(error)).context("its answer")?.to_bytes();
    let mut answer = Response::new(Full::new(body));
    *answer.status_mut() = head.status;
    *answer.headers_mut() = passed_on(&head.headers);
    Ok(answer)
}

/// Without what is only about one connection, or about the body that is written again.
fn passed_on(headers: &HeaderMap) -> HeaderMap {
    const OWN: [HeaderName; 8] = [
        header::CONNECTION,
        header::UPGRADE,
        header::TRANSFER_ENCODING,
        header::CONTENT_LENGTH,
        header::TE,
        header::TRAILER,
        header::EXPECT,
        header::PROXY_AUTHORIZATION,
    ];
    let mut headers = headers.clone();
    for name in OWN {
        headers.remove(name);
    }
    headers
}

fn empty(status: StatusCode) -> Response<Full<Bytes>> {
    let mut answer = Response::new(Full::default());
    *answer.status_mut() = status;
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(method: &str, target: &str, service: &str) -> Request<()> {
        let request = Request::builder().method(method).uri(target);
        let request = request.header(SERVICE, service).header("Host", "shop.example.com");
        let request = request.header("Cookie", "a=b").header("Authorization", "Bearer pod_x");
        request.header("Connection", "Upgrade").header("Upgrade", "websocket").body(()).unwrap()
    }

    #[test]
    fn only_the_gates_questions_about_apps_of_this_server_go_through() {
        let services: Services = Arc::new(RwLock::new(HashSet::from(["svc_here".to_owned()])));
        let through = |request: &Request<()>| question(request, &services).is_some();
        assert!(through(&asked("GET", "/api/v1/gate/check", "svc_here")));
        assert!(through(&asked("GET", "/api/v1/gate/enter?code=x", "svc_here")));
        assert!(through(&asked("GET", "/api/v1/gate/asleep", "svc_here")));
        for (method, target, service) in [
            ("GET", "/api/v1/gate/check", "svc_elsewhere"),
            ("GET", "/api/v1/gate/check", ""),
            ("POST", "/api/v1/gate/check", "svc_here"),
            ("GET", "/api/v1/gate/start?ticket=x", "svc_here"),
            ("GET", "/api/v1/gate/check/../../projects", "svc_here"),
            ("GET", "/api/v1/gate/%63heck", "svc_here"),
            ("GET", "/api/v1/projects", "svc_here"),
            ("GET", "/", "svc_here"),
        ] {
            assert!(!through(&asked(method, target, service)), "{method} {target} {service}");
        }
        let mut twice = asked("GET", "/api/v1/gate/check", "svc_here");
        twice.headers_mut().append(SERVICE, "svc_elsewhere".parse().unwrap());
        assert!(!through(&twice));
    }

    #[test]
    fn a_question_keeps_the_visitors_cookie_and_loses_what_is_not_for_web() {
        let services: Services = Arc::new(RwLock::new(HashSet::from(["svc_here".to_owned()])));
        let asked = asked("GET", "/api/v1/gate/enter?code=x%20y", "svc_here");
        let question = question(&asked, &services).unwrap();
        assert_eq!(question.uri(), "/api/v1/gate/enter?code=x%20y");
        let mut names: Vec<_> = question.headers().keys().map(HeaderName::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["cookie", "host", SERVICE]);
    }
}
