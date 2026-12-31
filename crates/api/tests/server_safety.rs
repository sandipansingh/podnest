mod common;

use common::Web;
use podnest_actions::{
    LOCAL_SERVER,
    areas::server_safety::{self, Report},
};
use podnest_db::{
    entities::jobs,
    kinds::JobState,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
};
use serde_json::{Value, json};

fn line(method: &str, rest: &str) -> String {
    format!("{method} /servers/{LOCAL_SERVER}/safety{rest}")
}

async fn found(web: &Web, report: Report) {
    let tx = web.cx.db.begin_write().await.unwrap();
    server_safety::save(&tx, LOCAL_SERVER, &report).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_look_and_a_change_are_ordered_and_their_end_is_shown() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let read = async || web.call(&owner, &line("GET", ""), Value::Null).await.is(200);
        let nothing = json!({ "report": null, "working": false, "problem": null });
        assert_eq!(read().await, nothing);

        web.call(&owner, &line("POST", "/look"), json!({})).await.is(200);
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
        found(&web, report).await;
        assert_eq!(read().await["report"]["system"], "Debian");
        let on = json!({ "what": "firewall", "on": true, "ports": [{ "protocol": "tcp", "port": 9100 }] });
        let plan = web.call(&owner, &line("POST", "/changes?plan=true"), on.clone()).await.is(200);
        assert!(plan.to_string().contains("10 minutes"), "{plan}");
        assert_eq!(read().await["working"], false);
        web.call(&owner, &line("POST", "/changes"), on).await.is(200);
        assert_eq!(read().await["working"], true);
    })
    .await;
}

#[tokio::test]
async fn others_neither_see_nor_change_anything() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        found(&web, Report { can_change: true, ..Default::default() }).await;
        for person in [&team.admin, &team.member] {
            let cookie = web.session(person).await;
            web.call(&cookie, &line("GET", ""), Value::Null).await.fails(403, "forbidden");
            web.call(&cookie, &line("POST", "/look"), json!({})).await.fails(403, "forbidden");
            let step = json!({ "what": "keep" });
            web.call(&cookie, &line("POST", "/changes"), step).await.fails(403, "forbidden");
        }
    })
    .await;
}
