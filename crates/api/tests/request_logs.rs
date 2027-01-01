//! What people see of the request log. How it is filled is tested in `crates/engine`.

mod common;

use std::time::Duration;

use common::Web;
use podnest_actions::{areas::request_logs::DAY_MS, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    entities::{request_logs, visitor_counts},
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

async fn app(web: &Web, owner: &str, team: &Team) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new =
        json!({ "environment_id": environments["items"][0]["id"], "name": "Web", "kind": "app" });
    let made = web.call(owner, "POST /services", new).await.is(200);
    made["id"].as_str().unwrap().to_owned()
}

async fn request(web: &Web, service_id: &str, path: &str, status: i64) {
    let row = request_logs::ActiveModel {
        id: Set(new_id("req")),
        service_id: Set(service_id.into()),
        deploy_id: Set(None),
        at: Set(web.cx.clock.now_ms()),
        method: Set("GET".into()),
        path: Set(path.into()),
        status: Set(status),
        duration_ms: Set(12),
        bytes: Set(5),
        country: Set(None),
    };
    request_logs::Entity::insert(row).exec_without_returning(web.cx.db.usage()).await.unwrap();
}

#[tokio::test]
async fn an_app_shows_its_newest_requests_first() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = app(&web, &owner, &team).await;
        let other = app(&web, &owner, &team).await;
        for (path, status) in [("/a", 200), ("/b", 404), ("/admin", 503)] {
            request(&web, &id, path, status).await;
        }
        request(&web, &other, "/other", 200).await;
        let list = async |query: &str| {
            let line = format!("GET /services/{id}/requests?{query}");
            web.call(&owner, &line, Value::Null).await
        };
        let paths = |page: &Value| -> Vec<String> {
            let items = page["items"].as_array().unwrap().iter();
            items.map(|item| item["path"].as_str().unwrap().to_owned()).collect()
        };
        let first = list("limit=2").await.is(200);
        assert_eq!(paths(&first), ["/admin", "/b"]);
        let after = first["next"].as_str().unwrap();
        assert_eq!(paths(&list(&format!("limit=2&after={after}")).await.is(200)), ["/a"]);
        assert_eq!(paths(&list("status=5").await.is(200)), ["/admin"]);
        assert_eq!(paths(&list("path=/a").await.is(200)), ["/admin", "/a"]);
        assert!(paths(&list("path=/_").await.is(200)).is_empty());
        assert!(paths(&list("path=%25").await.is(200)).is_empty());
        list("status=9").await.is(400);
    })
    .await;
}

#[tokio::test]
async fn requests_of_a_time_are_found() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = app(&web, &owner, &team).await;
        let mut times = Vec::new();
        for path in ["/before", "/first", "/last", "/after"] {
            request(&web, &id, path, 200).await;
            times.push(web.cx.clock.now_ms());
            team.clock.advance(Duration::from_secs(1));
        }
        let list = async |query: String| {
            let line = format!("GET /services/{id}/requests?{query}");
            let page = web.call(&owner, &line, Value::Null).await.is(200);
            let items = page["items"].as_array().unwrap().iter();
            let paths: Vec<_> =
                items.map(|item| item["path"].as_str().unwrap().to_owned()).collect();
            (paths, page["next"].as_str().map(str::to_owned))
        };
        let (from, to) = (times[1], times[2]);
        assert_eq!(list(format!("from={from}&to={to}")).await.0, ["/last", "/first"]);
        assert_eq!(list(format!("from={}", from + 1)).await.0, ["/after", "/last"]);
        assert_eq!(list(format!("to={}", to - 1)).await.0, ["/first", "/before"]);
        assert!(list(format!("from={to}&to={from}")).await.0.is_empty());
        // The next page keeps to the time.
        let (first, next) = list(format!("from={from}&to={to}&limit=1")).await;
        let more = async |after: Option<String>| {
            list(format!("from={from}&to={to}&limit=1&after={}", after.unwrap())).await
        };
        let (second, next) = more(next).await;
        assert_eq!((&*first, &*second), (&["/last".to_owned()][..], &["/first".to_owned()][..]));
        assert!(more(next).await.0.is_empty());
    })
    .await;
}

#[tokio::test]
async fn visitors_are_shown_by_day_with_what_they_looked_at() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = app(&web, &owner, &team).await;
        let today = web.cx.clock.now_ms().div_euclid(DAY_MS);
        for (day, kind, name, count) in [
            (today, "visitors", "", 2),
            (today, "views", "", 5),
            (today, "requests", "", 9),
            (today - 1, "errors", "", 1),
            (today, "page", "/a", 1),
            (today - 1, "page", "/a", 1),
            (today, "page", "/b", 3),
            (today, "page", "*", 50),
            (today, "browser", "Firefox", 5),
            // Before the time that is asked for.
            (today - 7, "page", "/b", 100),
        ] {
            let row = visitor_counts::ActiveModel {
                service_id: Set(id.clone()),
                day: Set(day),
                kind: Set(kind.into()),
                name: Set(name.into()),
                count: Set(count),
            };
            let usage = web.cx.db.usage();
            visitor_counts::Entity::insert(row).exec_without_returning(usage).await.unwrap();
        }
        let path = format!("GET /services/{id}/visitors");
        let read = web.call(&owner, &format!("{path}?days=7"), Value::Null).await.is(200);
        let days = read["days"].as_array().unwrap();
        assert_eq!(days.len(), 7);
        assert_eq!(
            days[6],
            json!({ "at": today * DAY_MS, "visitors": 2, "views": 5, "requests": 9, "errors": 0 })
        );
        assert_eq!((&days[5]["errors"], &days[0]["views"]), (&json!(1), &json!(0)));
        let pages = json!([
            { "name": "/b", "views": 3 }, { "name": "/a", "views": 2 }, { "name": "*", "views": 50 }
        ]);
        assert_eq!(read["pages"], pages);
        assert_eq!(read["browsers"], json!([{ "name": "Firefox", "views": 5 }]));
        assert_eq!((&read["referrers"], &read["countries"]), (&json!([]), &json!([])));
        for days in ["0", "91"] {
            web.call(&owner, &format!("{path}?days={days}"), Value::Null).await.is(400);
        }
    })
    .await;
}

#[tokio::test]
async fn a_team_chooses_what_the_visitor_numbers_leave_out() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = app(&web, &owner, &team).await;
        let read = async || {
            let line = format!("GET /services/{id}/request-logs");
            web.call(&owner, &line, Value::Null).await.is(200)["skips"].clone()
        };
        assert_eq!(read().await, json!({ "paths": [], "addresses": [] }));
        let line = format!("PUT /services/{id}/visitor-skips");
        let own =
            json!({ "paths": ["/admin/*", ""], "addresses": [" 203.0.113.7", "2001:DB8::1"] });
        web.call(&owner, &line, own).await.is(200);
        let saved = json!({ "paths": ["/admin/*"], "addresses": ["203.0.113.7", "2001:db8::1"] });
        assert_eq!(read().await, saved);

        for (field, wrong) in [
            ("paths", json!({ "paths": ["admin"], "addresses": [] })),
            ("addresses", json!({ "paths": [], "addresses": ["203.0.113"] })),
        ] {
            let answer = web.call(&owner, &line, wrong).await.is(400);
            assert_eq!(answer["error"]["field"], field);
        }
        let member = web.session(&team.member).await;
        web.call(&member, &line, saved.clone()).await.is(403);
        assert_eq!(read().await, saved);
    })
    .await;
}

#[tokio::test]
async fn it_is_off_at_first_and_other_teams_see_nothing() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let (member, stranger) = (web.session(&team.member).await, web.session(&other.owner).await);
        let id = app(&web, &owner, &team).await;
        let path = format!("/services/{id}/request-logs");
        let read = async |who: &str| web.call(who, &format!("GET {path}"), Value::Null).await;
        let set = async |who: &str, on: bool| {
            web.call(who, &format!("PUT {path}"), json!({ "on": on })).await
        };
        assert_eq!(read(&member).await.is(200)["on"], false);
        set(&member, true).await.is(403);
        assert_eq!(set(&owner, true).await.is(200)["on"], true);
        assert_eq!(read(&member).await.is(200)["on"], true);

        set(&stranger, false).await.is(404);
        for end in ["request-logs", "requests", "visitors"] {
            let line = format!("GET /services/{id}/{end}");
            web.call(&stranger, &line, Value::Null).await.is(404);
        }
    })
    .await;
}
