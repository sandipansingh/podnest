//! The request log with a real Caddy and a real app. It needs Docker.

mod world;

use std::{
    process::Command,
    time::{Duration, Instant},
};

use podnest_actions::areas::{request_logs::SetRequestLogs, site_rules::ChangeSiteRules};
use podnest_db::{
    entities::{request_logs, visitor_counts},
    sea_orm::{EntityTrait, QueryOrder},
};
use tokio::time::sleep;
use world::{World, docker, run};

const BROWSER: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
const TOKEN: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a0";

/// Like a browser that opens a page, with everything that must not be written down.
async fn open(world: &World, host: &str, path: &str) -> u16 {
    let address = world.caddy_at(443);
    let client = reqwest::Client::builder()
        .no_proxy()
        .resolve(host, address)
        .danger_accept_invalid_certs(true)
        .user_agent(BROWSER)
        .build()
        .unwrap();
    let request = client
        .get(format!("https://{host}:{}{path}", address.port()))
        .header("Accept", "text/html")
        .header("Sec-Fetch-Dest", "document")
        .header("Referer", "https://www.search.test/?q=private-search")
        .header("Cookie", "session=private-cookie")
        .header("Authorization", "Bearer private-key")
        // Without Cloudflare in between, anybody can say this.
        .header("Cf-Ipcountry", "IN")
        .header("X-Forwarded-For", "203.0.113.77");
    request.send().await.unwrap().status().as_u16()
}

/// Everything that Caddy wrote, its own messages too.
fn written(world: &World) -> String {
    let name = world.caddy();
    let out = Command::new("docker").args(["logs", &name]).output().unwrap();
    String::from_utf8([out.stdout, out.stderr].concat()).unwrap()
}

/// The saved requests as soon as there are so many, oldest first.
async fn saved(world: &World, count: usize) -> Vec<request_logs::Model> {
    let start = Instant::now();
    loop {
        world.work.look().await.unwrap();
        let rows = request_logs::Entity::find()
            .order_by_asc(request_logs::Column::Id)
            .all(world.cx.db.usage())
            .await
            .unwrap();
        if rows.len() >= count {
            assert_eq!(rows.len(), count, "{rows:?}");
            return rows;
        }
        assert!(start.elapsed() < Duration::from_secs(40), "only {rows:?}\n{}", written(world));
        sleep(Duration::from_millis(200)).await;
    }
}

async fn counted(world: &World, kind: &str) -> Vec<(String, i64)> {
    let rows = visitor_counts::Entity::find().all(world.cx.db.usage()).await.unwrap();
    let rows = rows.into_iter().filter(|row| row.kind == kind);
    rows.map(|row| (row.name, row.count)).collect()
}

async fn switch(world: &World, service_id: &str, on: bool) {
    world.act(SetRequestLogs { service_id: service_id.into(), on }).await;
    world.finish().await;
}

#[test]
fn requests_are_logged_only_while_it_is_on_and_without_anything_private() {
    run(async {
        let mut world = World::new().await;
        let (id, deploy_id, other) = {
            let app = world.app("shop").await;
            app.push_text("hello");
            let deploy = app.deploy().await;
            let other = world.app("other").await;
            other.push_text("other");
            other.deploy().await;
            (app.id.clone(), deploy.id, other.id.clone())
        };
        let (shop, private) = ("shop.apps.test", "?token=private-token");
        assert_eq!(open(&world, shop, "/").await, 200);
        assert!(!written(&world).contains("podnest_requests"));

        switch(&world, &id, true).await;
        assert_eq!(open(&world, shop, &format!("/{private}")).await, 200);
        assert_eq!(open(&world, shop, &format!("/reset/{TOKEN}{private}")).await, 404);
        assert_eq!(open(&world, "other.apps.test", "/").await, 200);
        for private in ["/invite/V1StGXR8_Z5jdHi6B-myT", "/unsubscribe/jane%40mail.test"] {
            assert_eq!(open(&world, shop, private).await, 404);
        }
        // Podnest's own check is not a visitor.
        open(&world, shop, "/.well-known/podnest").await;
        let rows = saved(&world, 4).await;
        assert_eq!((&*rows[0].path, rows[0].status), ("/", 200));
        assert_eq!((&*rows[1].path, rows[1].status), ("/reset/*", 404));
        assert_eq!((&*rows[2].path, &*rows[3].path), ("/invite/*", "/unsubscribe/*"));
        for row in &rows {
            assert_eq!((&row.service_id, row.deploy_id.as_ref()), (&id, Some(&deploy_id)));
            assert_eq!((&*row.method, row.country.as_deref()), ("GET", None));
        }
        assert_eq!(counted(&world, "visitors").await, [(String::new(), 1)]);
        assert_eq!(counted(&world, "page").await, [("/".to_owned(), 1)]);
        assert_eq!(counted(&world, "referrer").await, [("search.test".to_owned(), 1)]);

        // An app that is down. Caddy also writes a message of its own about it.
        docker(&["stop", "-t", "0", &deploy_id]);
        assert_eq!(open(&world, shop, &format!("/down{private}")).await, 502);
        assert_eq!(saved(&world, 5).await[4].status, 502);
        assert_eq!(counted(&world, "errors").await, [(String::new(), 1)]);
        let written = written(&world);
        assert!(written.contains("http.log.error"), "{written}");
        for private in ["private-", TOKEN, "203.0.113.77", "V1StGXR8", "mail.test"] {
            assert!(!written.contains(private), "{private} is in {written}");
        }

        for name in ["remote_ip", "client_ip", "client", "neighbor"] {
            for rest in written.split(&format!("\"{name}\":\"172.")).skip(1) {
                assert!(rest.split('"').next().unwrap().ends_with(".0"), "{name}: {rest}");
            }
        }

        // Another engine goes on where this one stopped. It counts nothing twice, and misses
        // nothing that came in between.
        world.work.kill();
        assert_eq!(open(&world, shop, "/between").await, 502);
        world.restart_engine();
        assert_eq!(saved(&world, 6).await[5].path, "/between");

        // The reader also takes an app that is switched on later.
        switch(&world, &other, true).await;
        assert_eq!(open(&world, "other.apps.test", "/late").await, 404);
        assert_eq!(saved(&world, 7).await[6].service_id, other);

        // An address that may not visit cannot fill the log. The next visit shows that this one was
        // not just late.
        let block = async |ips: &[&str]| {
            let ips = ips.iter().map(|ip| (*ip).to_owned()).collect();
            let rules = ChangeSiteRules { block_ips: Some(ips), ..ChangeSiteRules::new(&other) };
            world.act(rules).await;
            world.finish().await;
        };
        let lines = || written(&world).matches("http.log.access.podnest_requests").count();
        let before = lines();
        block(&["0.0.0.0/0"]).await;
        assert_eq!(open(&world, "other.apps.test", "/refused").await, 403);
        block(&[]).await;
        assert_eq!(open(&world, "other.apps.test", "/again").await, 404);
        assert_eq!(saved(&world, 8).await[7].path, "/again");
        assert_eq!(lines(), before + 1);

        switch(&world, &id, false).await;
        switch(&world, &other, false).await;
        open(&world, shop, "/off").await;
        open(&world, "other.apps.test", "/off").await;
        // Longer than it takes to save.
        sleep(Duration::from_secs(7)).await;
        saved(&world, 8).await;
    });
}
