//! What an app used, through the API.

mod common;

use common::Web;
use podnest_actions::{LOCAL_SERVER, testing::Team};
use podnest_db::{
    entities::usage_samples,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

#[tokio::test]
async fn only_the_team_of_an_app_sees_what_it_used() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Shop",
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let service = web.call(&owner, "POST /services", new).await.is(200);
        let id = service["id"].as_str().unwrap();
        for (service, at) in [(id, 1), (id, 2), ("svc_other", 3)] {
            let sample = usage_samples::ActiveModel {
                id: Set(format!("use_{at}")),
                server_id: Set(None),
                service_id: Set(Some(service.to_owned())),
                at: Set(at),
                cpu_milli: Set(at * 100),
                memory_bytes: Set(5),
                disk_bytes: Set(0),
                net_in: Set(7),
                net_out: Set(8),
                ..Default::default()
            };
            let insert = usage_samples::Entity::insert(sample);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        }
        let line = format!("GET /services/{id}/usage");
        let all = web.call(&owner, &line, Value::Null).await.is(200);
        let at: Vec<_> = all["items"].as_array().unwrap().iter().map(|one| &one["at"]).collect();
        assert_eq!(at, [&json!(2), &json!(1)]);
        assert_eq!(all["items"][0]["cpu_milli"], 200);

        let moves = format!("GET /services/{id}/move");
        let last = web.call(&owner, &moves, Value::Null).await.is(200);
        assert_eq!(last, json!({ "state": null, "server_id": null, "error": null }));
        for line in [&line, &moves] {
            let refused = web.call(&stranger, line, Value::Null).await;
            assert!([403, 404].contains(&refused.status), "{}", refused.text);
        }
        let gone = web.call(&owner, "GET /services/svc_other/usage", Value::Null).await;
        gone.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn usage_over_days_comes_in_few_steps() {
    both(|db| async move {
        const MINUTE: i64 = 60_000;
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let environments = web.call(&owner, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": environments["items"][0]["id"],
            "kind": "app",
            "name": "Shop",
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let service = web.call(&owner, "POST /services", new).await.is(200);
        let id = service["id"].as_str().unwrap();
        let now = web.cx.clock.now_ms();
        // The steps of 24 hours are 12 minutes long. Two samples in one, and two in a later one.
        let step = 12 * MINUTE;
        let first = (now - 5 * 60 * MINUTE) / step * step;
        let samples = [
            (id, first, 100, 10, 500),
            (id, first + MINUTE, 300, 30, 700),
            // Started again, so its counter is lower.
            (id, first + 2 * step, 0, 20, 50),
            (id, first + 2 * step + MINUTE, 1, 21, 90),
            (id, now - 25 * 60 * MINUTE, 9999, 9999, 1),
            ("svc_other", first, 9999, 9999, 9999),
        ];
        for (at, (service, when, cpu, memory, net)) in samples.into_iter().enumerate() {
            let sample = usage_samples::ActiveModel {
                id: Set(format!("use_{at}")),
                server_id: Set((service == "svc_other").then(|| LOCAL_SERVER.to_owned())),
                service_id: Set((service == id).then(|| id.to_owned())),
                at: Set(when),
                cpu_milli: Set(cpu),
                memory_bytes: Set(memory),
                disk_bytes: Set(0),
                net_in: Set(net),
                net_out: Set(2 * net),
                ..Default::default()
            };
            let insert = usage_samples::Entity::insert(sample);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        }
        let path = format!("GET /services/{id}/usage/history");
        let all = web.call(&owner, &path, Value::Null).await.is(200);
        assert_eq!(
            (&all["on"], &all["step_ms"], &all["to"]),
            (&json!(false), &json!(step), &json!(now))
        );
        let items = all["items"].as_array().unwrap();
        let read = |at: usize, name: &str| items[at][name].as_i64().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!((read(0, "at"), read(1, "at")), (first, first + 2 * step));
        assert_eq!((read(0, "cpu_milli"), read(0, "cpu_highest_milli")), (200, 300));
        assert_eq!((read(0, "memory_bytes"), read(0, "memory_highest_bytes")), (20, 30));
        assert_eq!((read(0, "net_in_bytes"), read(0, "net_out_bytes")), (200, 400));
        assert_eq!((read(1, "net_in_bytes"), read(1, "net_out_bytes")), (40, 80));

        let month = web.call(&owner, &format!("{path}?hours=720"), Value::Null).await.is(200);
        assert_eq!(month["step_ms"], 6 * 60 * MINUTE);
        assert_eq!(
            month["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|one| one["cpu_highest_milli"].as_i64())
                .max(),
            Some(Some(9999))
        );
        for hours in [0, 721] {
            let wrong = format!("{path}?hours={hours}");
            web.call(&owner, &wrong, Value::Null).await.fails(400, "invalid");
        }
        let server = format!("GET /servers/{LOCAL_SERVER}/usage/history");
        let one = web.call(&owner, &server, Value::Null).await.is(200);
        assert_eq!(one["items"].as_array().unwrap().len(), 1);
        for line in [&path, &server] {
            let refused = web.call(&stranger, line, Value::Null).await;
            assert!([403, 404].contains(&refused.status), "{}", refused.text);
        }

        let on = json!({ "values": { "monitoring.enabled": true } });
        web.call(&owner, "PATCH /settings", on).await.is(200);
        assert_eq!(web.call(&owner, &path, Value::Null).await.is(200)["on"], true);
    })
    .await;
}
