//! The domains of Podnest itself, which the first team's Owner changes in the settings.

mod common;

use axum::{Json, Router, extract::RawQuery, http::StatusCode, routing::get};
use common::Web;
use podnest_actions::{
    Actor, ActorKind, Outcome,
    areas::{
        domains::CreateDomain,
        projects::CreateProject,
        services::CreateService,
        system::{
            ChangeOwnDomains, OwnDomains, SignEverybodyOut, dashboard_names, remember_dashboard,
        },
    },
    run,
    testing::Team,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{
        api_keys, connections, domains, environments, jobs, passkeys, services, settings, users,
    },
    kinds::{ConnectionKind, ServiceKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, PaginatorTrait},
    testing::both,
    values::{Json as DbJson, Sealed},
};
use serde_json::{Value, json};

const CHANGE: &str = "POST /system/domains";

fn new() -> Value {
    json!({ "dashboard_domain": "https://Panel.example.net/", "apps_domain": "*.apps.example.net" })
}

/// The first team, whose Owner has a password.
async fn install(db: podnest_db::Db) -> (Web, Team) {
    let (web, team) = Web::with_team(db).await;
    set_password(&web, &team.owner.id, Some("a hash")).await;
    (web, team)
}

async fn set_password(web: &Web, id: &str, hash: Option<&str>) {
    let tx = web.cx.db.begin_write().await.unwrap();
    let user = users::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
    let mut user = user.into_active_model();
    user.password_hash = Set(hash.map(|hash| Sealed::from(hash.to_owned())));
    user.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

async fn count_jobs(web: &Web) -> u64 {
    jobs::Entity::find().count(web.cx.db.read()).await.unwrap()
}

#[tokio::test]
async fn the_owner_of_the_first_team_moves_podnest() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let owner = web.session(&team.owner).await;
        let plan = web.call(&owner, &format!("{CHANGE}?plan=true"), new()).await.is(200);
        let change = &plan["change"];
        assert_eq!(change["before"]["dashboard"], "deploy.example.com");
        assert_eq!(change["after"]["dashboard"], "panel.example.net");
        assert_eq!(change["warnings"], json!([]));
        assert_eq!(count_jobs(&web).await, 0);

        let done = web.call(&owner, CHANGE, new()).await.is(200);
        assert!(done["audit_event_id"].is_string());
        let job = jobs::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(job.payload.0["handler"], "system.change_domains");
        let to = json!({ "dashboard": "panel.example.net", "apps": "apps.example.net" });
        assert_eq!(job.payload.0["to"], to);

        let again = web.call(&owner, CHANGE, new()).await.fails(409, "conflict");
        assert!(again.contains("already waiting"), "{again}");
    })
    .await;
}

#[tokio::test]
async fn nobody_else_does_and_an_ai_must_wait() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let other = Team::add(&web.cx, "other").await;
        let check =
            "GET /system/domains/check?dashboard_domain=a.example.net&apps_domain=b.example.net";
        for (person, status, code) in [
            (&team.admin, 403, "forbidden"),
            (&team.member, 403, "forbidden"),
            (&other.owner, 404, "not_found"),
        ] {
            let person = web.session(person).await;
            web.call(&person, CHANGE, new()).await.fails(status, code);
            web.call(&person, check, Value::Null).await.fails(status, code);
        }
        web.call("", CHANGE, new()).await.fails(401, "signed_out");
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, "GET /system/domains", Value::Null).await.fails(404, "not_found");

        // A role with everything about the system, but not everything, is not enough either.
        let key = async |permissions: Value| {
            let id = new_id("key");
            let tx = web.cx.db.begin_write().await.unwrap();
            api_keys::Entity::insert(api_keys::ActiveModel {
                id: Set(id.clone()),
                team_id: Set(team.id.clone()),
                user_id: Set(Some(team.owner.id.clone())),
                name: Set("key".to_owned()),
                token_hash: Set(id.clone()),
                permissions: Set(DbJson(permissions)),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            id
        };
        let action = || ChangeOwnDomains {
            to: OwnDomains::read("panel.example.net", "apps.example.net").unwrap(),
            from: OwnDomains::read("deploy.example.com", "apps.example.com").unwrap(),
        };
        let some = Actor { kind: ActorKind::ApiKey, id: key(json!(["system.*"])).await, ip: None };
        assert_eq!(run(&web.cx, &some, action()).await.unwrap_err().code(), "forbidden");
        let ai = Actor { kind: ActorKind::Mcp, id: key(json!(["*"])).await, ip: None };
        assert!(matches!(run(&web.cx, &ai, action()).await.unwrap(), Outcome::Waiting { .. }));
        assert_eq!(count_jobs(&web).await, 0);
    })
    .await;
}

#[tokio::test]
async fn names_that_would_not_be_safe_are_refused() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let owner = web.session(&team.owner).await;
        for (dashboard, apps, field) in [
            ("example", "apps.example.net", "dashboard_domain"),
            ("10.0.0.1", "apps.example.net", "dashboard_domain"),
            ("a.example.net\nx", "apps.example.net", "dashboard_domain"),
            ("a.example.net|x", "apps.example.net", "dashboard_domain"),
            ("a.example.net", "", "apps_domain"),
            // An app could read the cookies of the dashboard, or take its address.
            ("example.net", "example.net", "apps_domain"),
            ("deploy.apps.example.net", "apps.example.net", "apps_domain"),
        ] {
            let body = json!({ "dashboard_domain": dashboard, "apps_domain": apps });
            let answer = web.call(&owner, CHANGE, body).await.is(400);
            assert_eq!(answer["error"]["field"], field, "{dashboard:?} {apps:?}: {answer}");
        }
        let same =
            json!({ "dashboard_domain": "deploy.example.com", "apps_domain": "apps.example.com" });
        web.call(&owner, CHANGE, same).await.fails(409, "conflict");

        run(&web.cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap();
        let db = web.cx.db.read();
        let environment = environments::Entity::find().one(db).await.unwrap().unwrap();
        let app = CreateService::new(environment.id, ServiceKind::App, "Shop");
        run(&web.cx, &team.owner, app).await.unwrap();
        let app = services::Entity::find().one(db).await.unwrap().unwrap();
        let tx = web.cx.db.begin_write().await.unwrap();
        domains::Entity::insert(domains::ActiveModel {
            id: Set(new_id("dom")),
            service_id: Set(app.id),
            host: Set("shop.apps.example.net".to_owned()),
            path: Set("/".to_owned()),
            headers: Set(DbJson(json!({}))),
            access_rules: Set(DbJson(json!({}))),
            status: Set("active".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let taken = web.call(&owner, CHANGE, new()).await.fails(409, "conflict");
        assert!(taken.contains("shop.apps.example.net"), "{taken}");
        assert_eq!(count_jobs(&web).await, 0);
    })
    .await;
}

#[tokio::test]
async fn it_says_what_stops_and_locks_nobody_out() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let owner = web.session(&team.owner).await;
        let tx = web.cx.db.begin_write().await.unwrap();
        passkeys::Entity::insert(passkeys::ActiveModel {
            id: Set(new_id("pk")),
            user_id: Set(team.owner.id.clone()),
            name: Set("Phone".to_owned()),
            credential_id: Set("one".to_owned()),
            public_key: Set("not used".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set("sign_in:google".to_owned()),
            value_sealed: Set(Some(Sealed::from("sealed".to_owned()))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        connections::Entity::insert(connections::ActiveModel {
            id: Set(new_id("con")),
            team_id: Set(team.id.clone()),
            kind: Set(ConnectionKind::Git),
            provider: Set("github".to_owned()),
            name: Set("GitHub".to_owned()),
            settings_sealed: Set(Sealed::from("sealed".to_owned())),
            status: Set("ok".to_owned()),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let plan = async |body| web.call(&owner, &format!("{CHANGE}?plan=true"), body).await;
        let warnings = plan(new()).await.is(200)["change"]["warnings"].to_string();
        for words in ["Passkeys", "google", "https://panel.example.net/api/v1/hooks/github"] {
            assert!(warnings.contains(words), "{words} is not in {warnings}");
        }
        // Only the apps move, so everything of the dashboard stays.
        let apps =
            json!({ "dashboard_domain": "deploy.example.com", "apps_domain": "apps.example.net" });
        assert_eq!(plan(apps).await.is(200)["change"]["warnings"], json!([]));

        // Another Owner's password does not let this person in at the new address.
        set_password(&web, &team.owner.id, None).await;
        let refused = web.call(&owner, CHANGE, new()).await.fails(409, "conflict");
        assert!(refused.contains("Set a password in your account"), "{refused}");
        let key = ChangeOwnDomains {
            to: OwnDomains::read("panel.example.net", "apps.example.net").unwrap(),
            from: OwnDomains::read("deploy.example.com", "apps.example.com").unwrap(),
        };
        let refused = run(&web.cx, &team.owner, key).await.unwrap_err();
        assert!(refused.public_message().contains("has a password"), "{refused}");
    })
    .await;
}

#[tokio::test]
async fn the_page_shows_how_the_change_goes() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let owner = web.session(&team.owner).await;
        let read = async || web.call(&owner, "GET /system/domains", Value::Null).await.is(200);
        let first = read().await;
        assert_eq!(first["dashboard_domain"], "deploy.example.com");
        assert_eq!(first["change"], Value::Null);

        let now = web.cx.clock.now_ms() / 1000;
        let write = |state: &str, at: i64| {
            let status =
                json!({ "state": state, "tried": "panel.example.net", "message": "So.", "at": at });
            std::fs::write(web.folder.path().join("domains-status.json"), status.to_string())
                .unwrap();
        };
        for state in ["running", "done", "failed"] {
            write(state, now);
            let change = read().await["change"].clone();
            assert_eq!((&change["state"], &change["message"]), (&json!(state), &json!("So.")));
            assert_eq!(change["tried"], "panel.example.net");
        }
        // The server lost power half way.
        write("running", now - 16 * 60);
        let change = read().await["change"].clone();
        assert_eq!(change["state"], "failed");
        assert!(change["message"].as_str().unwrap().contains("cut off"), "{change}");
        write("done", now - 16 * 60);
        assert_eq!(read().await["change"]["state"], "done");
        // An update is something else.
        let version = web.call(&owner, "GET /system/version", Value::Null).await.is(200);
        assert_eq!(version["update"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn engine_looks_whether_the_names_lead_here() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let owner = web.session(&team.owner).await;
        let check = "GET /system/domains/check?dashboard_domain=Panel.example.net&apps_domain=apps.example.net";
        web.call(&owner, check, Value::Null).await.fails(409, "conflict");

        let listener = tokio::net::UnixListener::bind(web.folder.path().join("engine.sock")).unwrap();
        let engine = Router::new().route(
            "/own-names",
            get(async |RawQuery(query): RawQuery| {
                if query.as_deref() == Some("dashboard=panel.example.net&apps=apps.example.net") {
                    let name = |name: &str, problem: Option<&str>| {
                        json!({ "name": name, "kind": "A", "value": "203.0.113.7", "ok": problem.is_none(), "problem": problem })
                    };
                    let all = [name("panel.example.net", None), name("*.apps.example.net", Some("No record."))];
                    (StatusCode::OK, Json(json!(all)))
                } else {
                    (StatusCode::CONFLICT, Json(json!({ "error": { "message": "Use the terminal." } })))
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, engine).await });
        let found = web.call(&owner, check, Value::Null).await.is(200);
        assert_eq!((&found[0]["ok"], &found[1]["ok"]), (&json!(true), &json!(false)));
        assert_eq!(found[1]["problem"], "No record.");
        let other = "GET /system/domains/check?dashboard_domain=x.example.net&apps_domain=apps.example.net";
        let refused = web.call(&owner, other, Value::Null).await.fails(409, "conflict");
        assert_eq!(refused, "Use the terminal.");
        let wrong = "GET /system/domains/check?dashboard_domain=x&apps_domain=apps.example.net";
        web.call(&owner, wrong, Value::Null).await.fails(400, "invalid");
        assert_eq!(count_jobs(&web).await, 0);
    })
    .await;
}

#[tokio::test]
async fn no_app_gets_an_earlier_name_of_the_dashboard() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let owner = web.session(&team.owner).await;
        // As `web` does when it starts, here before and after a move.
        for name in ["Panel.Old.example", "panel.old.example", "deploy.example.com"] {
            remember_dashboard(&web.cx.db, name).await.unwrap();
        }
        let mut names = dashboard_names(web.cx.db.read()).await.unwrap();
        names.sort();
        assert_eq!(names, ["deploy.example.com", "panel.old.example"]);

        run(&web.cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap();
        let db = web.cx.db.read();
        let environment = environments::Entity::find().one(db).await.unwrap().unwrap();
        let app = CreateService::new(environment.id, ServiceKind::App, "Shop");
        run(&web.cx, &team.owner, app).await.unwrap();
        let app = services::Entity::find().one(db).await.unwrap().unwrap();
        let route = format!("POST /services/{}/domains", app.id);
        let refused = web.call(&owner, &route, json!({ "host": "Panel.old.example" })).await;
        assert!(refused.fails(400, "invalid").contains("address of the dashboard"));
        // Imports and undoing use the action itself.
        for host in ["panel.old.example", "deploy.example.com"] {
            let direct = run(&web.cx, &team.owner, CreateDomain::new(&app.id, host)).await;
            assert_eq!(direct.unwrap_err().code(), "invalid", "{host}");
        }
        run(&web.cx, &team.owner, CreateDomain::new(&app.id, "shop.old.example")).await.unwrap();
        run(&web.cx, &team.owner, CreateDomain::new(&app.id, "x.panel.old.example")).await.unwrap();

        // An app named "panel" would get it below this one.
        for apps in ["old.example", "panel.old.example", "example.com"] {
            let body = json!({ "dashboard_domain": "new.example.net", "apps_domain": apps });
            let answer = web.call(&owner, CHANGE, body).await.is(400);
            assert_eq!(answer["error"]["field"], "apps_domain", "{apps}: {answer}");
        }
        // The dashboard itself may go back.
        let back =
            json!({ "dashboard_domain": "panel.old.example", "apps_domain": "apps.example.com" });
        web.call(&owner, CHANGE, back).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_move_ends_all_sessions() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        web.call(&owner, "GET /me", Value::Null).await.is(200);
        run(&web.cx, &Actor::system("terminal"), SignEverybodyOut {}).await.unwrap();
        for person in [&owner, &member] {
            web.call(person, "GET /me", Value::Null).await.fails(401, "signed_out");
        }
        let refused = run(&web.cx, &team.member, SignEverybodyOut {}).await;
        assert_eq!(refused.unwrap_err().code(), "forbidden");
    })
    .await;
}

#[tokio::test]
async fn only_an_owner_sees_which_apps_stood_in_the_way() {
    both(|db| async move {
        let (web, team) = install(db).await;
        let status = json!({ "state": "failed", "tried": "a.example", "message": "Apps use b.example.", "at": 1 });
        std::fs::write(web.folder.path().join("domains-status.json"), status.to_string()).unwrap();
        for (person, sees) in [(&team.owner, true), (&team.admin, false)] {
            let person = web.session(person).await;
            let read = web.call(&person, "GET /system/domains", Value::Null).await.is(200);
            assert_eq!(read["change"]["state"], "failed");
            assert_eq!(read.to_string().contains("b.example"), sees, "{read}");
        }
    })
    .await;
}
