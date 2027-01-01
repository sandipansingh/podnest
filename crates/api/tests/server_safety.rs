mod common;

use common::Web;
use podnest_actions::areas::server_safety::{self, Report};
use podnest_db::{
    entities::jobs,
    kinds::JobState,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
};
use serde_json::{Value, json};

fn line(method: &str, id: &str, rest: &str) -> String {
    format!("{method} /servers/{id}/safety{rest}")
}

async fn second(web: &Web, owner: &str) -> String {
    let new = json!({ "name": "Second", "host": "203.0.113.7" });
    let done = web.call(owner, "POST /servers", new).await.is(200);
    done["id"].as_str().unwrap().to_owned()
}

async fn found(web: &Web, id: &str, report: Report) {
    let tx = web.cx.db.begin_write().await.unwrap();
    server_safety::save(&tx, id, &report).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_look_and_a_change_are_ordered_and_their_end_is_shown() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = second(&web, &owner).await;
        let read = async || web.call(&owner, &line("GET", &id, ""), Value::Null).await.is(200);
        let nothing =
            json!({ "report": null, "working": false, "problem": null, "daily_look": false });
        assert_eq!(read().await, nothing);
        let own = web.call(&owner, "GET /servers/srv_local/safety", Value::Null).await.is(200);
        assert_eq!(own, nothing);

        web.call(&owner, &line("POST", &id, "/look"), json!({})).await.is(200);
        assert_eq!(read().await["working"], true);
        let job = jobs::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(job.payload.0, json!({ "handler": "server_safety.look", "refresh": false }));
        let mut job = job.into_active_model();
        job.state = Set(JobState::Failed);
        job.error = Set(Some("No answer.".into()));
        job.finished_at = Set(Some(1));
        let tx = web.cx.db.begin_write().await.unwrap();
        job.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let now = read().await;
        assert_eq!((&now["working"], &now["problem"]), (&json!(false), &json!("No answer.")));

        let mut report = Report { can_change: true, can_update: true, ..Default::default() };
        report.system = "Debian".into();
        found(&web, &id, report).await;
        assert_eq!(read().await["report"]["system"], "Debian");
        let on = json!({ "what": "firewall", "on": true, "ports": [{ "protocol": "tcp", "port": 9100 }] });
        let plan = web.call(&owner, &line("POST", &id, "/changes?plan=true"), on.clone()).await.is(200);
        assert!(plan.to_string().contains("10 minutes"), "{plan}");
        assert_eq!(read().await["working"], false);
        web.call(&owner, &line("POST", &id, "/changes"), on).await.is(200);
        assert_eq!(read().await["working"], true);
    })
    .await;
}

#[tokio::test]
async fn a_scan_of_images_is_ordered_also_on_podnests_own_server() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let line = "GET /servers/srv_local/safety/images";
        let nothing = json!({ "report": null, "working": false, "problem": null });
        assert_eq!(web.call(&owner, line, Value::Null).await.is(200), nothing);
        let scan = "POST /servers/srv_local/safety/images/scan";
        web.call(&owner, scan, Value::Null).await.is(200);
        assert_eq!(web.call(&owner, line, Value::Null).await.is(200)["working"], true);
        // The other jobs of the server go on beside it.
        let safety = web.call(&owner, "GET /servers/srv_local/safety", Value::Null).await.is(200);
        assert_eq!(safety["working"], false);
    })
    .await;
}

#[tokio::test]
async fn others_neither_see_nor_change_anything() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = second(&web, &owner).await;
        found(&web, &id, Report { can_change: true, ..Default::default() }).await;
        for person in [&team.admin, &team.member] {
            let cookie = web.session(person).await;
            web.call(&cookie, &line("GET", &id, ""), Value::Null).await.fails(403, "forbidden");
            web.call(&cookie, &line("POST", &id, "/look"), json!({})).await.fails(403, "forbidden");
            let images = line("GET", &id, "/images");
            web.call(&cookie, &images, Value::Null).await.fails(403, "forbidden");
            let scan = line("POST", &id, "/images/scan");
            web.call(&cookie, &scan, Value::Null).await.fails(403, "forbidden");
            let step = json!({ "what": "keep" });
            web.call(&cookie, &line("POST", &id, "/changes"), step).await.fails(403, "forbidden");
            let daily = line("PUT", &id, "/daily-look");
            web.call(&cookie, &daily, json!({ "on": true })).await.fails(403, "forbidden");
        }
    })
    .await;
}

#[tokio::test]
async fn a_daily_look_is_switched_on_and_off() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = second(&web, &owner).await;
        found(&web, &id, Report { can_change: true, can_update: true, ..Default::default() }).await;
        let put = line("PUT", &id, "/daily-look");
        let plan = format!("{put}?plan=true");
        let shown = web.call(&owner, &plan, json!({ "on": true })).await.is(200);
        assert!(shown["change"]["warnings"][0].as_str().unwrap().contains("3 days"), "{shown}");
        for on in [true, false] {
            web.call(&owner, &put, json!({ "on": on })).await.is(200);
            let now = web.call(&owner, &line("GET", &id, ""), Value::Null).await.is(200);
            assert_eq!(now["daily_look"], on);
        }
    })
    .await;
}
