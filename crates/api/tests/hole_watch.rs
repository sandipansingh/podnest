mod common;

use common::Web;
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        hole_watch::{self, FoundHoles},
        server_safety::{Hole, ScannedApp, Severity},
    },
    testing::Team,
};
use podnest_db::testing::both;
use serde_json::{Value, json};

async fn app(web: &Web, cookie: &str, team: &Team, name: &str) -> String {
    let project = web.new_project(cookie, team, name).await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(cookie, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "app",
        "name": name,
        "source": { "kind": "github", "repo": "someone/app" },
    });
    let app = web.call(cookie, "POST /services", new).await.is(200);
    app["id"].as_str().unwrap().to_owned()
}

async fn found(web: &Web, service_id: &str, name: &str, critical: u32) {
    let hole = Hole {
        severity: Severity::Critical,
        id: "CVE-1".into(),
        program: "openssl".into(),
        version: "3.0".into(),
        fixed_in: Some("3.1".into()),
    };
    let app = ScannedApp {
        service_id: service_id.into(),
        name: name.into(),
        known: true,
        critical,
        fixable: critical,
        worst: vec![hole],
        ..Default::default()
    };
    let found = FoundHoles { at: 5, server_id: LOCAL_SERVER.into(), app, told: Vec::new() };
    let tx = web.cx.db.begin_write().await.unwrap();
    hole_watch::save_found(&tx, service_id, &found).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn everyone_sees_only_the_holes_of_their_own_apps() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let stranger = web.session(&other.owner).await;
        let shop = app(&web, &owner, &team, "Shop").await;
        let blog = app(&web, &owner, &team, "Blog").await;
        let theirs = app(&web, &stranger, &other, "Theirs").await;
        let list =
            async |cookie: &str| web.call(cookie, "GET /hole-watch", Value::Null).await.is(200);
        let names = |list: &Value| {
            let all = list["apps"].as_array().unwrap().iter();
            all.map(|app| app["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };

        let before = list(&owner).await;
        assert_eq!((&before["on"], &before["servers"][0]["watch"]), (&json!(false), &Value::Null));
        for (id, name, critical) in [(&shop, "Shop", 1), (&blog, "Blog", 2), (&theirs, "Theirs", 9)]
        {
            found(&web, id, name, critical).await;
        }
        let holes = |id: &str| format!("GET /services/{id}/holes");
        // What was found before the check was switched off is old news.
        assert!(names(&list(&owner).await).is_empty());
        web.call(&owner, &holes(&shop), Value::Null).await.fails(404, "not_found");

        let watch = json!({ "tell_about": "high", "hour": 3, "time_zone": "Asia/Kolkata" });
        let path = format!("/servers/{LOCAL_SERVER}/hole-watch");
        web.call(&owner, &format!("PUT {path}"), watch.clone()).await.is(200);
        let shown = list(&owner).await;
        assert_eq!(names(&shown), ["Blog", "Shop"]);
        assert_eq!(shown["servers"][0]["watch"], watch);
        assert_eq!(shown["servers"][0]["working"], true);

        // The others learn nothing about the servers, only that somebody checks.
        let shown = list(&member).await;
        assert_eq!((names(&shown).len(), &shown["servers"]), (2, &json!([])));
        let shown = list(&stranger).await;
        assert_eq!((names(&shown), &shown["servers"]), (vec!["Theirs".into()], &json!([])));

        let one = web.call(&member, &holes(&shop), Value::Null).await.is(200);
        assert_eq!((&one["critical"], &one["worst"][0]["fixed_in"]), (&json!(1), &json!("3.1")));
        web.call(&stranger, &holes(&shop), Value::Null).await.fails(404, "not_found");

        let check = format!("POST {path}/check");
        web.call(&owner, &check, Value::Null).await.fails(409, "conflict");
        for (cookie, status, code) in [(&member, 403, "forbidden"), (&stranger, 404, "not_found")] {
            for line in [&check, &format!("PUT {path}"), &format!("DELETE {path}")] {
                web.call(cookie, line, watch.clone()).await.fails(status, code);
            }
        }
        web.call(&owner, &format!("DELETE {path}"), Value::Null).await.is(200);
        assert_eq!(list(&owner).await["on"], false);
    })
    .await;
}
