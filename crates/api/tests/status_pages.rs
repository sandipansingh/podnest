//! Public status pages, as a team and as a visitor sees them.

mod common;

use std::time::Duration;

use common::{Reply, Web};
use podnest_actions::testing::Team;
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::uptime_checks,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

const MINUTE: i64 = 60 * 1000;
const DAY: i64 = 24 * 60 * MINUTE;
const NOT_MEASURED: &str = "not_measured";

struct Shop {
    web: Web,
    team: Team,
    owner: String,
    app: String,
    page: String,
}

async fn app(web: &Web, owner: &str, team: &Team, name: &str) -> String {
    let project = web.new_project(owner, team, name).await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new =
        json!({ "environment_id": environments["items"][0]["id"], "name": name, "kind": "app" });
    let made = web.call(owner, "POST /services", new).await.is(200);
    made["id"].as_str().unwrap().to_owned()
}

impl Shop {
    /// A page that is on and shows one app as "Website".
    async fn new(db: Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let app = app(&web, &owner, &team, "secret-codename").await;
        let new = json!({ "team_id": team.id, "name": "My Shop" });
        let made = web.call(&owner, "POST /status-pages", new).await.is(200);
        let page = made["id"].as_str().unwrap().to_owned();
        let shop = Self { web, team, owner, app, page };
        let apps = json!([{ "service_id": shop.app, "name": "Website" }]);
        shop.edit(json!({ "on": true, "apps": apps })).await;
        shop
    }

    async fn edit(&self, edit: Value) {
        self.web
            .call(&self.owner, &format!("PATCH /status-pages/{}", self.page), edit)
            .await
            .is(200);
    }

    async fn visit(&self) -> Reply {
        self.web.call("", &format!("GET /status/{}", self.page), Value::Null).await
    }

    async fn badge(&self) -> Reply {
        self.web.call("", &format!("GET /status/{}/badge.svg", self.page), Value::Null).await
    }

    fn now(&self) -> i64 {
        self.web.cx.clock.now_ms()
    }

    async fn checked(&self, service_id: &str, at: i64, ok: bool) {
        let row = uptime_checks::ActiveModel {
            id: Set(new_id("upt")),
            service_id: Set(service_id.to_owned()),
            at: Set(at),
            ok: Set(ok),
            duration_ms: Set(12),
        };
        uptime_checks::Entity::insert(row)
            .exec_without_returning(self.web.cx.db.usage())
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_visitor_sees_only_what_was_chosen_and_typed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let hidden = app(&shop.web, &shop.owner, &shop.team, "hidden-app").await;
        shop.checked(&shop.app, shop.now(), true).await;
        shop.checked(&hidden, shop.now(), false).await;
        let answer = shop.visit().await;
        for secret in [
            "codename",
            "hidden-app",
            "example.com",
            "This server",
            "svc_",
            "srv_",
            "duration",
            shop.team.id.as_str(),
        ] {
            assert!(!answer.text.contains(secret), "{secret} is in {}", answer.text);
        }
        let page = answer.is(200);
        let names: Vec<_> = page.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(names, ["about", "apps", "at", "name", "notes", "state"]);
        assert_eq!(page["name"], "My Shop");
        assert_eq!(page["state"], "up");
        assert_eq!(page["apps"].as_array().unwrap().len(), 1);
        let app = page["apps"][0].as_object().unwrap();
        let names: Vec<_> = app.keys().map(String::as_str).collect();
        assert_eq!(names, ["days", "name", "state", "uptime"]);
        assert_eq!(app["name"], "Website");
    })
    .await;
}

#[tokio::test]
async fn a_badge_says_what_the_page_says() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        for (ok, state, words) in [
            (None, NOT_MEASURED, "not measured"),
            (Some(true), "up", "up"),
            (Some(false), "down", "down"),
        ] {
            shop.team.clock.advance(Duration::from_secs(40));
            if let Some(ok) = ok {
                shop.checked(&shop.app, shop.now(), ok).await;
            }
            // The badge comes first, so it does not live from the answer that the page kept.
            let badge = shop.badge().await;
            assert_eq!(badge.status, 200, "{}", badge.text);
            assert!(badge.text.starts_with("<svg "), "{}", badge.text);
            assert!(badge.text.contains(&format!("<title>status: {words}</title>")));
            assert!(!badge.text.contains("Shop") && !badge.text.contains("Website"));
            assert_eq!(shop.visit().await.is(200)["state"], state);
        }
        // Without a page that is on, there is no badge.
        shop.owner = shop.web.session(&shop.team.owner).await;
        shop.edit(json!({ "on": false })).await;
        assert_eq!(shop.badge().await.status, 404);
        shop.edit(json!({ "on": true })).await;
        assert_eq!(shop.badge().await.status, 200);
        let line = format!("DELETE /status-pages/{}", shop.page);
        shop.web.call(&shop.owner, &line, Value::Null).await.is(200);
        assert_eq!(shop.badge().await.status, 404);
    })
    .await;
}

#[tokio::test]
async fn a_page_that_is_off_looks_like_none_at_once() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.visit().await.is(200);
        let unknown = shop.web.call("", "GET /status/my-shop", Value::Null).await;
        shop.edit(json!({ "on": false })).await;
        let off = shop.visit().await;
        assert_eq!((off.status, &off.text), (404, &unknown.text));
        // Also for its own team, so that nobody thinks it is on.
        let line = format!("GET /status/{}", shop.page);
        assert_eq!(shop.web.call(&shop.owner, &line, Value::Null).await.status, 404);
        shop.edit(json!({ "on": true })).await;
        shop.visit().await.is(200);
        let line = format!("DELETE /status-pages/{}", shop.page);
        shop.web.call(&shop.owner, &line, Value::Null).await.is(200);
        assert_eq!(shop.visit().await.text, unknown.text);
    })
    .await;
}

#[tokio::test]
async fn gaps_are_gaps_and_failures_are_counted() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        // Nothing was ever measured, which is not the same as "it works".
        let page = shop.visit().await.is(200);
        assert_eq!(page["state"], "not_measured");
        assert_eq!(page["apps"][0]["state"], "not_measured");
        assert_eq!(page["apps"][0]["uptime"], Value::Null);
        assert_eq!(page["apps"][0]["days"].as_array().unwrap().len(), 30);

        let start = shop.now() / DAY * DAY;
        shop.checked(&shop.app, start - 2 * DAY, true).await;
        shop.checked(&shop.app, start - DAY - 1, true).await;
        shop.checked(&shop.app, start - DAY - 1, false).await;
        shop.checked(&shop.app, start - 29 * DAY, true).await;
        shop.checked(&shop.app, start - 29 * DAY - 1, false).await; // Too old.
        // To noon of the next day, so that it never matters at what time this test runs.
        let noon = start + DAY + DAY / 2;
        shop.team.clock.advance(Duration::from_millis((noon - shop.now()) as u64));
        let page = shop.visit().await.is(200);
        let days = page["apps"][0]["days"].as_array().unwrap();
        let day = |day: &Value| (day["checks"].as_i64().unwrap(), day["failed"].as_i64().unwrap());
        // A day has passed, so the oldest one is gone too.
        assert_eq!(days[29]["at"], start + DAY);
        assert_eq!(day(&days[29]), (0, 0));
        assert_eq!(day(&days[28]), (0, 0));
        assert_eq!(day(&days[27]), (0, 0));
        assert_eq!(day(&days[26]), (3, 1));
        assert_eq!(days.iter().map(|d| day(d).0).sum::<i64>(), 3);
        assert_eq!(page["apps"][0]["uptime"], 66.66);
        // The last check is old, so nobody knows how it is now.
        assert_eq!(page["state"], "not_measured");
    })
    .await;
}

#[tokio::test]
async fn a_failed_check_shows_within_two_minutes() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let second = app(&shop.web, &shop.owner, &shop.team, "Second").await;
        shop.edit(json!({ "apps": [
            { "service_id": shop.app, "name": "Website" },
            { "service_id": second, "name": "Admin" },
        ] }))
        .await;
        shop.checked(&shop.app, shop.now(), true).await;
        shop.checked(&second, shop.now(), true).await;
        assert_eq!(shop.visit().await.is(200)["state"], "up");

        // Visitors get the same numbers for a while, so that they cannot load the database.
        shop.checked(&shop.app, shop.now() + 1, false).await;
        shop.team.clock.advance(Duration::from_secs(20));
        assert_eq!(shop.visit().await.is(200)["state"], "up");
        shop.team.clock.advance(Duration::from_secs(20));
        let page = shop.visit().await.is(200);
        assert_eq!(page["state"], "partly_down");
        assert_eq!(page["apps"][0]["state"], "down");
        assert_eq!(page["apps"][1]["state"], "up");

        shop.checked(&second, shop.now(), false).await;
        shop.team.clock.advance(Duration::from_secs(40));
        assert_eq!(shop.visit().await.is(200)["state"], "down");
        shop.checked(&shop.app, shop.now(), true).await;
        shop.checked(&second, shop.now(), true).await;
        shop.team.clock.advance(Duration::from_secs(40));
        assert_eq!(shop.visit().await.is(200)["state"], "up");
    })
    .await;
}

#[tokio::test]
async fn notes_are_plain_text_and_count_until_they_are_over() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.checked(&shop.app, shop.now(), true).await;
        let notes = format!("/status-pages/{}/notes", shop.page);
        let text = "<script>alert(1)</script>\nWe look into it";
        let note = json!({ "kind": "problem", "title": "Checkout is slow", "text": text });
        let line = format!("POST {notes}");
        let made = shop.web.call(&shop.owner, &line, note).await.is(200);
        let page = shop.visit().await.is(200);
        assert_eq!(page["state"], "problem");
        assert_eq!(page["notes"][0]["text"], text);
        assert!(page["notes"][0]["id"].is_null());

        let line = format!("PUT {notes}/{}", made["id"].as_str().unwrap());
        let over = json!({ "kind": "problem", "title": "Fixed", "text": "", "over": true });
        shop.web.call(&shop.owner, &line, over).await.is(200);
        let page = shop.visit().await.is(200);
        assert_eq!(page["state"], "up");
        assert_eq!(page["notes"][0]["over_at"], shop.now());

        shop.team.clock.advance(Duration::from_secs(31 * 24 * 60 * 60));
        assert_eq!(shop.visit().await.is(200)["notes"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn visitors_get_a_few_notes_and_what_goes_on_comes_first() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let line = format!("POST /status-pages/{}/notes", shop.page);
        for (at, kind) in ["problem"].into_iter().chain(["info"; 35]).enumerate() {
            shop.team.clock.advance(Duration::from_secs(1));
            let note = json!({ "kind": kind, "title": format!("Note {at}"), "text": "" });
            shop.web.call(&shop.owner, &line, note).await.is(200);
        }
        let page = shop.visit().await.is(200);
        let notes = page["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 30);
        assert_eq!((&notes[0]["title"], &notes[1]["title"]), (&json!("Note 0"), &json!("Note 35")));
    })
    .await;
}

#[tokio::test]
async fn an_app_that_is_never_measured_does_not_hide_the_others() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let second = app(&shop.web, &shop.owner, &shop.team, "Second").await;
        shop.edit(json!({ "apps": [
            { "service_id": shop.app, "name": "Website" },
            { "service_id": second, "name": "Worker" },
        ] }))
        .await;
        shop.checked(&shop.app, shop.now(), true).await;
        let page = shop.visit().await.is(200);
        assert_eq!(
            (&page["state"], &page["apps"][1]["state"]),
            (&json!("up"), &json!(NOT_MEASURED))
        );

        // One whose checks ended may be offline with its server, so nobody says that all works.
        shop.checked(&second, shop.now(), true).await;
        shop.team.clock.advance(Duration::from_secs(4 * 60));
        shop.checked(&shop.app, shop.now(), true).await;
        assert_eq!(shop.visit().await.is(200)["state"], NOT_MEASURED);
        // Unless that is so because the team closed it to visitors.
        let private = json!({ "settings": { "reach": "private" } });
        let line = format!("PATCH /services/{second}");
        let owner = shop.web.session(&shop.team.owner).await;
        shop.web.call(&owner, &line, private).await.is(200);
        shop.team.clock.advance(Duration::from_secs(40));
        let page = shop.visit().await.is(200);
        assert_eq!(
            (&page["state"], &page["apps"][1]["state"]),
            (&json!("up"), &json!(NOT_MEASURED))
        );
        // Without any that is measured, nobody knows.
        shop.team.clock.advance(Duration::from_secs(5 * 60));
        assert_eq!(shop.visit().await.is(200)["state"], NOT_MEASURED);
    })
    .await;
}

#[tokio::test]
async fn an_app_that_was_stopped_on_purpose_is_no_outage() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let second = app(&shop.web, &shop.owner, &shop.team, "Second").await;
        shop.edit(json!({ "apps": [
            { "service_id": shop.app, "name": "Website" },
            { "service_id": second, "name": "Admin" },
        ] }))
        .await;
        shop.checked(&shop.app, shop.now(), true).await;
        // The last check came while it stopped.
        shop.checked(&second, shop.now(), false).await;
        assert_eq!(shop.visit().await.is(200)["state"], "partly_down");
        let set_stopped = async |id: &str| {
            let tx = shop.web.cx.db.begin_write().await.unwrap();
            podnest_actions::areas::deploys::set_stopped(&tx, id, true).await.unwrap();
            tx.commit().await.unwrap();
            shop.team.clock.advance(Duration::from_secs(40));
        };
        set_stopped(&second).await;
        let page = shop.visit().await.is(200);
        assert_eq!((&page["state"], &page["apps"][1]["state"]), (&json!("up"), &json!("stopped")));
        // With all of them stopped, nothing works.
        set_stopped(&shop.app).await;
        assert_eq!(shop.visit().await.is(200)["state"], NOT_MEASURED);
    })
    .await;
}

#[tokio::test]
async fn an_app_in_the_bin_is_not_shown_any_more() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.visit().await.is(200);
        let line = format!("DELETE /services/{}", shop.app);
        shop.web.call(&shop.owner, &line, Value::Null).await.is(200);
        shop.team.clock.advance(Duration::from_secs(40));
        assert_eq!(shop.visit().await.is(200)["apps"], json!([]));
        // The team still sees that it was chosen, and can take it away.
        let line = format!("GET /status-pages/{}", shop.page);
        let page = shop.web.call(&shop.owner, &line, Value::Null).await.is(200);
        assert_eq!(page["apps"].as_array().unwrap().len(), 1);
        shop.edit(json!({ "apps": [] })).await;
    })
    .await;
}

#[tokio::test]
async fn another_team_cannot_read_or_change_a_page() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let other = Team::add(&shop.web.cx, "other").await;
        let stranger = shop.web.session(&other.owner).await;
        let one = format!("/status-pages/{}", shop.page);
        let list = shop.web.call(&stranger, "GET /status-pages", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        shop.web.call(&stranger, &format!("GET {one}"), Value::Null).await.fails(404, "not_found");
        let edit = json!({ "name": "Mine" });
        shop.web.call(&stranger, &format!("PATCH {one}"), edit.clone()).await.is(404);
        // A Member of the team sees it, and changes nothing.
        let member = shop.web.session(&shop.team.member).await;
        let page = shop.web.call(&member, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(page["monitoring"], false);
        shop.web.call(&member, &format!("PATCH {one}"), edit).await.fails(403, "forbidden");
    })
    .await;
}
