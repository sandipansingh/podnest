//! The rules of a site with a real Caddy and a real deploy. They need Docker.

mod world;

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_actions::areas::{
    site_rules::{Bots, ChangeSiteRules, Login, MAINTENANCE, Redirect},
    visitor_access::{Access, Scope, SetVisitorAccess},
};
use podnest_core::Secret;
use podnest_db::{
    entities::domains,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    values::Json,
};
use reqwest::Response;
use serde_json::{Value, json};
use world::{App, World, docker, run};

const DOCKERFILE: &str = "FROM python:3.14-alpine\nCOPY app.py /\nCMD [\"python\", \"/app.py\"]\n";

/// `/as/<type>` answers with a long text of that type, `/slowly/<type>` with four parts that come one
/// by one, and `/socket` says back what it gets after it switched to another protocol.
/// `/gone` closes its port for good, while its container goes on.
/// `/404` answers with the error 404, and everything else with the request it got.
const APP: &str = r#"
import json, os, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class App(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def answer(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        got = {name.lower(): value for name, value in self.headers.items()}
        text = json.dumps({"path": self.path, "headers": got}).encode()
        kind = self.path.split("?")[0].split("/", 2)
        if kind[1] in ("as", "slowly"):
            return self.typed(kind[2], kind[1] == "slowly")
        if kind[1] == "gone":
            os.execvp("sleep", ["sleep", "9999"])
        if kind[1] == "socket":
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.end_headers()
            for _ in range(3):
                self.wfile.write(self.connection.recv(100))
            self.close_connection = True
            return
        number = self.path.split("?")[0].strip("/")
        self.send_response(int(number) if number.isdigit() else 200)
        self.send_header("Content-Length", str(len(text)))
        self.send_header("X-Frame-Options", "from the app")
        self.send_header("CDN-Cache-Control", "public, max-age=600")
        self.end_headers()
        self.wfile.write(text)
    def typed(self, kind, slowly):
        first = int(self.headers.get("Range", "bytes=0-")[6:].split("-")[0])
        body = b"0123456789" * 1000
        self.send_response(206 if first else 200)
        self.send_header("Content-Type", kind + "; charset=utf-8")
        if slowly:
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            for part in range(4):
                self.wfile.write(b"%x\r\n%s\r\n" % (len(body), body))
                self.wfile.flush()
                time.sleep(0.5)
            return self.wfile.write(b"0\r\n\r\n")
        if first:
            self.send_header("Content-Range", f"bytes {first}-{len(body) - 1}/{len(body)}")
        self.send_header("ETag", '"one"')
        self.send_header("Content-Length", str(len(body) - first))
        self.end_headers()
        self.wfile.write(body[first:])
    do_GET = do_POST = do_PUT = answer
ThreadingHTTPServer(("0.0.0.0", int(os.environ["PORT"])), App).serve_forever()
"#;

const PASSWORD: &str = "correct horse {env.PATH}";
/// The address from Podnest, an own domain, and one that leads to another.
const OPEN: [&str; 2] = ["shop.apps.test", "shop.test"];
const REDIRECT: &str = "www.shop.test";
/// Everything here means something to Caddy, or could.
const ODD: &str = r#"<p>{env.PATH} {file./etc/passwd} {{.}} \{x\} \\{http.request.uri} } { \"#;

struct Shop<'a> {
    world: &'a World,
    app: App<'a>,
}

impl Shop<'_> {
    async fn rules(&self, change: impl FnOnce(&mut ChangeSiteRules)) {
        let mut rules = ChangeSiteRules::new(&self.app.id);
        change(&mut rules);
        self.world.act(rules).await;
        self.world.finish().await;
    }

    async fn get(&self, host: &str, path: &str) -> Response {
        self.world.ask("GET", host, path).send().await.unwrap()
    }

    /// Without tidying up the path, as browsers and `reqwest` do. The header of the answer.
    fn untidy(&self, host: &str, path: &str) -> String {
        let port = self.world.caddy_at(443).port();
        let to = format!("{host}:{port}:{}", self.world.caddy_at(443).ip());
        let ask = std::process::Command::new("curl")
            .args(["-sSkI", "--http1.1", "-X", "GET", "--noproxy", host, "--resolve", &to])
            .args(["--request-target", path, &format!("https://{host}:{port}/")])
            .output()
            .unwrap();
        assert!(ask.status.success(), "{ask:?}");
        String::from_utf8(ask.stdout).unwrap().to_lowercase()
    }

    /// As a browser does when a person opens a page.
    async fn open(&self, method: &str, path: &str) -> (u16, String) {
        let ask = self.world.ask(method, OPEN[0], path);
        let accept = "text/html,application/xhtml+xml,*/*;q=0.8";
        let answer = ask.header("accept", accept).send().await.unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    }

    /// The status at every address.
    async fn everywhere(&self) -> [u16; 3] {
        let mut all = [0; 3];
        for (status, host) in all.iter_mut().zip([OPEN[0], OPEN[1], REDIRECT]) {
            *status = self.get(host, "/").await.status().as_u16();
        }
        all
    }
}

fn one(name: &str, value: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(name.to_owned(), value.to_owned())])
}

/// One world for everything, because starting it takes the most time.
#[test]
fn rules_hold_at_every_address() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.push(&[("Dockerfile", DOCKERFILE), ("app.py", APP)]);
        app.domain(OPEN[1]).await;
        app.domain(REDIRECT).await;
        let tx = world.cx.db.begin_write().await.unwrap();
        domains::Entity::update_many()
            .col_expr(domains::Column::RedirectTo, Expr::value(OPEN[1]))
            .filter(domains::Column::Host.eq(REDIRECT))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        app.deploy().await;
        let shop = Shop { world: &world, app };
        assert_eq!(shop.everywhere().await, [200, 200, 308]);

        the_environment_closes_every_address(&shop).await;
        free_addresses_stay_out_of_search_engines(&shop).await;
        a_password_is_needed(&shop).await;
        only_some_addresses_get_in(&shop).await;
        bots_are_kept_out(&shop).await;
        own_headers_are_sent_as_typed(&shop).await;
        people_see_the_own_pages(&shop).await;
        answers_get_smaller_on_their_way(&shop).await;
        paths_lead_elsewhere(&shop).await;
        maintenance_hides_the_app(&shop).await;
        an_app_that_is_down_shows_the_own_page(&shop).await;
    });
}

async fn paths_lead_elsewhere(shop: &Shop<'_>) {
    let to =
        |from: &str, to: &str, permanent| Redirect { from: from.into(), to: to.into(), permanent };
    shop.rules(|rules| {
        rules.redirects = Some(vec![
            to("/old", "/new", false),
            to("/über.uns", "/about?from=old#top", true),
            to("/part", "/other#top", false),
            to("/blog/special", "/special", false),
            to("/blog/*", "https://blog.test/posts/*", true),
            to("/up/*", "/*", false),
            to("/all/*", "/one", false),
            to("/odd", "/{env.PATH}?{file./etc/passwd}={http.request.host}", false),
        ]);
    })
    .await;
    let odd = "/%7Benv.PATH%7D?{file./etc/passwd}={http.request.host}";
    for (path, status, wanted) in [
        ("/old", 307, "/new"),
        ("/old/", 307, "/new"),
        ("/old?a=1&b={env.PATH}", 307, "/new?a=1&b={env.PATH}"),
        ("/%c3%bcber.uns", 308, "/about?from=old#top"),
        ("/%C3%BCber.uns?a=1", 308, "/about?from=old#top"),
        ("/part?a=1", 307, "/other?a=1#top"),
        ("/blog/special", 307, "/special"),
        ("/blog", 308, "https://blog.test/posts/"),
        (
            "/blog/2026/a%20b%2Fc?d=%0d%0aX:1",
            308,
            "https://blog.test/posts/2026/a%20b%2Fc?d=%0d%0aX:1",
        ),
        ("/up/x/y", 307, "/x/y"),
        // A browser would take two slashes for the name of another site.
        ("/up//evil.com/x", 307, "/evil.com/x"),
        ("/up///evil.com", 307, "/evil.com"),
        ("/up/%5Cevil.com", 307, "/%5Cevil.com"),
        ("/all/a/b", 307, "/one"),
        ("/odd", 307, odd),
    ] {
        for host in OPEN {
            let answer = shop.get(host, path).await;
            let location = answer.headers().get("location").map(|to| to.to_str().unwrap());
            assert_eq!((answer.status().as_u16(), location), (status, Some(wanted)), "{path}");
        }
    }
    for path in ["/up/\\evil.com", "/up/\\/evil.com", "/up//\\evil.com", "/up/\t/evil.com"] {
        let answer = shop.untidy(OPEN[0], path);
        let to = answer.lines().find_map(|line| line.strip_prefix("location: "));
        let safe = to.is_none_or(|to| !to[1..].starts_with(['/', '\\', '\t']));
        assert!(safe && !answer.starts_with("http/1.1 200"), "{path:?} {answer}");
    }
    for path in
        ["/older", "/Old", "/new", "/x/old", "/xber.uns", "/%C3%BCberXuns", "/blogs", "/?/old"]
    {
        assert_eq!(shop.get(OPEN[0], path).await.status(), 200, "{path}");
    }
    // A form keeps what a person wrote.
    let sent = shop.world.ask("POST", OPEN[0], "/old").body("a=1").send().await.unwrap();
    assert_eq!(sent.status(), 307);

    // Neither the password nor the maintenance has a way around it.
    let login = Login::new("guest", &Secret::from(PASSWORD)).unwrap();
    shop.rules(|rules| rules.login = Some(Some(login))).await;
    assert_eq!(shop.get(OPEN[0], "/old").await.status(), 401);
    shop.rules(|rules| {
        rules.login = Some(None);
        rules.maintenance = Some(true);
    })
    .await;
    assert_eq!(shop.get(OPEN[0], "/old").await.status(), 503);
    shop.rules(|rules| {
        rules.maintenance = Some(false);
        rules.redirects = Some(vec![]);
    })
    .await;
    assert_eq!(shop.get(OPEN[0], "/old").await.status(), 200);
}

async fn the_environment_closes_every_address(shop: &Shop<'_>) {
    let choose = async |access: Option<Access>| {
        let scope = Scope::Environment(shop.world.environment.clone());
        shop.world.act(SetVisitorAccess { scope, access }).await;
        shop.world.finish().await;
    };
    let login = Login::new("team", &Secret::from(PASSWORD)).unwrap();
    choose(Some(Access::Password { login })).await;
    for host in OPEN {
        assert_eq!(shop.get(host, "/").await.status(), 401, "{host}");
    }
    let inside = shop.world.ask("GET", OPEN[0], "/").basic_auth("team", Some(PASSWORD));
    assert_eq!(inside.send().await.unwrap().status(), 200);
    choose(None).await;
    assert_eq!(shop.get(OPEN[0], "/").await.status(), 200);
}

async fn free_addresses_stay_out_of_search_engines(shop: &Shop<'_>) {
    let robots = async || {
        let mut all = Vec::new();
        for host in OPEN {
            let answer = shop.get(host, "/").await;
            let values = answer.headers().get_all("x-robots-tag").iter();
            all.push(values.map(|value| value.to_str().unwrap()).collect::<Vec<_>>().join(" + "));
        }
        all
    };
    // Never the domain of a person.
    assert_eq!(robots().await, ["noindex", ""]);
    shop.rules(|rules| rules.headers = Some(one("x-robots-tag", "nofollow"))).await;
    assert_eq!(robots().await, ["nofollow", "nofollow"], "what a person set wins");
    shop.rules(|rules| {
        rules.headers = Some(BTreeMap::new());
        rules.searchable = Some(true);
    })
    .await;
    assert_eq!(robots().await, ["", ""]);
    shop.rules(|rules| rules.searchable = Some(false)).await;
    assert_eq!(robots().await, ["noindex", ""]);
}

async fn a_password_is_needed(shop: &Shop<'_>) {
    let login = Login::new("guest", &Secret::from(PASSWORD)).unwrap();
    shop.rules(|rules| rules.login = Some(Some(login))).await;
    assert_eq!(shop.everywhere().await, [401, 401, 401]);
    let asks = shop.get(OPEN[0], "/").await;
    assert!(asks.headers()["www-authenticate"].to_str().unwrap().starts_with("Basic"));

    let with = async |name: &str, password: &str| {
        let ask = shop.world.ask("GET", OPEN[0], "/").basic_auth(name, Some(password));
        ask.send().await.unwrap()
    };
    // Each password is new, because Caddy remembers what it compared.
    let tries = async |name: &str| {
        let start = Instant::now();
        for number in 0..5 {
            let answer = with(name, &format!("wrong {name} {number}")).await;
            assert_eq!(answer.status(), 401);
            assert!(answer.headers().contains_key("www-authenticate"));
        }
        start.elapsed()
    };
    let (right, wrong) = (tries("guest").await, tries("guests").await);
    assert!(wrong < right, "a wrong name took {wrong:?}, and the right one {right:?}");
    assert_eq!(with("admin", PASSWORD).await.status(), 401);
    // The right name after a wrong one does not reach the slow part either.
    let start = Instant::now();
    let basic = |name: &str| format!("Basic {}", BASE64_STANDARD.encode(format!("{name}:x")));
    let both = shop.world.ask("GET", OPEN[0], "/").header("authorization", basic("nobody"));
    let both = both.header("authorization", basic("guest")).send().await.unwrap();
    assert_eq!(both.status(), 401);
    assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
    // The second time, the answer comes from Caddy's memory.
    for _ in 0..2 {
        let answer = with("guest", PASSWORD).await;
        assert_eq!(answer.status(), 200);
        assert_eq!(answer.headers()["cdn-cache-control"], "no-store");
        let got: Value = answer.json().await.unwrap();
        assert_eq!(got["headers"]["authorization"], Value::Null, "the app got the password");
    }
    shop.rules(|rules| rules.login = Some(None)).await;
    assert_eq!(shop.everywhere().await, [200, 200, 308]);
}

/// Asks from inside the app's container, so that Caddy sees the address of a visitor of its own.
const VISITOR: &str = r#"
import http.client, socket, ssl, sys
caddy, host, headers = sys.argv[1], sys.argv[2], dict([sys.argv[3].split("=")])
context = ssl._create_unverified_context()
connection = http.client.HTTPSConnection(host, context=context)
connection.sock = context.wrap_socket(socket.create_connection((caddy, 443)), server_hostname=host)
connection.request("GET", "/", headers=headers)
print(connection.getresponse().status)
"#;

async fn only_some_addresses_get_in(shop: &Shop<'_>) {
    let app = shop.app.live().await.unwrap();
    let network = format!("podnest-{}", shop.world.environment);
    let address = |container: &str| {
        let format = format!("{{{{(index .NetworkSettings.Networks \"{network}\").IPAddress}}}}");
        docker(&["inspect", "-f", &format, container])
    };
    let mine = address(&app);
    let caddy = address(&shop.world.caddy());
    let ask = |host: &str, header: &str| -> u16 {
        docker(&["exec", &app, "python", "-c", VISITOR, &caddy, host, header]).parse().unwrap()
    };
    let everywhere = || [OPEN[0], OPEN[1], REDIRECT].map(|host| ask(host, "a=b"));
    let other = "203.0.113.7".to_owned();
    assert_eq!(everywhere(), [200, 200, 308]);

    shop.rules(|rules| rules.allow_ips = Some(vec![other.clone()])).await;
    assert_eq!(everywhere(), [403, 403, 403]);
    // A visitor cannot claim another address.
    assert_eq!(ask(OPEN[0], &format!("X-Forwarded-For={other}")), 403);

    shop.rules(|rules| rules.allow_ips = Some(vec![other, format!("{mine}/24")])).await;
    assert_eq!(everywhere(), [200, 200, 308]);
    shop.rules(|rules| rules.block_ips = Some(vec![mine])).await;
    assert_eq!(everywhere(), [403, 403, 403], "blocked wins over allowed");

    // Docker brings this test, like a visitor by IPv6, with the address of its gateway. It could
    // be anybody, so not even everybody is enough.
    shop.rules(|rules| {
        rules.allow_ips = Some(vec!["0.0.0.0/0".into(), "::/0".into()]);
        rules.block_ips = Some(vec![]);
    })
    .await;
    assert_eq!((everywhere(), shop.everywhere().await), ([200, 200, 308], [403, 403, 403]));
    shop.rules(|rules| {
        rules.allow_ips = Some(vec![]);
        rules.block_ips = Some(vec!["2001:db8::/32".into()]);
    })
    .await;
    assert_eq!((everywhere(), shop.everywhere().await), ([200, 200, 308], [403, 403, 403]));
    shop.rules(|rules| rules.block_ips = Some(vec![])).await;
    assert_eq!(shop.everywhere().await, [200, 200, 308]);
}

const BROWSER: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
                       Chrome/140.0.0.0 Safari/537.36";

async fn bots_are_kept_out(shop: &Shop<'_>) {
    let ask = async |host: &str, agent: &str, path: &str| {
        let ask = shop.world.ask("GET", host, path).header("user-agent", agent);
        ask.send().await.unwrap().status().as_u16()
    };
    let gpt = "Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko; compatible; GPTBot/1.3; \
               +https://openai.com/gptbot)";
    let tries = [
        "/.env",
        "/api/.env.local",
        "/.git/config",
        "/%2eenv",
        "//.env",
        "/x/../.ENV",
        "/vendor/phpunit/phpunit/src/Util/PHP/eval-stdin.php",
    ];
    assert_eq!(ask(OPEN[0], gpt, "/").await, 200, "it is off by default");
    assert_eq!(ask(OPEN[0], BROWSER, tries[0]).await, 200);

    let set = async |bots: Bots| shop.rules(|rules| rules.bots = Some(bots)).await;
    set(Bots { ai: true, ..Bots::default() }).await;
    for host in [OPEN[0], OPEN[1], REDIRECT] {
        for agent in [gpt, "CCBot/2.0 (https://commoncrawl.org/faq/)", "claudebot"] {
            assert_eq!(ask(host, agent, "/").await, 403, "{host} {agent}");
        }
    }
    // So that it can read what the app has to say to it.
    assert_eq!(ask(OPEN[0], gpt, "/robots.txt").await, 200);
    // Search engines, and those that a person sends.
    for agent in [
        BROWSER,
        "",
        "Mozilla/5.0 (compatible; Googlebot/2.1)",
        "ChatGPT-User/1.0",
        "Claude-User/1.0",
        "curl/8.0",
    ] {
        assert_eq!(ask(OPEN[0], agent, "/").await, 200, "{agent}");
    }
    assert_eq!(ask(OPEN[0], BROWSER, tries[0]).await, 200);

    set(Bots { probes: true, ..Bots::default() }).await;
    assert_eq!(ask(OPEN[0], gpt, "/").await, 200);
    for path in tries {
        let answer = shop.untidy(OPEN[1], path);
        assert!(answer.starts_with("http/1.1 403"), "{path} {answer}");
        assert!(answer.contains("cache-control: no-store"), "{answer}");
    }
    for path in [
        "/",
        "/env",
        "/environment",
        "/a.env",
        "/me/shop/src/main/.env",
        "/wp-login.php",
        "/shop.git/config",
        "/.well-known/security.txt",
    ] {
        assert_eq!(ask(OPEN[0], BROWSER, path).await, 200, "{path}");
    }

    let odd = "Bad.Bot (+{env.PATH}) [1]";
    set(Bots {
        names: vec![odd.into(), "Scraper".into()],
        paths: vec!["/admin".into(), "/wp-login.php".into()],
        ..Bots::default()
    })
    .await;
    for agent in ["Mozilla/5.0 bad.bot (+{env.PATH}) [1]", "my-scraper/2"] {
        assert_eq!(ask(OPEN[0], agent, "/").await, 403, "{agent}");
    }
    assert_eq!(ask(OPEN[0], "BadxBot (+{env.PATH}) [1]", "/").await, 200);
    for path in ["/admin", "/admin/", "/Admin/users?a=1", "//admin", "/x/../admin", "/wp-login.php"]
    {
        let answer = shop.untidy(OPEN[0], path);
        assert!(answer.starts_with("http/1.1 403"), "{path} {answer}");
    }
    for path in ["/administrator", "/x/admin", "/?/admin"] {
        assert_eq!(ask(OPEN[0], BROWSER, path).await, 200, "{path}");
    }

    // Names that are as hard to compare as possible, and none of them is in what the visitor sends.
    let hard =
        |n: usize| format!("{}{}c", if n.is_multiple_of(2) { "a" } else { "b" }, "a".repeat(n));
    set(Bots { names: (2..98).map(hard).collect(), ..Bots::default() }).await;
    for (lines, signs, answer) in [(1, 900, 200), (1, 10_000, 403), (100, 99, 403)] {
        let start = Instant::now();
        let mut ask = shop.world.ask("GET", OPEN[0], "/");
        for _ in 0..lines {
            ask = ask.header("user-agent", "a".repeat(signs));
        }
        assert_eq!(ask.send().await.unwrap().status(), answer, "{lines} {signs}");
        assert!(start.elapsed() < Duration::from_secs(2), "{lines} {signs} {:?}", start.elapsed());
    }
    let real = format!("{BROWSER} {}", "x/1 ".repeat(100));
    assert_eq!(ask(OPEN[0], &real, "/").await, 200);
    set(Bots::default()).await;
    assert_eq!(ask(OPEN[0], gpt, "/admin").await, 200);
}

async fn own_headers_are_sent_as_typed(shop: &Shop<'_>) {
    let odd = r"a {env.PATH} \{x\} {http.request.uri} } \ b";
    let tx = shop.world.cx.db.begin_write().await.unwrap();
    domains::Entity::update_many()
        .col_expr(domains::Column::Headers, Expr::value(Json(json!({ "x-frame-options": "own" }))))
        .filter(domains::Column::Host.eq(OPEN[1]))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut headers = one("X-Odd", odd);
    headers.insert("X-Frame-Options".into(), "DENY".into());
    shop.rules(|rules| rules.headers = Some(headers)).await;
    for (host, frame) in [(OPEN[0], "DENY"), (OPEN[1], "own")] {
        let answer = shop.get(host, "/").await;
        assert_eq!(answer.headers()["x-odd"], odd);
        let all: Vec<_> = answer.headers().get_all("x-frame-options").iter().collect();
        assert_eq!(all, [frame], "{host}");
    }
}

async fn people_see_the_own_pages(shop: &Shop<'_>) {
    let mut pages = one("404", ODD);
    pages.insert("5xx".into(), "all others".into());
    pages.insert("503".into(), "busy".into());
    shop.rules(|rules| rules.pages = Some(pages)).await;
    for (path, page) in [("/404", ODD), ("/500", "all others"), ("/503", "busy")] {
        let status = path[1..].parse().unwrap();
        assert_eq!(shop.open("GET", path).await, (status, page.to_owned()));
        assert_eq!(shop.open("POST", path).await, (status, page.to_owned()));
        // Not a person.
        let answer = shop.get(OPEN[0], path).await;
        assert_eq!(answer.status(), status);
        let got: Value = answer.json().await.unwrap();
        assert_eq!(got["path"], path);
    }
    for path in ["/", "/403"] {
        assert!(shop.open("GET", path).await.1.contains("\"path\""), "{path}");
    }
    assert!(!shop.get(OPEN[0], "/404").await.headers()["x-odd"].is_empty());
}

const LONG: usize = 10_000;

impl Shop<'_> {
    /// As browsers ask, which can all read gzip.
    async fn small(&self, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut ask = self.world.ask("GET", OPEN[0], path).header("accept-encoding", "gzip, br");
        for (name, value) in headers {
            ask = ask.header(*name, *value);
        }
        ask.send().await.unwrap()
    }

    /// Whether the answer to this is smaller than what the app sent.
    async fn is_small(&self, path: &str, headers: &[(&str, &str)]) -> bool {
        let answer = self.small(path, headers).await;
        let small = answer.headers().get("content-encoding").is_some_and(|name| name == "gzip");
        let body = answer.bytes().await.unwrap();
        assert_eq!(small, body.starts_with(&[0x1f, 0x8b]), "{path} {headers:?}");
        if small {
            assert!(body.len() < LONG / 10, "{path}");
            let mut text = String::new();
            std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&*body), &mut text)
                .unwrap();
            assert_eq!(text, "0123456789".repeat(LONG / 10));
        }
        small
    }
}

async fn answers_get_smaller_on_their_way(shop: &Shop<'_>) {
    assert!(!shop.is_small("/as/text/html", &[]).await, "it is off by default");
    shop.rules(|rules| rules.compress = Some(true)).await;
    for kind in [
        "text/html",
        "text/css",
        "text/javascript",
        "application/json",
        "application/problem+json",
        "image/svg+xml",
        "application/wasm",
    ] {
        assert!(shop.is_small(&format!("/as/{kind}"), &[]).await, "{kind}");
    }
    // What is small already, what people save, and live events.
    for kind in [
        "image/png",
        "video/mp4",
        "application/zip",
        "application/octet-stream",
        "text/csv",
        "text/event-stream",
    ] {
        assert!(!shop.is_small(&format!("/as/{kind}"), &[]).await, "{kind}");
    }
    let plain = shop.get(OPEN[0], "/as/text/html").await;
    assert_eq!(plain.headers()["vary"], "Accept-Encoding");
    assert_eq!(plain.content_length(), Some(LONG as u64));

    a_secret_does_not_get_small_for_another_site(shop).await;
    a_part_of_a_file_stays_as_it_is(shop).await;
    live_answers_are_not_held_back(shop).await;
    a_socket_works(shop).await;
    shop.rules(|rules| rules.compress = Some(false)).await;
    assert!(!shop.is_small("/as/text/html", &[]).await);
}

/// Another site can make a browser open a page again and again, and see how long the answer is.
async fn a_secret_does_not_get_small_for_another_site(shop: &Shop<'_>) {
    let html = "/as/text/html";
    let (cookie, basic) = (("cookie", "session=1"), ("authorization", "Bearer 1"));
    for from in ["cross-site", "same-site"] {
        let from = ("sec-fetch-site", from);
        assert!(shop.is_small(html, &[from]).await, "nothing tells who asks");
        assert!(!shop.is_small(html, &[from, cookie]).await);
        assert!(!shop.is_small(html, &[from, basic]).await);
    }
    for from in ["same-origin", "none"] {
        assert!(shop.is_small(html, &[("sec-fetch-site", from), cookie, basic]).await, "{from}");
    }
    // An old browser does not say who asks. Only a program sends a token by itself.
    assert!(!shop.is_small(html, &[cookie]).await);
    assert!(!shop.is_small(html, &[("authorization", "Basic YTpi")]).await);
    assert!(shop.is_small(html, &[basic]).await);
    // Here the password itself opens the page, and the app never sees it.
    let login = Login::new("guest", &Secret::from(PASSWORD)).unwrap();
    shop.rules(|rules| rules.login = Some(Some(login))).await;
    let basic = format!("Basic {}", BASE64_STANDARD.encode(format!("guest:{PASSWORD}")));
    let basic = ("authorization", &*basic);
    assert!(!shop.is_small(html, &[basic, ("sec-fetch-site", "cross-site")]).await);
    assert!(!shop.is_small(html, &[basic]).await);
    assert!(shop.is_small(html, &[basic, ("sec-fetch-site", "same-origin")]).await);
    shop.rules(|rules| rules.login = Some(None)).await;
}

async fn a_part_of_a_file_stays_as_it_is(shop: &Shop<'_>) {
    let part = shop.small("/as/text/html", &[("range", "bytes=9995-")]).await;
    assert_eq!(part.status(), 206);
    assert_eq!(part.headers()["content-range"], "bytes 9995-9999/10000");
    assert_eq!(part.text().await.unwrap(), "56789");
    // The app only knows its own mark, or it would refuse a change by somebody who has the newest.
    let tag = shop.small("/as/text/html", &[]).await.headers()["etag"].clone();
    let tag = tag.to_str().unwrap();
    assert_ne!(tag, "\"one\"");
    for name in ["if-match", "if-none-match", "if-range"] {
        let got: Value = shop.small("/", &[(name, tag)]).await.json().await.unwrap();
        assert_eq!(got["headers"][name], "\"one\"", "{name}");
    }
}

async fn live_answers_are_not_held_back(shop: &Shop<'_>) {
    for kind in ["text/html", "text/event-stream", "application/json"] {
        let start = Instant::now();
        let mut answer = shop.small(&format!("/slowly/{kind}"), &[]).await;
        let mut parts = Vec::new();
        while let Some(part) = answer.chunk().await.unwrap() {
            // The end of a compressed answer has some bytes of its own.
            parts.extend((part.len() > 10).then(|| start.elapsed()));
        }
        // The app takes 2 seconds, with a part every half second.
        assert!(parts[0] < Duration::from_millis(400), "{kind} {parts:?}");
        for wanted in 1..4 {
            let wanted = Duration::from_millis(500 * wanted);
            let near = parts.iter().any(|at| at.abs_diff(wanted) < Duration::from_millis(400));
            assert!(near, "{kind} {parts:?}");
        }
    }
}

const SOCKET: &str = r#"
import socket, ssl, sys
caddy, host = sys.argv[1], sys.argv[2]
context = ssl._create_unverified_context()
line = context.wrap_socket(socket.create_connection((caddy, 443), 5), server_hostname=host)
line.sendall((f"GET /socket HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
    "Accept-Encoding: gzip\r\n\r\n").encode())
said = b""
while b"\r\n\r\n" not in said:
    said += line.recv(1000)
print(said.split(b" ")[1].decode())
for word in (b"one", b"two", b"three"):
    line.sendall(word)
    said = b""
    # Caddy may pass on the first letter alone.
    while len(said) < len(word):
        more = line.recv(100)
        if not more:
            break
        said += more
    print(said.decode())
"#;

async fn a_socket_works(shop: &Shop<'_>) {
    let network = format!("podnest-{}", shop.world.environment);
    let format = format!("{{{{(index .NetworkSettings.Networks \"{network}\").IPAddress}}}}");
    let caddy = docker(&["inspect", "-f", &format, &shop.world.caddy()]);
    let app = shop.app.live().await.unwrap();
    let said = docker(&["exec", &app, "python", "-c", SOCKET, &caddy, OPEN[0]]);
    assert_eq!(said.split_whitespace().collect::<Vec<_>>(), ["101", "one", "two", "three"]);
}

async fn maintenance_hides_the_app(shop: &Shop<'_>) {
    shop.rules(|rules| rules.maintenance = Some(true)).await;
    assert_eq!(shop.everywhere().await, [503, 503, 308]);
    let (status, page) = shop.open("GET", "/").await;
    assert!(status == 503 && page.contains("Maintenance"), "{status} {page}");
    shop.rules(|rules| rules.pages = Some(one(MAINTENANCE, ODD))).await;
    let answer = shop.get(OPEN[1], "/any/path").await;
    assert_eq!(answer.headers()["content-type"], "text/html; charset=utf-8");
    assert_eq!(answer.headers()["cache-control"], "no-store");
    assert_eq!(answer.text().await.unwrap(), ODD);
    shop.rules(|rules| rules.maintenance = Some(false)).await;
    assert_eq!(shop.everywhere().await, [200, 200, 308]);
}

async fn an_app_that_is_down_shows_the_own_page(shop: &Shop<'_>) {
    shop.rules(|rules| rules.pages = Some(one("502", ODD))).await;
    // With its container stopped, the repair that runs every minute would bring it back.
    assert_eq!(shop.get(OPEN[0], "/gone").await.status(), 502);
    assert_eq!(shop.open("GET", "/").await, (502, ODD.to_owned()));
    assert_eq!(shop.get(OPEN[0], "/").await.status(), 502);
    // Also when there is a page, but not for this error.
    shop.rules(|rules| rules.pages = Some(one("404", ODD))).await;
    assert_eq!(shop.open("GET", "/").await, (502, String::new()));
}
