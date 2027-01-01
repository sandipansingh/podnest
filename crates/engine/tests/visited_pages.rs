//! Opening the most visited pages before a new version goes live: real apps, and once also real
//! visitors. It needs Docker.

mod world;

use std::time::{Duration, Instant};

use podnest_actions::areas::{
    request_logs::{DAY_MS, PAGE, SetRequestLogs},
    visited_pages::{SetVisitedPages, most_visited},
};
use podnest_db::{
    entities::{deploys, visitor_counts},
    kinds::DeployState,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use tokio::time::sleep;
use world::{App, World, run};

/// Each page is a small program, so that it can say any status.
async fn push(app: &App<'_>, pages: &[(&str, &str)]) -> deploys::Model {
    let file = format!("{}RUN chmod -R +x /app/www/cgi-bin\n", world::SITE);
    let mut files = vec![
        ("Dockerfile".to_owned(), file),
        ("www/index.html".to_owned(), "shop".to_owned()),
        ("www/cgi-bin/none".to_owned(), "#!/bin/sh\n".to_owned()),
    ];
    for (name, script) in pages {
        files.push((format!("www/cgi-bin/{name}"), format!("#!/bin/sh\n{script}\n")));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(name, text)| (&**name, &**text)).collect();
    app.push(&files);
    app.deploy().await
}

fn says(status: &str) -> String {
    format!("printf 'Status: {status}\\r\\n\\r\\nhello'")
}

async fn switch(app: &App<'_>, world: &World, logs: bool, skip: &[&str]) {
    let service_id = app.id.clone();
    world.act(SetRequestLogs { service_id: service_id.clone(), on: logs }).await;
    let skip = skip.iter().map(|path| (*path).to_owned()).collect();
    world.act(SetVisitedPages { service_id, on: true, skip }).await;
    world.finish().await;
}

async fn views(world: &World, app: &App<'_>, pages: &[(&str, i64)]) {
    let rows = pages.iter().map(|(path, count)| visitor_counts::ActiveModel {
        service_id: Set(app.id.clone()),
        day: Set(world.cx.clock.now_ms().div_euclid(DAY_MS)),
        kind: Set(PAGE.to_owned()),
        name: Set((*path).to_owned()),
        count: Set(*count),
    });
    let rows = visitor_counts::Entity::insert_many(rows);
    rows.exec_without_returning(world.cx.db.usage()).await.unwrap();
}

#[test]
fn a_version_that_loses_a_visited_page_does_not_go_live() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        let works = says("200 OK");
        // Many apps only answer to their own name.
        let strict = format!(
            "if [ \"${{HTTP_HOST%%:*}}\" = shop.apps.test ] && [ -z \"$HTTP_COOKIE\" ]; then {works}; \
             else {}; fi",
            says("500 Wrong host")
        );
        let good = push(&app, &[("prices", &strict), ("about", &works)]).await;
        assert_eq!(good.state, DeployState::Ready, "{:?}", good.reason);
        switch(&app, &world, true, &[]).await;

        // Real visitors, with a query that nobody may see.
        for _ in 0..6 {
            let visit = world.ask("GET", "shop.apps.test", "/cgi-bin/prices?token=private");
            let visit = visit
                .header("Accept", "text/html")
                .header("Sec-Fetch-Dest", "document")
                .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0");
            assert_eq!(visit.send().await.unwrap().status(), 200);
        }
        world.catch_up();
        let start = Instant::now();
        loop {
            world.work.look().await.unwrap();
            let now_ms = world.cx.clock.now_ms();
            let pages = most_visited(&world.cx.db, &app.id, &[], now_ms).await.unwrap();
            if pages.first().is_some_and(|page| page.views == 6) {
                assert_eq!(pages[0].path, "/cgi-bin/prices");
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(40), "only {pages:?}");
            sleep(Duration::from_millis(300)).await;
        }

        let bad = push(&app, &[("about", &works)]).await;
        assert_eq!(bad.state, DeployState::Failed);
        let reason = bad.reason.unwrap();
        assert!(reason.contains("/cgi-bin/prices (status 404)"), "{reason}");
        assert!(!reason.contains("private"), "{reason}");
        assert_eq!(app.live().await.as_ref(), Some(&good.id));
        assert_eq!(app.visit("/cgi-bin/prices").await.0, 200);
        assert_eq!(world::runs(&bad.id), None, "its container is gone");

        let fine = push(&app, &[("prices", &strict)]).await;
        assert_eq!(fine.state, DeployState::Ready, "{:?}", fine.reason);
        assert_eq!(app.live().await.as_ref(), Some(&fine.id));
        let log = world.log(&fine.id).await.join("\n");
        assert!(log.contains("1 of 1 pages work as before"), "{log}");

        // The way back from a version with a page that only it had: to the commit from before.
        let more = push(&app, &[("prices", &strict), ("new", &works)]).await;
        assert_eq!(app.live().await.as_ref(), Some(&more.id), "{:?}", more.reason);
        views(&world, &app, &[("/cgi-bin/new", 9)]).await;
        let back = app.deploy_commit(fine.commit_sha.as_ref().unwrap()).await;
        assert_eq!(app.live().await.as_ref(), Some(&back.id), "{:?}", back.reason);
        let log = world.log(&back.id).await.join("\n");
        assert!(log.contains("this commit was live before"), "{log}");

        // And with a new commit that takes the bad one back: it is refused once, and a person who
        // deploys it again means it.
        let more = push(&app, &[("prices", &strict), ("new", &says("201 Yes"))]).await;
        assert_eq!(app.live().await.as_ref(), Some(&more.id), "{:?}", more.reason);
        let taken_back = push(&app, &[("prices", &strict), ("more", &works)]).await;
        let reason = taken_back.reason.unwrap();
        assert!(reason.contains("/cgi-bin/new (status 404)"), "{reason}");
        assert!(reason.contains("deploy the same version once more"), "{reason}");
        let again = app.deploy().await;
        assert_eq!(app.live().await.as_ref(), Some(&again.id), "{:?}", again.reason);
        let log = world.log(&again.id).await.join("\n");
        assert!(log.contains("somebody deployed the same version again"), "{log}");

        // Taken away on purpose.
        switch(&app, &world, true, &["/cgi-bin/prices"]).await;
        let without = push(&app, &[]).await;
        assert_eq!(app.live().await.as_ref(), Some(&without.id), "{:?}", without.reason);
    });
}

#[test]
fn whatever_else_happens_the_new_version_goes_live() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        let log = async |row: &deploys::Model| {
            assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
            assert_eq!(app.live().await.as_ref(), Some(&row.id));
            world.log(&row.id).await.join("\n")
        };
        let (works, broken) = (says("200 OK"), says("500 Broken"));
        // Off: not a word about it.
        let text = log(&push(&app, &[]).await).await;
        assert!(!text.contains("visited"), "{text}");
        switch(&app, &world, false, &[]).await;
        let text = log(&push(&app, &[]).await).await;
        assert!(text.contains("the request log of this app is off"), "{text}");
        switch(&app, &world, true, &[]).await;
        let pages = [("moves", &*works), ("slow", &works), ("logout", &works), ("bad", &broken)];
        let text = log(&push(&app, &pages).await).await;
        assert!(text.contains("no page had enough visits"), "{text}");

        let all = ["/", "/cgi-bin/moves", "/cgi-bin/slow", "/cgi-bin/logout", "/cgi-bin/bad"];
        views(&world, &app, &all.map(|path| (path, 9))).await;
        let pages = [
            ("moves", "printf 'Status: 302 Found\\r\\nLocation: /cgi-bin/gone\\r\\n\\r\\n'"),
            ("slow", "sleep 9"),
            ("logout", &broken),
            ("bad", &broken),
        ];
        let text = log(&push(&app, &pages).await).await;
        assert!(text.contains("/cgi-bin/moves: it leads to another page now"), "{text}");
        assert!(text.contains("/cgi-bin/slow: it did not answer in time"), "{text}");
        assert!(text.contains("1 of 3 pages work as before"), "{text}");
        assert!(!text.contains("logout"), "{text}");

        // The live version is down, and the repair must not wait for it.
        world::docker(&["stop", "-t", "0", &app.live().await.unwrap()]);
        let text = log(&push(&app, &[]).await).await;
        assert!(text.contains("the live version does not run now"), "{text}");
    }));
}
