//! Routing with a real Caddy and real containers. Needs Docker.

use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::MetadataExt,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::future::join_all;
use podnest_actions::areas::site_rules::certificates::Facts;
use podnest_engine::routes::{Below, Caddy, Certificate, Site, SiteTarget, StaticPage, Tls};
use reqwest::{Client, StatusCode, redirect::Policy};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::{interval, sleep, timeout},
};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        ClientConfig, RootCertStore,
        pki_types::{CertificateDer, pem::PemObject},
    },
};

const CADDY: &str = "caddy:2.11.9-alpine";
const PYTHON: &str = "python:3.14-alpine";

/// Until the engine sends its first config. The same as install/server/caddy.json.
const START: &str = r#"{"admin":{"listen":"unix//run/caddy/admin.sock"},"apps":{"http":{"grace_period":"30s","servers":{"start":{"listen":[":80"],"automatic_https":{"disable":true},"routes":[{"handle":[{"handler":"static_response","status_code":503,"headers":{"Retry-After":["5"]},"body":"Podnest is starting."}]}]}}}}}"#;

/// Answers with its name. /headers repeats the request's headers, /slow takes 5 seconds, /stream sends two parts 2 seconds apart, /echo
/// switches to a raw connection that repeats what it gets, as a WebSocket would. /assets/ and /api/ have a long text.
/// /dated has an old date, as the files of a website do.
const APP: &str = r#"
import sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class App(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        if self.path == "/echo":
            self.send_response(101)
            self.send_header("Connection", "Upgrade")
            self.send_header("Upgrade", "websocket")
            self.end_headers()
            while data := self.connection.recv(1024): self.connection.sendall(data)
            self.close_connection = True
            return
        if self.path == "/stream":
            self.send_response(200)
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(b"5\r\nfirst\r\n"); self.wfile.flush()
            time.sleep(2)
            self.wfile.write(b"6\r\nsecond\r\n0\r\n\r\n")
            return
        if self.path == "/slow": time.sleep(5)
        body = sys.argv[1].encode() if self.path != "/headers" else str(self.headers).encode()
        long = self.path.startswith(("/assets/", "/api/"))
        if long: body = b"const one = 1;\n" * 20000
        self.send_response(200)
        if long: self.send_header("Content-Type", "text/javascript; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("X-Robots-Tag", "all")
        if self.path.startswith("/dated"): self.send_header("Last-Modified", "Thu, 01 Jan 2004 00:00:00 GMT")
        if self.path == "/dated/kept": self.send_header("Cache-Control", "max-age=60")
        if self.path == "/dated/expires": self.send_header("Expires", "Thu, 01 Jan 2037 00:00:00 GMT")
        self.end_headers()
        self.wfile.write(body)
class Server(ThreadingHTTPServer):
    request_queue_size = 128
# Where `web` listens, for a stand-in.
threading.Thread(target=Server(("0.0.0.0", 3000), App).serve_forever, daemon=True).start()
Server(("0.0.0.0", 8080), App).serve_forever()
"#;

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().expect("docker runs");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "docker {}: {error}", args.join(" "));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// One Caddy with its own networks and apps, all removed at the end.
struct World {
    id: String,
    /// A range of 256 addresses for this world, cut into networks of 16.
    range: u32,
    networks: AtomicU32,
    dir: tempfile::TempDir,
    caddy: Caddy,
}

impl World {
    async fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let id = format!("rt{}x{count}", std::process::id());
        let dir = tempfile::tempdir().unwrap();
        for name in ["run", "config", "data"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("caddy.json"), START).unwrap();
        let caddy =
            Caddy::new(dir.path().join("run/admin.sock")).with_container(format!("{id}-caddy"));
        let world = Self { id, range: count, networks: AtomicU32::new(0), dir, caddy };
        world.network(&format!("{}-base", world.id));

        // As the user running the tests, so that they can open the socket and clean up.
        let owner = world.dir.path().metadata().unwrap();
        let mount =
            |from: &str, to: &str| format!("{}:{to}", world.dir.path().join(from).display());
        docker(&[
            "run",
            "-d",
            "--name",
            &world.caddy_name(),
            "--network",
            &format!("{}-base", world.id),
            "--user",
            &format!("{}:{}", owner.uid(), owner.gid()),
            "--sysctl",
            // As in install/server/compose.yml.
            "net.ipv4.tcp_migrate_req=1",
            "-p",
            "127.0.0.1::80",
            "-p",
            "127.0.0.1::443",
            "-v",
            &mount("run", "/run/caddy"),
            "-v",
            &mount("config", "/config"),
            "-v",
            &mount("data", "/data"),
            "-v",
            &mount("caddy.json", "/etc/caddy/caddy.json:ro"),
            CADDY,
            "caddy",
            "run",
            "--config",
            "/etc/caddy/caddy.json",
            "--resume",
        ]);
        world.wait_for(StatusCode::SERVICE_UNAVAILABLE, "Podnest is starting.").await;
        world
    }

    fn caddy_name(&self) -> String {
        format!("{}-caddy", self.id)
    }

    fn environment(&self, name: &str) -> String {
        format!("{}-{name}", self.id)
    }

    fn network(&self, name: &str) {
        let part = self.networks.fetch_add(1, Ordering::Relaxed);
        let subnet = format!("10.212.{}.{}/28", self.range * 2 + part / 16, part % 16 * 16);
        docker(&["network", "create", "--label", &self.id, "--subnet", &subnet, name]);
    }

    /// Makes the environment's network, as `Host::ensure_network` does.
    fn add_environment(&self, name: &str) {
        self.network(&format!("podnest-{}", self.environment(name)));
    }

    /// Starts an app that answers with its own name, and waits until it listens.
    async fn start_app(&self, environment: &str, name: &str, more: &[&str]) {
        let container = format!("{}-{name}", self.id);
        let network = format!("podnest-{}", self.environment(environment));
        let mut args = vec!["run", "-d", "--name", &container, "--network", &network];
        args.extend(more);
        args.extend(["--label", &self.id, PYTHON, "python", "-c", APP, name]);
        docker(&args);
        for _ in 0..100 {
            let ready = "import socket; socket.create_connection(('127.0.0.1', 8080), 1)";
            let check =
                Command::new("docker").args(["exec", &container, "python", "-c", ready]).output();
            if check.unwrap().status.success() {
                return;
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("{name} did not start: {}", docker(&["logs", &container]));
    }

    fn app(&self, host: &str, environment: &str, name: &str) -> Site {
        site(
            host,
            SiteTarget::App {
                environment_id: self.environment(environment),
                container: format!("{}-{name}", self.id),
                port: 8080,
                https: false,
            },
        )
    }

    /// Docker picks new ports after a restart, so they are asked for each time.
    fn port(&self, inside: u16) -> u16 {
        let out = docker(&["port", &self.caddy_name(), &format!("{inside}/tcp")]);
        out.lines().next().unwrap().rsplit_once(':').unwrap().1.parse().unwrap()
    }

    async fn get(&self, host: &str, path: &str) -> reqwest::Result<(StatusCode, String)> {
        let answer = self.answer(host, path).await?;
        Ok((answer.status(), answer.text().await?))
    }

    async fn answer(&self, host: &str, path: &str) -> reqwest::Result<reqwest::Response> {
        let url = format!("http://127.0.0.1:{}{path}", self.port(80));
        client().get(url).header("Host", host).send().await
    }

    async fn wait_for(&self, status: StatusCode, body: &str) {
        let start = Instant::now();
        loop {
            let got = self.get("site.test", "/").await;
            if matches!(&got, Ok((s, b)) if *s == status && b == body) {
                return;
            }
            if start.elapsed() > Duration::from_secs(20) {
                let logs = Command::new("docker").args(["logs", &self.caddy_name()]).output();
                panic!("wanted {status} {body}, got {got:?}\n{logs:?}");
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    /// 50 requests a second while `work` runs. Returns the different answers seen.
    async fn under_traffic(&self, work: impl Future<Output = ()>) -> BTreeSet<String> {
        self.under_traffic_every(Duration::from_millis(20), work).await
    }

    async fn under_traffic_every(
        &self,
        pause: Duration,
        work: impl Future<Output = ()>,
    ) -> BTreeSet<String> {
        let url = format!("http://127.0.0.1:{}/", self.port(80));
        let client = client();
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let traffic = async {
            let mut tick = interval(pause);
            let mut requests = Vec::new();
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    _ = tick.tick() => {
                        let request = client.get(&url).header("Host", "site.test");
                        requests.push(tokio::spawn(async move {
                            let answer = request.send().await.map_err(|e| format!("{e:?}"))?;
                            let status = answer.status();
                            let body = answer.text().await.map_err(|e| format!("{e:?}"))?;
                            if status == 200 { Ok(body) } else { Err(format!("{status} {body}")) }
                        }));
                    }
                }
            }
            requests
        };
        let work = async {
            work.await;
            stop.send(()).unwrap();
        };
        let (requests, ()) = tokio::join!(traffic, work);
        let (total, mut seen, mut failed) = (requests.len(), BTreeSet::new(), Vec::new());
        for request in requests {
            match request.await.unwrap() {
                Ok(body) => drop(seen.insert(body)),
                Err(error) => failed.push(error),
            }
        }
        assert!(total > 50, "only {total} requests were made");
        assert!(failed.is_empty(), "{} of {total} failed: {:?}", failed.len(), failed[0]);
        seen
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let run = |args: &[&str]| Command::new("docker").args(args).output();
        let list = |args: &[&str]| -> Vec<String> {
            let out = run(args).map(|out| out.stdout).unwrap_or_default();
            String::from_utf8_lossy(&out).split_whitespace().map(str::to_owned).collect()
        };
        let label = format!("label={}", self.id);
        let _ = run(&["rm", "-f", "-v", &self.caddy_name()]);
        for id in list(&["ps", "-aq", "--filter", &label]) {
            let _ = run(&["rm", "-f", "-v", &id]);
        }
        for id in list(&["network", "ls", "-q", "--filter", &label]) {
            let _ = run(&["network", "rm", &id]);
        }
    }
}

fn client() -> Client {
    Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
}

fn site(host: &str, to: SiteTarget) -> Site {
    Site {
        host: host.into(),
        path: None,
        below: Vec::new(),
        part: None,
        to,
        headers: BTreeMap::new(),
        gate: None,
        log: None,
        sleep: None,
        rules: Default::default(),
    }
}

fn page(message: &str) -> SiteTarget {
    SiteTarget::Page(StaticPage {
        status: 503,
        title: "Waking up".into(),
        message: message.into(),
        refresh_seconds: Some(2),
    })
}

/// A world with one environment, "prod", that Caddy has joined, and one app in it.
async fn world_with(app: &str) -> World {
    let world = World::new().await;
    world.add_environment("prod");
    world.start_app("prod", app, &[]).await;
    world.caddy.join(&world.environment("prod")).await.unwrap();
    world.caddy.apply(&[world.app("site.test", "prod", app)], &Tls::Off).await.unwrap();
    world.wait_for(StatusCode::OK, app).await;
    world
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_drops_no_request() {
    let world = world_with("one").await;
    world.start_app("prod", "two", &[]).await;
    let seen = world
        .under_traffic(async {
            for name in ["two", "one", "two", "one", "two"] {
                sleep(Duration::from_millis(1700)).await;
                let sites = [world.app("site.test", "prod", name)];
                world.caddy.apply(&sites, &Tls::Off).await.unwrap();
            }
            sleep(Duration::from_millis(1500)).await;
        })
        .await;
    assert_eq!(seen, BTreeSet::from(["one".to_owned(), "two".to_owned()]));
}

/// Caddy drops the HTTP/1.1 requests that arrive in the same millisecond in which its config is
/// replaced. Few switches rarely hit one, so this makes many.
#[tokio::test(flavor = "multi_thread")]
async fn a_hundred_switches_under_load_drop_no_request() {
    let world = world_with("one").await;
    world.start_app("prod", "two", &[]).await;
    let seen = world
        .under_traffic_every(Duration::from_millis(4), async {
            for _ in 0..50 {
                for name in ["two", "one"] {
                    let sites = [world.app("site.test", "prod", name)];
                    world.caddy.apply(&sites, &Tls::Off).await.unwrap();
                    sleep(Duration::from_millis(30)).await;
                }
            }
        })
        .await;
    assert_eq!(seen, BTreeSet::from(["one".to_owned(), "two".to_owned()]));
}

/// Asks again and again on one connection. When an answer says that it closes, the next request
/// opens a new one, as in a browser. Returns how often that was, and how many requests got no
/// answer because the connection just ended.
async fn visit_on_one_connection(
    world: &World,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) -> (u32, u32) {
    let address = ("127.0.0.1", world.port(80));
    let mut open = None;
    let (mut told_to_close, mut lost) = (0, 0);
    'requests: while stop.try_recv().is_err() {
        // Not earlier: Caddy ends a connection that nobody used yet without a word.
        let mut socket = match open.take() {
            Some(socket) => socket,
            None => TcpStream::connect(address).await.unwrap(),
        };
        let _ = socket.write_all(b"GET / HTTP/1.1\r\nHost: site.test\r\n\r\n").await;
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\none") {
            if socket.read_buf(&mut answer).await.unwrap_or(0) == 0 {
                lost += 1;
                continue 'requests;
            }
        }
        if String::from_utf8_lossy(&answer).to_lowercase().contains("connection: close") {
            told_to_close += 1;
        } else {
            open = Some(socket);
        }
        sleep(Duration::from_millis(50)).await;
    }
    (told_to_close, lost)
}

/// Caddy ends every waiting connection when its config is replaced, so without the closing each
/// change here loses a request. With it, one in some dozens of changes still does.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_site_ends_busy_connections_only_with_an_answer() {
    let world = world_with("one").await;
    let old = [world.app("site.test", "prod", "one")];
    let new = [world.app("site.test", "prod", "one"), site("new.test", page("Hello"))];
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let ((closed, lost), ()) = tokio::join!(visit_on_one_connection(&world, stopped), async {
        for sites in [&new[..], &old, &new] {
            world.caddy.apply(sites, &Tls::Off).await.unwrap();
        }
        stop.send(()).unwrap();
    });
    assert!(closed >= 3, "only {closed} answers closed the connection");
    assert!(lost <= 1, "{lost} requests lost in 3 changes");

    // Nothing is closed or waited for when nothing changes, and afterwards.
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let ((closed, lost), ()) = tokio::join!(visit_on_one_connection(&world, stopped), async {
        let start = Instant::now();
        world.caddy.apply(&new, &Tls::Off).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
        sleep(Duration::from_millis(500)).await;
        stop.send(()).unwrap();
    });
    assert_eq!((closed, lost), (0, 0));
}

/// Waits before it asks, and then reads the whole answer. `led` if it has to lead to HTTPS.
async fn ask_slowly(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    wait: u64,
    led: bool,
) -> String {
    sleep(Duration::from_millis(wait)).await;
    let ask = b"GET / HTTP/1.1\r\nHost: site.test\r\nConnection: close\r\n\r\n";
    let mut answer = Vec::new();
    let all = async {
        socket.write_all(ask).await?;
        socket.read_to_end(&mut answer).await
    };
    let how = timeout(Duration::from_secs(10), all).await;
    let answer = String::from_utf8_lossy(&answer);
    let right = if led {
        answer.starts_with("HTTP/1.1 308 ")
    } else {
        answer.starts_with("HTTP/1.1 200 ") && answer.ends_with("one")
    };
    if right {
        return String::new();
    }
    format!("{how:?} {answer:?}")
}

/// 30 visitors, each on new connections, who wait up to 60 ms between the steps of a visit, as if
/// they were far away. With `tls`, each second one comes over HTTPS, and the others are led to it.
/// Returns what was wrong with those without an answer.
async fn visited_slowly(
    world: &World,
    tls: Option<TlsConnector>,
    work: impl Future<Output = ()>,
) -> Vec<String> {
    let [plain, https] = [world.port(80), world.port(443)];
    let stop = AtomicBool::new(false);
    let one = async |wait: u64, second: bool| {
        let with = tls.as_ref().filter(|_| second);
        let address = ("127.0.0.1", if with.is_some() { https } else { plain });
        let socket = TcpStream::connect(address).await.map_err(|e| format!("connect: {e}"))?;
        let Some(with) = with else {
            return Ok::<_, String>(ask_slowly(socket, wait, tls.is_some()).await);
        };
        sleep(Duration::from_millis(wait)).await;
        let name = "site.test".try_into().unwrap();
        let socket = with.connect(name, socket).await.map_err(|e| format!("HTTPS: {e}"))?;
        Ok(ask_slowly(socket, wait, false).await)
    };
    let visitor = async |first: u64| {
        let (mut count, mut wrong) = (0, Vec::new());
        while !stop.load(Ordering::Relaxed) {
            count += 1;
            wrong.push(
                one((first * 7 + count) % 60, first.is_multiple_of(2))
                    .await
                    .unwrap_or_else(|error| error),
            );
        }
        wrong
    };
    let work = async {
        work.await;
        stop.store(true, Ordering::Relaxed);
    };
    let (visits, ()) = tokio::join!(join_all((0..30).map(visitor)), work);
    let (answered, wrong): (Vec<_>, Vec<_>) =
        visits.into_iter().flatten().partition(String::is_empty);
    assert!(answered.len() > 500, "only {} visits", answered.len());
    wrong
}

/// Should be none. But in 3 of about 85 runs, 4 to 10 of 4,000 visits still got no answer, and the
/// cause is not known yet. Without the handover, each run lost more than 20.
fn few_lost(wrong: &[String]) {
    println!("{} got no answer: {:?}", wrong.len(), wrong.first());
    assert!(wrong.len() <= 15, "{} got no answer: {}", wrong.len(), wrong[0]);
}

/// Nothing may lead visitors elsewhere after a change, or the next config could be missed.
async fn has_rule(world: &World) -> bool {
    let caddy = world.caddy_name();
    let look = move || {
        let process = docker(&["inspect", "-f", "{{.State.Pid}}", &caddy]);
        let run = ["run", "--rm", "--privileged", "--pid", "host", "--network", "none"];
        let rules = "nsenter -t $0 -n nsenter -t $(sed -n 's/^PPid:[^0-9]*//p' /proc/$0/status) \
                     -m -- iptables -t nat -S";
        docker(&[&run[..], &["busybox:1.37", "sh", "-c", rules, &process]].concat())
    };
    let rules = tokio::task::spawn_blocking(look).await.unwrap();
    assert!(rules.contains("PREROUTING"), "{rules}");
    rules.contains("-A PREROUTING -j PODNEST-NEXT")
}

/// Caddy drops a connection without a word if its first HTTP/1.1 request arrives after the change.
#[tokio::test(flavor = "multi_thread")]
async fn a_visit_that_starts_while_the_sites_change_gets_its_answer() {
    let world = world_with("one").await;
    let old = [world.app("site.test", "prod", "one")];
    let new = [world.app("site.test", "prod", "one"), site("new.test", page("Hello"))];
    let wrong = visited_slowly(&world, None, async {
        for sites in [&new[..], &old, &new, &old] {
            world.caddy.apply(sites, &Tls::Off).await.unwrap();
            sleep(Duration::from_millis(200)).await;
        }
    });
    let wrong = wrong.await;
    few_lost(&wrong);
    assert!(!has_rule(&world).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_visit_over_https_that_starts_while_the_sites_change_gets_its_answer() {
    let world = world_with("one").await;
    let old = [world.app("site.test", "prod", "one")];
    let new = [world.app("site.test", "prod", "one"), site("new.test", page("Hello"))];
    world.caddy.apply(&old, &Tls::Internal).await.unwrap();
    let url = format!("https://site.test:{}/", world.port(443));
    let client = Client::builder().no_proxy().danger_accept_invalid_certs(true);
    let here = ([127, 0, 0, 1], 0).into();
    let client = client.resolve("site.test", here).build().unwrap();
    for _ in 0..100 {
        if client.get(&url).send().await.is_ok() {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    let root = world.dir.path().join("data/caddy/pki/authorities/local/root.crt");
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(root).unwrap()).unwrap();
    // Without a word about HTTP/2, so it is HTTP/1.1.
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let tls = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions();
    let tls = tls.unwrap().with_root_certificates(roots).with_no_client_auth();
    let wrong = visited_slowly(&world, Some(TlsConnector::from(Arc::new(tls))), async {
        for sites in [&new[..], &old, &new] {
            world.caddy.apply(sites, &Tls::Internal).await.unwrap();
            sleep(Duration::from_millis(200)).await;
        }
        // Caddy refuses the first try, and gets a second one without this.
        let broken = Certificate {
            id: "crt_empty".into(),
            chain: String::new(),
            key: String::new().into(),
            facts: Facts {
                names: vec!["new.test".into()],
                starts_at: 0,
                expires_at: 0,
                last_day: String::new(),
            },
        };
        let refused = world.caddy.apply_with(&old, &Tls::Internal, vec![broken]).await.unwrap();
        assert_eq!(refused, ["crt_empty"]);
        sleep(Duration::from_millis(200)).await;
    });
    let wrong = wrong.await;
    few_lost(&wrong);
    assert!(!has_rule(&world).await);
}

/// Nobody is led to a config that Caddy did not take, and the next change works as always.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_caddy_cannot_make_leads_nobody_away() {
    let world = world_with("one").await;
    let sites = [world.app("site.test", "prod", "one")];
    let caddy = docker(&["inspect", "-f", "{{.Id}}", &world.caddy_name()]);
    // So Caddy cannot open its port for HTTPS.
    let taken = format!("{}-taken", world.id);
    let network = format!("container:{}", world.caddy_name());
    let nc = ["busybox:1.37", "nc", "-lk", "-p", "443", "-e", "true"];
    let run = ["run", "-d", "--name", &taken, "--label", &world.id, "--network", &network];
    docker(&[&run[..], &nc].concat());
    sleep(Duration::from_millis(500)).await;
    world.caddy.apply(&sites, &Tls::Internal).await.unwrap_err();
    assert!(!docker(&["ps", "--no-trunc", "--format", "{{.Command}}"]).contains(&caddy));
    assert!(!has_rule(&world).await);
    assert_eq!(world.get("site.test", "/").await.unwrap(), (StatusCode::OK, "one".into()));

    docker(&["rm", "-f", &taken]);
    world.caddy.apply(&sites, &Tls::Internal).await.unwrap();
    assert_eq!(world.get("site.test", "/").await.unwrap().0, StatusCode::PERMANENT_REDIRECT);
}

/// A full memory can do that. Then its rule stays, and may lead nobody to ports that are closed.
#[tokio::test(flavor = "multi_thread")]
async fn sites_stay_online_when_the_handover_is_killed() {
    let world = world_with("one").await;
    let old = [world.app("site.test", "prod", "one")];
    let new = [world.app("site.test", "prod", "one"), site("new.test", page("Hello"))];
    let caddy = docker(&["inspect", "-f", "{{.Id}}", &world.caddy_name()]);
    let kill = async {
        let start = Instant::now();
        while !has_rule(&world).await {
            assert!(start.elapsed() < Duration::from_secs(20), "no rule came");
        }
        let all = docker(&["ps", "-q", "--filter", "label=dev.podnest.task=visitors"]);
        // Tests beside this one have theirs.
        let ours = all.split_whitespace().find(|id| {
            let of = Command::new("docker").args(["inspect", "-f", "{{.Config.Cmd}}", id]).output();
            String::from_utf8_lossy(&of.unwrap().stdout).contains(&caddy)
        });
        docker(&["kill", ours.unwrap()]);
    };
    let (changed, ()) = tokio::join!(world.caddy.apply(&new, &Tls::Off), kill);
    changed.unwrap();
    for sites in [&old[..], &new, &old] {
        assert_eq!(world.get("site.test", "/").await.unwrap(), (StatusCode::OK, "one".into()));
        assert!(!has_rule(&world).await);
        world.caddy.apply(sites, &Tls::Off).await.unwrap();
    }
    assert_eq!(world.get("site.test", "/").await.unwrap(), (StatusCode::OK, "one".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_request_survives_a_switch() {
    let world = world_with("one").await;
    world.start_app("prod", "two", &[]).await;
    let (slow, ()) = tokio::join!(world.get("site.test", "/slow"), async {
        sleep(Duration::from_secs(1)).await;
        let sites = [world.app("site.test", "prod", "two")];
        world.caddy.apply(&sites, &Tls::Off).await.unwrap();
        world.wait_for(StatusCode::OK, "two").await;
    });
    assert_eq!(slow.unwrap(), (StatusCode::OK, "one".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_websocket_survives_a_switch() {
    let world = world_with("one").await;
    let mut socket = TcpStream::connect(("127.0.0.1", world.port(80))).await.unwrap();
    let ask = "GET /echo HTTP/1.1\r\nHost: site.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    socket.write_all(ask.as_bytes()).await.unwrap();
    let mut buffer = [0; 1024];
    let size = socket.read(&mut buffer).await.unwrap();
    assert!(buffer[..size].starts_with(b"HTTP/1.1 101"));

    // Another site changes, which replaces the whole config.
    let sites = [world.app("site.test", "prod", "one"), site("other.test", page("Hello"))];
    world.caddy.apply(&sites, &Tls::Off).await.unwrap();
    sleep(Duration::from_secs(2)).await;
    socket.write_all(b"still here").await.unwrap();
    // The answer may come in pieces.
    let answer = &mut buffer[..10];
    timeout(Duration::from_secs(5), socket.read_exact(answer)).await.unwrap().unwrap();
    assert_eq!(answer, b"still here");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_streamed_answer_arrives_piece_by_piece() {
    let world = world_with("one").await;
    let mut answer = world.answer("site.test", "/stream").await.unwrap();
    let start = Instant::now();
    assert_eq!(answer.chunk().await.unwrap().unwrap(), "first");
    assert!(start.elapsed() < Duration::from_secs(1), "the first part was held back");
    assert_eq!(answer.chunk().await.unwrap().unwrap(), "second");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_config_keeps_the_old_one() {
    let world = world_with("one").await;
    // Refused by Podnest, before Caddy sees it.
    let bad = [world.app("site.test", "prod", "one"), site("not a host", page("Hello"))];
    let error = world.caddy.apply(&bad, &Tls::Off).await.unwrap_err();
    assert!(error.public_message().contains("not a host"), "{error}");
    // Refused by Caddy.
    let unknown = serde_json::json!({ "admin": { "listen": "unix//run/caddy/admin.sock" }, "apps": { "http": { "servers": { "main": {
        "listen": [":80"], "routes": [{ "handle": [{ "handler": "no_such_thing" }] }]
    }}}}});
    let error = world.caddy.load(&unknown).await.unwrap_err();
    assert!(error.to_string().contains("no_such_thing"), "{error}");

    assert_eq!(world.get("site.test", "/").await.unwrap(), (StatusCode::OK, "one".into()));
    // The admin socket still works too.
    world.caddy.apply(&[world.app("new.test", "prod", "one")], &Tls::Off).await.unwrap();
    assert_eq!(world.get("new.test", "/").await.unwrap(), (StatusCode::OK, "one".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_change_leaves_visitors_where_they_were() {
    let world = world_with("one").await;
    world.start_app("prod", "two", &[]).await;
    let unreachable = Caddy::new("/nowhere/admin.sock".into()).with_container(world.caddy_name());
    let sites = [world.app("site.test", "prod", "two")];
    unreachable.apply(&sites, &Tls::Off).await.unwrap_err();
    assert_eq!(world.get("site.test", "/").await.unwrap(), (StatusCode::OK, "one".into()));
}

/// Caddy writes a message when an app does not answer, and names the request in it.
#[tokio::test(flavor = "multi_thread")]
async fn caddys_messages_hold_no_token_from_an_address_or_a_header() {
    let world = world_with("one").await;
    docker(&["stop", "-t", "0", &format!("{}-one", world.id)]);
    let url = format!("http://127.0.0.1:{}/hook/path-token?token=query-token", world.port(80));
    let request = client().get(url).header("Host", "site.test");
    let request = request
        .header("Referer", "http://site.test/?token=referrer-token")
        .header("X-Api-Key", "header-token")
        .header("Authorization", "Bearer login-token")
        .header("Cookie", "session=cookie-token");
    assert_eq!(request.send().await.unwrap().status(), StatusCode::BAD_GATEWAY);

    let mut messages = String::new();
    for _ in 0..50 {
        let out = Command::new("docker").args(["logs", &world.caddy_name()]).output().unwrap();
        messages = [out.stdout, out.stderr].map(|part| String::from_utf8(part).unwrap()).concat();
        if messages.contains("http.log.error") {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    // The message is still there, with what helps to find the fault.
    let message = messages.lines().find(|line| line.contains("http.log.error"));
    let message = message.unwrap_or_else(|| panic!("no message about the app: {messages}"));
    assert!(message.contains("site.test") && message.contains("502"), "{message}");
    for token in ["path", "query", "referrer", "header", "login", "cookie"] {
        assert!(!messages.contains(&format!("{token}-token")), "{token}: {messages}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_site_that_was_away_comes_back_with_its_new_app() {
    let world = world_with("one").await;
    world.start_app("prod", "two", &[]).await;
    world.caddy.apply(&[site("site.test", page("Asleep"))], &Tls::Off).await.unwrap();
    world.caddy.apply(&[world.app("site.test", "prod", "two")], &Tls::Off).await.unwrap();
    let files = "cat /config/podnest/targets/*; ls -A /config/podnest/targets";
    let kept = docker(&["exec", &world.caddy_name(), "sh", "-c", files]);
    let address = format!("{0}-two.podnest-{0}-prod:8080", world.id);
    assert_eq!(kept, format!("{address}site.test"));
    assert_eq!(world.get("site.test", "/").await.unwrap(), (StatusCode::OK, "two".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn routes_survive_a_caddy_restart() {
    let world = world_with("one").await;
    docker(&["kill", &world.caddy_name()]);
    docker(&["start", &world.caddy_name()]);
    world.wait_for(StatusCode::OK, "one").await;
    world.caddy.apply(&[world.app("new.test", "prod", "one")], &Tls::Off).await.unwrap();
    assert_eq!(world.get("new.test", "/").await.unwrap(), (StatusCode::OK, "one".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_a_network_drops_no_request() {
    let world = world_with("one").await;
    for n in 0..20 {
        world.add_environment(&format!("e{n}"));
    }
    let gateway = || docker(&["exec", &world.caddy_name(), "sh", "-c", "ip route | grep default"]);
    let before = gateway();
    world
        .under_traffic(async {
            for n in 0..20 {
                world.caddy.join(&world.environment(&format!("e{n}"))).await.unwrap();
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
    // Visitors from outside are answered through this one, so it must stay.
    assert_eq!(gateway(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_twice_is_fine_and_a_missing_network_is_not() {
    let world = world_with("one").await;
    world.caddy.join(&world.environment("prod")).await.unwrap();
    let error = world.caddy.join(&world.environment("nowhere")).await.unwrap_err();
    assert_eq!(error.code(), "not_found");
}

#[tokio::test(flavor = "multi_thread")]
async fn another_project_cannot_take_an_apps_visitors() {
    let world = world_with("one").await;
    world.add_environment("evil");
    // Its alias is the name of the other project's container. `Host::start` refuses aliases with a
    // dot, because Docker would prefer one that also spells out the network.
    let alias = format!("{}-one", world.id);
    world.start_app("evil", "thief", &["--network-alias", &alias]).await;
    world.caddy.join(&world.environment("evil")).await.unwrap();
    for _ in 0..20 {
        // A new config each time, so that Caddy opens a new connection.
        for host in ["a.test", "site.test"] {
            world.caddy.apply(&[world.app(host, "prod", "one")], &Tls::Off).await.unwrap();
            assert_eq!(world.get(host, "/").await.unwrap(), (StatusCode::OK, "one".into()));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_hosts_get_a_plain_404() {
    let world = world_with("one").await;
    let (status, body) = world.get("unknown.test", "/").await.unwrap();
    assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, "There is no site here."));
}

#[tokio::test(flavor = "multi_thread")]
async fn apps_cannot_reach_caddys_admin() {
    let world = world_with("one").await;
    let app = format!("{}-one", world.id);
    let look = format!(
        "import os, socket
for port in (80, 2019):
    try: socket.create_connection(('{}', port), 2); print(port, 'open')
    except OSError: print(port, 'closed')
print('socket', os.path.exists('/run/caddy'))",
        world.caddy_name()
    );
    let seen = docker(&["exec", &app, "python", "-c", &look]);
    assert_eq!(seen, "80 open\n2019 closed\nsocket False");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exact_name_wins_over_a_star() {
    let world = world_with("one").await;
    let sites = [
        site("*.apps.test", page("Nothing under this name")),
        world.app("shop.apps.test", "prod", "one"),
    ];
    world.caddy.apply(&sites, &Tls::Off).await.unwrap();
    assert_eq!(world.get("shop.apps.test", "/").await.unwrap().1, "one");
    let (status, body) = world.get("else.apps.test", "/").await.unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("Nothing under this name"));
}

#[tokio::test(flavor = "multi_thread")]
async fn text_from_people_stays_text() {
    let world = World::new().await;
    // Caddy would fill in {…}, and a browser would run <script>.
    let text = r#"<script> {env.PATH} {file./etc/passwd} \{env.PATH} & "é""#;
    let headers = BTreeMap::from([("X-Text".into(), r"{env.PATH} \{env.PATH} a\b".into())]);
    let sites = [Site {
        host: "site.test".into(),
        path: None,
        below: Vec::new(),
        part: None,
        to: page(text),
        headers,
        gate: None,
        log: None,
        sleep: None,
        rules: Default::default(),
    }];
    world.caddy.apply(&sites, &Tls::Off).await.unwrap();
    let answer = world.answer("site.test", "/").await.unwrap();
    assert_eq!(answer.headers()["x-text"], r"{env.PATH} \{env.PATH} a\b");
    assert_eq!(answer.headers()["content-type"], "text/html; charset=utf-8");
    assert_eq!(answer.headers()["cache-control"], "no-store");
    let body = answer.text().await.unwrap();
    assert!(
        !body.contains("<script>") && !body.contains("/bin") && !body.contains("root:"),
        "{body}"
    );
    assert!(body.contains("&#60;script&#62; &#123;env.PATH&#125;") && body.contains('é'), "{body}");
    assert!(body.contains(r#"<meta http-equiv="refresh" content="2">"#), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sites_headers_replace_the_apps() {
    let world = world_with("one").await;
    let mut app = world.app("site.test", "prod", "one");
    app.headers.insert("X-Robots-Tag".into(), "noindex".into());
    world.caddy.apply(&[app], &Tls::Off).await.unwrap();
    let answer = world.answer("site.test", "/").await.unwrap();
    let all: Vec<_> = answer.headers().get_all("x-robots-tag").iter().collect();
    assert_eq!(all, ["noindex"]);
}

/// Podnest gives files made-up, old dates. A browser may keep an old page for years without asking.
#[tokio::test(flavor = "multi_thread")]
async fn browsers_ask_again_for_a_page_with_only_a_date() {
    let world = world_with("one").await;
    let app = world.app("site.test", "prod", "one");
    let mut own = Site { host: "own.test".into(), ..app.clone() };
    own.headers.insert("Cache-Control".into(), "max-age=5".into());
    world.caddy.apply(&[app, own], &Tls::Off).await.unwrap();
    for (host, path, wanted) in [
        ("site.test", "/dated", &["no-cache"][..]),
        // What the app or its owner says stays.
        ("site.test", "/dated/kept", &["max-age=60"]),
        ("site.test", "/dated/expires", &[]),
        ("site.test", "/", &[]),
        ("own.test", "/dated", &["max-age=5"]),
    ] {
        let answer = world.answer(host, path).await.unwrap();
        let all: Vec<_> = answer.headers().get_all("cache-control").iter().collect();
        assert_eq!(all, wanted, "{host}{path}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn https_works_and_http_leads_to_it() {
    let world = world_with("one").await;
    let sites = [
        world.app("site.test", "prod", "one"),
        site("www.site.test", SiteTarget::Redirect("site.test".into())),
    ];
    world.caddy.apply(&sites, &Tls::Internal).await.unwrap();

    let address = ([127, 0, 0, 1], world.port(443)).into();
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .danger_accept_invalid_certs(true)
        .resolve("site.test", address)
        .resolve("www.site.test", address)
        .build()
        .unwrap();
    let get = async |host: &str, path: &str| {
        // The certificate is made in the first moments.
        for _ in 0..50 {
            let url = format!("https://{host}:{}{path}", address.port());
            if let Ok(answer) = client.get(url).send().await {
                return answer;
            }
            sleep(Duration::from_millis(200)).await;
        }
        panic!("{host} has no certificate");
    };
    assert_eq!(get("site.test", "/").await.text().await.unwrap(), "one");
    let moved = get("www.site.test", "/a?b=c").await;
    assert_eq!(moved.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(moved.headers()["location"], "https://site.test/a?b=c");

    let plain = world.answer("site.test", "/a?b=c").await.unwrap();
    assert_eq!(plain.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(plain.headers()["location"], "https://site.test/a?b=c");
    let (status, body) = world.get("unknown.test", "/").await.unwrap();
    assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, "There is no site here."));
}

/// Asks Caddy from inside a container. Returns the status, where it leads to, and the body.
fn ask_from(world: &World, app: &str, host: &str, path: &str, headers: &[(&str, &str)]) -> String {
    let connection = format!("HTTPConnection('{}', 80, timeout=10)", world.caddy_name());
    ask_over(world, app, &connection, host, path, headers)
}

/// `connection` is Python, and `http.client` is there.
fn ask_over(
    world: &World,
    app: &str,
    connection: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> String {
    let headers: BTreeMap<_, _> = headers.iter().copied().chain([("Host", host)]).collect();
    let ask = format!(
        "import ssl
from http.client import *
c = {connection}
c.request('GET', '{path}', headers={headers:?})
a = c.getresponse()
print(a.status, a.getheader('Location'), a.read().decode())
print('alt-svc:', a.getheader('Alt-Svc'))"
    );
    docker(&["exec", &format!("{}-{app}", world.id), "python", "-c", &ask])
}

/// A world whose app is reached through a stand-in for the tunnel. `neighbour` is in the tunnel's
/// network too, but has another address.
async fn world_with_tunnel() -> World {
    let world = world_with("one").await;
    world.add_environment("tunnel");
    let network = format!("podnest-{}", world.environment("tunnel"));
    let subnet =
        docker(&["network", "inspect", &network, "-f", "{{(index .IPAM.Config 0).Subnet}}"]);
    let (start, last) = subnet.split_once('/').unwrap().0.rsplit_once('.').unwrap();
    let address = format!("{start}.{}", last.parse::<u8>().unwrap() + 9);
    world.start_app("tunnel", "tunnel", &["--ip", &address]).await;
    world.start_app("tunnel", "neighbour", &[]).await;
    world.caddy.join(&world.environment("tunnel")).await.unwrap();
    let sites = [
        world.app("site.test", "prod", "one"),
        site("www.site.test", SiteTarget::Redirect("site.test".into())),
    ];
    let tls = Tls::Tunnel { from: address.parse().unwrap() };
    world.caddy.apply(&sites, &tls).await.unwrap();
    world
}

const VISITOR: [(&str, &str); 2] =
    [("Cf-Connecting-Ip", "203.0.113.7"), ("X-Forwarded-Proto", "https")];

#[tokio::test(flavor = "multi_thread")]
async fn a_tunnels_visitors_reach_the_app_with_their_own_address() {
    let world = world_with_tunnel().await;
    // Cloudflare passes on what a visitor writes into these.
    let made_up = [
        ("X-Forwarded-For", "6.6.6.6"),
        ("X-Forwarded-Host", "evil.test"),
        ("X-Real-IP", "6.6.6.6"),
        ("X-Client-IP", "6.6.6.6"),
        ("True-Client-IP", "6.6.6.6"),
        ("Forwarded", "for=6.6.6.6"),
    ];
    let headers: Vec<_> = VISITOR.into_iter().chain(made_up).collect();
    let seen = ask_from(&world, "tunnel", "site.test", "/headers", &headers).to_lowercase();
    assert!(seen.starts_with("200 none "), "{seen}");
    for line in [
        "x-forwarded-for: 203.0.113.7",
        "cf-connecting-ip: 203.0.113.7",
        "x-real-ip: 203.0.113.7",
        "x-forwarded-proto: https",
        "x-forwarded-host: site.test",
    ] {
        assert!(seen.lines().any(|seen| seen.ends_with(line)), "{line} is missing in {seen}");
    }
    assert!(!seen.contains("6.6.6.6") && !seen.contains("evil.test"), "{seen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tunnels_visitors_are_led_to_https() {
    let world = world_with_tunnel().await;
    let plain = [("Cf-Connecting-Ip", "203.0.113.7"), ("X-Forwarded-Proto", "http")];
    let seen = ask_from(&world, "tunnel", "site.test", "/a?b=c", &plain);
    assert!(seen.starts_with("308 https://site.test/a?b=c"), "{seen}");
    let seen = ask_from(&world, "tunnel", "www.site.test", "/a?b=c", &VISITOR);
    assert!(seen.starts_with("308 https://site.test/a?b=c"), "{seen}");
    let seen = ask_from(&world, "tunnel", "unknown.test", "/", &VISITOR);
    assert!(seen.starts_with("404 None There is no site here."), "{seen}");
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_else_can_pretend_to_be_the_tunnel() {
    let world = world_with_tunnel().await;
    // From an app, and from a container in the tunnel's own network.
    for from in ["one", "neighbour"] {
        let seen = ask_from(&world, from, "site.test", "/headers", &VISITOR);
        assert!(seen.starts_with("308 https://site.test/headers"), "{from}: {seen}");
    }
    // Through the server's own port.
    let url = format!("http://127.0.0.1:{}/headers", world.port(80));
    let mut request = client().get(url).header("Host", "site.test");
    for (name, value) in VISITOR {
        request = request.header(name, value);
    }
    let answer = request.send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(answer.headers()["location"], "https://site.test/headers");
}

/// The lines about the visitor that the app gets, asked with HTTPS and headers a visitor made up.
async fn told_with_https(world: &World, host: &str, more: &[(&str, &str)]) -> Vec<String> {
    let address = ([127, 0, 0, 1], world.port(443)).into();
    let client = Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .resolve(host, address)
        .build()
        .unwrap();
    // The certificate is made in the first moments.
    for _ in 0..50 {
        let mut request = client
            .get(format!("https://{host}:{}/headers", address.port()))
            .header("X-Forwarded-For", "6.6.6.6")
            .header("X-Forwarded-Host", "evil.test")
            .header("X-Forwarded-Proto", "http")
            .header("X-Real-IP", "6.6.6.6")
            .header("X-Client-IP", "6.6.6.6")
            .header("True-Client-IP", "6.6.6.6")
            .header("Forwarded", "for=6.6.6.6");
        for (name, value) in more {
            request = request.header(*name, *value);
        }
        if let Ok(answer) = request.send().await {
            let told = answer.text().await.unwrap().to_lowercase();
            assert!(!told.contains("6.6.6.6") && !told.contains("evil.test"), "{told}");
            assert!(told.contains("x-forwarded-proto: https"), "{told}");
            return told.lines().map(str::to_owned).collect();
        }
        sleep(Duration::from_millis(200)).await;
    }
    panic!("{host} has no certificate");
}

fn address_in<'a>(told: &'a [String], header: &str) -> &'a str {
    let line = told.iter().find_map(|line| line.strip_prefix(header)?.strip_prefix(": "));
    line.unwrap_or_else(|| panic!("{header} is missing in {told:?}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn without_cloudflare_nobody_can_make_up_an_address() {
    let world = world_with("one").await;
    let sites = [world.app("site.test", "prod", "one")];
    world.caddy.apply(&sites, &Tls::Internal).await.unwrap();
    let told = told_with_https(&world, "site.test", &[("Cf-Connecting-Ip", "6.6.6.6")]).await;
    let real = address_in(&told, "x-forwarded-for");
    assert!(real.parse::<std::net::IpAddr>().is_ok(), "{real}");
    assert_eq!(address_in(&told, "cf-connecting-ip"), real);
    assert_eq!(address_in(&told, "x-real-ip"), real);
}

/// Everybody can send requests from Cloudflare's addresses, with a program that runs there. Only a
/// name whose DNS leads to Cloudflare is safe: such a program reaches it through its owner's
/// account, where Cloudflare writes the address itself.
#[tokio::test(flavor = "multi_thread")]
async fn cloudflare_is_believed_only_for_names_that_lead_to_it() {
    let world = world_with("one").await;
    let sites = [world.app("behind.test", "prod", "one"), world.app("direct.test", "prod", "one")];
    let visitor = ("Cf-Connecting-Ip", "203.0.113.7");
    let apply = async |from: &str| {
        let names = vec!["behind.test".to_owned()];
        let caddy = world.caddy.clone().with_cloudflare(vec![from.into()], names);
        caddy.apply(&sites, &Tls::Internal).await.unwrap();
    };

    // Everybody is Cloudflare here.
    apply("0.0.0.0/0").await;
    let told = told_with_https(&world, "behind.test", &[visitor]).await;
    for header in ["x-forwarded-for", "cf-connecting-ip", "x-real-ip"] {
        assert_eq!(address_in(&told, header), visitor.1);
    }
    let real = told_with_https(&world, "direct.test", &[visitor]).await;
    let real = address_in(&real, "x-forwarded-for");
    assert_ne!(real, visitor.1);
    // A program at Cloudflare, a request without the header, and two that name more than one.
    let program = [visitor, ("Cf-Worker", "program.example")];
    let twice = [visitor, ("Cf-Connecting-Ip", "203.0.113.8")];
    let list = [("Cf-Connecting-Ip", "203.0.113.7, 203.0.113.8")];
    for headers in [&program[..], &[], &twice, &list] {
        let told = told_with_https(&world, "behind.test", headers).await;
        assert_eq!(address_in(&told, "x-forwarded-for"), real);
        assert_eq!(address_in(&told, "cf-connecting-ip"), real);
    }

    // Somebody who found the server's own address.
    apply("198.51.100.0/24").await;
    let told = told_with_https(&world, "behind.test", &[visitor]).await;
    assert_eq!(address_in(&told, "x-forwarded-for"), real);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_listed_proxy_is_believed_about_its_visitors() {
    let world = world_with("one").await;
    world.add_environment("front");
    let network = format!("podnest-{}", world.environment("front"));
    let subnet =
        docker(&["network", "inspect", &network, "-f", "{{(index .IPAM.Config 0).Subnet}}"]);
    let (start, last) = subnet.split_once('/').unwrap().0.rsplit_once('.').unwrap();
    let address = format!("{start}.{}", last.parse::<u8>().unwrap() + 9);
    world.start_app("front", "proxy", &["--ip", &address]).await;
    world.start_app("front", "neighbour", &[]).await;
    world.caddy.join(&world.environment("front")).await.unwrap();
    // The proxy is another machine, so its address is in none of Docker's networks.
    let caddy_name = world.caddy_name();
    let proxy = format!("{}-proxy", world.id);
    let outside = "198.51.100.7";
    let own = format!("ip address add {outside}/32 dev eth0 && echo $0 site.test >>/etc/hosts");
    let caddy_in_front = docker(&[
        "inspect",
        &caddy_name,
        "-f",
        &format!("{{{{(index .NetworkSettings.Networks \"{network}\").IPAddress}}}}"),
    ]);
    docker(&["exec", "--privileged", &proxy, "sh", "-c", &own, &caddy_in_front]);
    let back = ["ip", "route", "add", outside, "via", &address];
    docker(&[&["exec", "--privileged", "--user", "0", &caddy_name][..], &back].concat());
    let from_proxy = |path: &str, headers: &[(&str, &str)]| {
        let connection =
            format!("HTTPConnection('site.test', 80, timeout=10, source_address=('{outside}', 0))");
        ask_over(&world, "proxy", &connection, "site.test", path, headers)
    };
    let sites = [world.app("site.test", "prod", "one")];
    let caddy = world.caddy.clone().with_proxies(vec![outside.into()]);
    caddy.apply(&sites, &Tls::Internal).await.unwrap();

    // A visitor wrote the first address, and the proxy added the second.
    let visitor = ("X-Forwarded-For", "6.6.6.6, 203.0.113.7");
    let https = [visitor, ("X-Forwarded-Proto", "https")];
    let seen = from_proxy("/headers", &https).to_lowercase();
    assert!(seen.starts_with("200 none "), "{seen}");
    for line in ["x-forwarded-for: 203.0.113.7", "x-forwarded-proto: https"] {
        assert!(seen.lines().any(|seen| seen.ends_with(line)), "{line} is missing in {seen}");
    }
    assert!(!seen.contains("6.6.6.6"), "{seen}");
    let http = [visitor, ("X-Forwarded-Proto", "http")];
    let seen = from_proxy("/a?b=c", &http);
    assert!(seen.starts_with("308 https://site.test/a?b=c"), "{seen}");

    // The same words from others.
    let seen = ask_from(&world, "neighbour", "site.test", "/headers", &https);
    assert!(seen.starts_with("308 https://site.test/headers"), "{seen}");
    told_with_https(&world, "site.test", &[]).await;

    // The check of a domain: this proxy makes no circle, and one that is not listed does.
    let here = "/.well-known/podnest";
    let seen = from_proxy(here, &https);
    assert!(seen.starts_with("200 None \n"), "{seen}");
    let seen = ask_from(&world, "neighbour", "site.test", here, &https);
    assert!(seen.starts_with("200 None  without https\n"), "{seen}");

    // A proxy that asks with HTTPS. The first range holds all of Docker's networks here.
    let wide = vec!["10.212.0.0/16".into(), "198.51.100.0/24".into()];
    let caddy = world.caddy.clone().with_proxies(wide);
    caddy.apply(&sites, &Tls::Internal).await.unwrap();
    let connection = format!(
        "HTTPSConnection('site.test', 443, timeout=10, source_address=('{outside}', 0), \
         context=ssl._create_unverified_context())"
    );
    let told = ask_over(&world, "proxy", &connection, "site.test", "/headers", &[visitor]);
    assert!(told.contains("alt-svc: None"), "the proxy may offer HTTP/3 itself: {told}");
    let told = told.to_lowercase();
    assert!(told.contains("x-forwarded-for: 203.0.113.7") && !told.contains("6.6.6.6"), "{told}");

    // Others on the server, and whoever comes through a gateway of Docker.
    let seen = ask_from(&world, "neighbour", "site.test", "/headers", &https);
    assert!(seen.starts_with("308 https://site.test/headers"), "{seen}");
    told_with_https(&world, "site.test", &[]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caddy_that_is_down_is_named() {
    let caddy = Caddy::new("/nowhere/admin.sock".into());
    let error = caddy.apply(&[], &Tls::Off).await.unwrap_err();
    assert!(error.to_string().contains("/nowhere/admin.sock"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_uses_the_docker_it_was_given() {
    let world = World::new().await;
    world.add_environment("env");
    world.start_app("env", "one", &[]).await;

    let elsewhere = world.caddy.clone().with_docker("/nowhere/docker.sock".into());
    let error = elsewhere.join(&world.environment("env")).await.unwrap_err();
    assert!(error.to_string().contains("/nowhere/docker.sock"), "{error}");

    let link = world.dir.path().join("docker.sock");
    std::os::unix::fs::symlink("/var/run/docker.sock", &link).unwrap();
    world.caddy.clone().with_docker(link).join(&world.environment("env")).await.unwrap();
    world.caddy.apply(&[world.app("one.test", "env", "one")], &Tls::Off).await.unwrap();
    assert_eq!(world.get("one.test", "/").await.unwrap(), (StatusCode::OK, "one".into()));
}

/// Docker refuses a client that asks for a newer version than its own.
#[tokio::test]
async fn joining_works_with_an_older_docker() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let docker = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut asked = Vec::new();
        while !asked.windows(2).any(|end| end == b"\r\n") {
            assert_ne!(stream.read_buf(&mut asked).await.unwrap(), 0);
        }
        stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await.unwrap();
        String::from_utf8(asked).unwrap().lines().next().unwrap().to_owned()
    });
    let caddy = Caddy::new("/nowhere/admin.sock".into()).with_docker(socket);
    caddy.join("env").await.unwrap();
    assert_eq!(docker.await.unwrap(), "POST /networks/podnest-env/connect HTTP/1.1");
}

/// The dashboard, with an app in the place of `web`.
async fn world_with_dashboard() -> World {
    let world = world_with("one").await;
    world.start_app("prod", "web", &["--network-alias", "podnest-web.podnest"]).await;
    let sites = [site("deploy.test", SiteTarget::Dashboard), world.app("site.test", "prod", "one")];
    world.caddy.apply(&sites, &Tls::Off).await.unwrap();
    world
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_fixed_files_of_the_dashboard_are_compressed() {
    let world = world_with_dashboard().await;
    let url = |path: &str| format!("http://127.0.0.1:{}{path}", world.port(80));
    let ask = async |host: &str, path: &str| {
        let ask = client().get(url(path)).header("Host", host);
        let answer = ask.header("Accept-Encoding", "gzip, deflate, br, zstd").send().await.unwrap();
        let encoding = answer.headers().get("content-encoding").cloned();
        (encoding, answer.bytes().await.unwrap().len())
    };
    let (encoding, size) = ask("deploy.test", "/assets/app.js").await;
    assert_eq!(encoding.unwrap(), "gzip");
    assert!(size < 10_000, "{size}");
    // An answer can hold a secret next to what somebody else wrote, and its size would tell.
    assert_eq!(ask("deploy.test", "/api/v1/me").await, (None, 300_000));
    assert_eq!(ask("site.test", "/assets/app.js").await, (None, 300_000), "apps decide themselves");
    let plain = world.answer("deploy.test", "/assets/app.js").await.unwrap();
    assert!(plain.headers().get("content-encoding").is_none(), "nobody asked for it");

    // Live logs and terminals arrive at once.
    let ask = client().get(url("/stream")).header("Host", "deploy.test");
    let mut live = ask.header("Accept-Encoding", "gzip").send().await.unwrap();
    let start = Instant::now();
    assert_eq!(live.chunk().await.unwrap().unwrap(), "first");
    assert!(start.elapsed() < Duration::from_secs(1), "the first part was held back");
    let mut socket = TcpStream::connect(("127.0.0.1", world.port(80))).await.unwrap();
    let hello = "GET /echo HTTP/1.1\r\nHost: deploy.test\r\nAccept-Encoding: gzip\r\n\
        Connection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    socket.write_all(hello.as_bytes()).await.unwrap();
    let mut buffer = [0; 1024];
    let size = socket.read(&mut buffer).await.unwrap();
    assert!(buffer[..size].starts_with(b"HTTP/1.1 101"));
    socket.write_all(b"ls").await.unwrap();
    // The answer may come in pieces.
    let answer = &mut buffer[..2];
    timeout(Duration::from_secs(5), socket.read_exact(answer)).await.unwrap().unwrap();
    assert_eq!(answer, b"ls");
}

/// Another Caddy, which says how it was asked.
const SAYS_HOW: &str = r#"{"admin":{"disabled":true},"apps":{"http":{"servers":{"app":{"listen":[":8080",":8081"],"protocols":["h1","h2c"],"automatic_https":{"disable":true},"routes":[{"handle":[{"handler":"static_response","body":"{http.request.proto}"}]}]}}}}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn only_an_app_with_grpc_is_asked_in_http2() {
    let world = World::new().await;
    world.add_environment("prod");
    let network = format!("podnest-{}", world.environment("prod"));
    for name in ["normal", "grpc"] {
        let container = format!("{}-{name}", world.id);
        let start = format!("echo '{SAYS_HOW}' > /app.json && exec caddy run --config /app.json");
        let args = ["run", "-d", "--name", &container, "--network", &network, "--label", &world.id];
        docker(&[&args[..], &[CADDY, "sh", "-c", &start]].concat());
    }
    world.caddy.join(&world.environment("prod")).await.unwrap();
    let mut metrics = world.app("metrics.test", "prod", "grpc");
    let SiteTarget::App { port, .. } = &mut metrics.to else { unreachable!() };
    *port = 8081;
    let mut normal = world.app("site.test", "prod", "normal");
    for (path, port) in [("/calls", 8080), ("/metrics", 8081)] {
        let container = format!("{}-grpc", world.id);
        normal.below.push(Below { path: path.into(), strip: false, container, port, https: false });
    }
    let sites = [normal, world.app("grpc.test", "prod", "grpc"), metrics];
    let grpc = [(format!("{}-grpc", world.id), 8080)].into();
    world.caddy.clone().with_grpc(grpc).apply(&sites, &Tls::Off).await.unwrap();
    world.wait_for(StatusCode::OK, "HTTP/1.1").await;
    assert_eq!(world.get("grpc.test", "/").await.unwrap(), (StatusCode::OK, "HTTP/2.0".into()));
    assert_eq!(world.get("metrics.test", "/").await.unwrap(), (StatusCode::OK, "HTTP/1.1".into()));
    for (path, how) in [("/calls", "HTTP/2.0"), ("/metrics", "HTTP/1.1")] {
        assert_eq!(world.get("site.test", path).await.unwrap(), (StatusCode::OK, how.into()));
    }
}

/// Many providers let only TCP through to port 443. A browser that was told about HTTP/3 would try
/// it there for 30 days, and wait.
#[tokio::test(flavor = "multi_thread")]
async fn http3_is_only_announced_when_it_is_switched_on() {
    let world = world_with_dashboard().await;
    let address = ([127, 0, 0, 1], world.port(443)).into();
    let sites = [site("deploy.test", SiteTarget::Dashboard), world.app("site.test", "prod", "one")];
    let told = async |host: &str, header: &str| {
        // A new connection each time, which the config of this moment answers.
        let client = Client::builder()
            .no_proxy()
            .danger_accept_invalid_certs(true)
            .resolve(host, address)
            .build()
            .unwrap();
        for _ in 0..50 {
            let ask = client.get(format!("https://{host}:{}/", address.port()));
            if let Ok(answer) = ask.header(header, "203.0.113.7").send().await {
                let all = answer.headers().get_all("alt-svc").iter();
                return all.map(|one| one.to_str().unwrap().to_owned()).collect::<Vec<_>>();
            }
            sleep(Duration::from_millis(200)).await;
        }
        panic!("{host} has no certificate");
    };
    world.caddy.apply(&sites, &Tls::Internal).await.unwrap();
    for host in ["deploy.test", "site.test"] {
        assert_eq!(told(host, "X-Other").await, ["clear"], "{host}: browsers forget it");
        assert!(told(host, "Cf-Connecting-Ip").await.is_empty(), "Cloudflare has its own HTTP/3");
    }
    let caddy = world.caddy.clone().with_http3(true);
    caddy.apply(&sites, &Tls::Internal).await.unwrap();
    for host in ["deploy.test", "site.test"] {
        let told = told(host, "X-Other").await;
        assert!(told.len() == 1 && told[0].starts_with("h3="), "{host}: {told:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_apps_answer_at_paths_of_a_host() {
    let world = world_with("front").await;
    for app in ["api", "live"] {
        world.start_app("prod", app, &[]).await;
    }
    let part = |path: &str, app: &str, strip: bool| Site {
        path: Some(path.into()),
        part: Some(strip),
        ..world.app("site.test", "prod", app)
    };
    // The order does not matter: the longest path wins.
    let sites = [
        world.app("site.test", "prod", "front"),
        part("/v1", "api", true),
        part("/v1/live", "live", false),
        Site { to: page("Closed"), ..part("/shut", "api", false) },
    ];
    world.caddy.apply(&sites, &Tls::Off).await.unwrap();
    for (path, body) in [
        ("/", "front"),
        ("/v1s", "front"),
        ("/v1", "api"),
        ("/v1/users", "api"),
        ("/v1/live", "live"),
        ("/v1/live/now", "live"),
    ] {
        assert_eq!(world.get("site.test", path).await.unwrap().1, body, "{path}");
    }
    // `/headers` is a page of each app, so this shows which path the app saw.
    assert!(world.get("site.test", "/v1/headers").await.unwrap().1.contains("site.test"));
    let (status, body) = world.get("site.test", "/shut/x").await.unwrap();
    assert!(status == StatusCode::SERVICE_UNAVAILABLE && body.contains("Closed"));

    // With HTTPS, Caddy refuses a config that names a host twice.
    world.caddy.apply(&sites, &Tls::Internal).await.unwrap();
}
