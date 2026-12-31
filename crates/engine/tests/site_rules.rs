//! The rules of a site with a real Caddy and a real deploy. They need Docker.

mod world;

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_actions::areas::site_rules::{ChangeSiteRules, Login, MAINTENANCE};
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

/// `/404` answers with the error 404, and everything else with the request it got.
const APP: &str = r#"
import json, os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class App(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def answer(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        got = {name.lower(): value for name, value in self.headers.items()}
        text = json.dumps({"path": self.path, "headers": got}).encode()
        number = self.path.split("?")[0].strip("/")
        self.send_response(int(number) if number.isdigit() else 200)
        self.send_header("Content-Length", str(len(text)))
        self.send_header("X-Frame-Options", "from the app")
        self.send_header("CDN-Cache-Control", "public, max-age=600")
        self.end_headers()
        self.wfile.write(text)
    do_GET = do_POST = answer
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

        a_password_is_needed(&shop).await;
        only_some_addresses_get_in(&shop).await;
        own_headers_are_sent_as_typed(&shop).await;
        people_see_the_own_pages(&shop).await;
        maintenance_hides_the_app(&shop).await;
        an_app_that_is_down_shows_the_own_page(&shop).await;
    });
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
    let caddy = address(&shop.world.caddy_name());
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
    docker(&["stop", "-t", "0", &shop.app.live().await.unwrap()]);
    assert_eq!(shop.open("GET", "/").await, (502, ODD.to_owned()));
    assert_eq!(shop.get(OPEN[0], "/").await.status(), 502);
    // Also when there is a page, but not for this error.
    shop.rules(|rules| rules.pages = Some(one("404", ODD))).await;
    assert_eq!(shop.open("GET", "/").await, (502, String::new()));
}
