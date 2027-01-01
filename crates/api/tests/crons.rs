mod common;

use common::Web;
use podnest_actions::{LOCAL_SERVER, testing::Team};
use podnest_db::{
    Db,
    entities::{cron_runs, crons, members, roles},
    kinds::CronState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

fn id(answer: &Value) -> String {
    answer["id"].as_str().unwrap().to_owned()
}

/// A job on the server itself.
async fn on_server(db: &Db) -> String {
    let tx = db.begin_write().await.unwrap();
    let row = crons::Model {
        id: "cron_server".to_owned(),
        service_id: None,
        server_id: Some(LOCAL_SERVER.to_owned()),
        name: "Tidy".to_owned(),
        schedule: "0 3 * * *".to_owned(),
        time_zone: "UTC".to_owned(),
        command: "true".to_owned(),
        run_if_missed: false,
        enabled: true,
        part: None,
        overlap: false,
        limit_minutes: 60,
        next_at: None,
        run_as: None,
        no_shell: false,
        own_copy: false,
    };
    crons::Entity::insert(row.into_active_model()).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    "cron_server".to_owned()
}

async fn new_app(web: &Web, cookie: &str, team: &Team) -> String {
    let project = web.new_project(cookie, team, "Shop").await;
    let list = format!("GET /environments?project_id={project}");
    let environments = web.call(cookie, &list, Value::Null).await.is(200);
    let environment = &environments["items"][0]["id"];
    let new = json!({ "environment_id": environment, "kind": "app", "name": "shop" });
    id(&web.call(cookie, "POST /services", new).await.is(200))
}

#[tokio::test]
async fn a_job_of_an_app_from_start_to_end() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let app = new_app(&web, &owner, &team).await;
        let crons = format!("/services/{app}/crons");
        let new = json!({
            "name": "Mails", "schedule": "0 3 * * *", "time_zone": "Asia/Kolkata",
            "command": "npm run mails",
        });
        web.call(&member, &format!("POST {crons}"), new.clone()).await.fails(403, "forbidden");
        let cron = id(&web.call(&owner, &format!("POST {crons}"), new).await.is(200));
        let list = web.call(&member, &format!("GET {crons}"), Value::Null).await.is(200);
        let one = web.call(&member, &format!("GET {crons}/{cron}"), Value::Null).await.is(200);
        assert_eq!(list["items"], json!([one]));
        assert_eq!((&one["limit_minutes"], &one["overlap"]), (&json!(60), &json!(false)));
        assert!(one["next_at"].as_i64().unwrap() > web.cx.clock.now_ms());

        for (user, shown) in [("www-data", json!("www-data")), ("", Value::Null)] {
            let change = json!({ "user": user });
            web.call(&owner, &format!("PATCH {crons}/{cron}"), change).await.is(200);
            let one = web.call(&owner, &format!("GET {crons}/{cron}"), Value::Null).await.is(200);
            assert_eq!(one["user"], shown);
        }

        let off = json!({ "enabled": false });
        web.call(&owner, &format!("PATCH {crons}/{cron}"), off).await.is(200);
        let one = web.call(&owner, &format!("GET {crons}/{cron}"), Value::Null).await.is(200);
        assert_eq!((&one["enabled"], &one["next_at"]), (&json!(false), &Value::Null));

        web.call(&member, &format!("POST {crons}/{cron}/run"), Value::Null)
            .await
            .fails(403, "forbidden");
        let run = web.call(&owner, &format!("POST {crons}/{cron}/run"), Value::Null).await;
        let run = id(&run.is(200));
        let tx = db.begin_write().await.unwrap();
        let row = cron_runs::Entity::find_by_id(&run).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.state = Set(CronState::Done);
        row.output = Set(Some("sent 3".into()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let runs = web.call(&member, &format!("GET {crons}/{cron}/runs"), Value::Null).await;
        let runs = runs.is(200);
        assert_eq!(runs["items"][0]["id"], json!(run));
        assert_eq!(runs["items"][0]["output"], "sent 3");
        assert_eq!(
            (&runs["items"][0]["state"], &runs["items"][0]["reason"]),
            (&json!("done"), &json!("manual"))
        );

        let run = web.call(&owner, &format!("POST {crons}/{cron}/run"), Value::Null).await;
        let stop = format!("POST {crons}/{cron}/runs/{}/stop", id(&run.is(200)));
        web.call(&member, &stop, Value::Null).await.fails(403, "forbidden");
        web.call(&owner, &stop, Value::Null).await.is(200);
        web.call(&owner, &stop, Value::Null).await.fails(409, "conflict");
        let runs = web.call(&owner, &format!("GET {crons}/{cron}/runs"), Value::Null).await;
        assert_eq!(runs.is(200)["items"][0]["state"], "stopped");

        web.call(&owner, &format!("DELETE {crons}/{cron}"), Value::Null).await.is(200);
        web.call(&owner, &format!("GET {crons}/{cron}"), Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn jobs_on_a_server_are_only_for_the_first_teams_owner() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let crons = format!("/servers/{LOCAL_SERVER}/crons");
        let new = json!({ "name": "Tidy", "schedule": "0 3 * * *", "command": "true" });
        let cron = on_server(&db).await;
        let one = format!("{crons}/{cron}");
        let other = Team::add(&web.cx, "other").await;
        for (who, status, code) in [
            (&team.admin, 403, "forbidden"),
            (&team.member, 403, "forbidden"),
            (&other.owner, 404, "not_found"),
        ] {
            let cookie = web.session(who).await;
            for (line, body) in [
                (format!("GET {crons}"), Value::Null),
                (format!("GET {one}"), Value::Null),
                (format!("GET {one}/runs"), Value::Null),
                (format!("POST {crons}"), new.clone()),
                (format!("PATCH {one}"), json!({ "command": "false" })),
                (format!("POST {one}/run"), Value::Null),
                (format!("DELETE {one}"), Value::Null),
            ] {
                web.call(&cookie, &line, body).await.fails(status, code);
            }
        }
        web.call(&owner, &format!("GET {one}/runs"), Value::Null).await.is(200);
        let made = web.call(&owner, &format!("POST {crons}"), new).await.is(200);
        let one = format!("{crons}/{}", id(&made));
        web.call(&owner, &format!("POST {one}/run"), Value::Null).await.is(200);
        let runs = web.call(&owner, &format!("GET {one}/runs"), Value::Null).await.is(200);
        assert_eq!(runs["items"][0]["state"], "waiting");
        let run = runs["items"][0]["id"].as_str().unwrap();
        let stop = format!("POST {one}/runs/{run}/stop");
        let admin = web.session(&team.admin).await;
        web.call(&admin, &stop, Value::Null).await.fails(403, "forbidden");
        // Only at the address of its own job.
        let wrong = format!("POST {crons}/{cron}/runs/{run}/stop");
        web.call(&owner, &wrong, Value::Null).await.fails(404, "not_found");
        web.call(&owner, &stop, Value::Null).await.is(200);

        // A role for the other servers sees the jobs here, so that it can stop them, but not what
        // root wrote.
        let tx = db.begin_write().await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set("role_servers".into()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Servers".into()),
            permissions: Set(Json(json!(["servers.*"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, Expr::value("role_servers"))
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let member = web.session(&team.member).await;
        web.call(&member, &format!("GET {crons}"), Value::Null).await.is(200);
        web.call(&member, &format!("GET {one}/runs"), Value::Null).await.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn a_job_is_only_found_at_its_own_address() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let app = new_app(&web, &owner, &team).await;
        let cron = on_server(&db).await;
        let wrong = format!("/services/{app}/crons/{cron}");
        for line in ["GET ", "DELETE "] {
            web.call(&owner, &format!("{line}{wrong}"), Value::Null).await.fails(404, "not_found");
        }
        web.call(&owner, &format!("GET {wrong}/runs"), Value::Null).await.fails(404, "not_found");
        web.call(&owner, &format!("POST {wrong}/run"), Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn one_list_has_every_job_that_somebody_can_see() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let first = new_app(&web, &owner, &team).await;
        let second = new_app(&web, &owner, &team).await;
        let add = async |app: &str, name: &str| {
            let new = json!({ "name": name, "schedule": "0 3 * * *", "command": "true" });
            id(&web.call(&owner, &format!("POST /services/{app}/crons"), new).await.is(200))
        };
        let (mails, _) = (add(&first, "Mails").await, add(&second, "Report").await);
        let on_server = on_server(&db).await;
        let run = format!("POST /services/{first}/crons/{mails}/run");
        for _ in 0..2 {
            let run = id(&web.call(&owner, &run, Value::Null).await.is(200));
            let stop = format!("POST /services/{first}/crons/{mails}/runs/{run}/stop");
            web.call(&owner, &stop, Value::Null).await.is(200);
        }
        let newest = id(&web.call(&owner, &run, Value::Null).await.is(200));
        web.call(
            &owner,
            &format!("POST /servers/{LOCAL_SERVER}/crons/{on_server}/run"),
            Value::Null,
        )
        .await
        .is(200);

        let read = async |cookie: &str| {
            let all = web.call(cookie, "GET /crons", Value::Null).await.is(200);
            let mut all = all["items"].as_array().unwrap().clone();
            all.sort_by_key(|one| one["job"]["name"].to_string());
            all
        };
        let names = |all: &[Value]| -> Vec<String> {
            all.iter().map(|one| one["job"]["name"].as_str().unwrap().to_owned()).collect()
        };
        let all = read(&owner).await;
        assert_eq!(names(&all), ["Mails", "Report", "Tidy"]);
        assert_eq!(all[0]["service"]["id"], json!(first));
        assert_eq!((&all[0]["service"]["name"], &all[0]["server"]), (&json!("shop"), &Value::Null));
        assert_eq!(all[0]["service"]["project_name"], "Shop");
        let last = &all[0]["last_run"];
        assert_eq!((&last["id"], &last["state"]), (&json!(newest), &json!("waiting")));
        assert_eq!(all[1]["last_run"], Value::Null);
        assert_eq!(
            (&all[2]["server"]["id"], &all[2]["service"]),
            (&json!(LOCAL_SERVER), &Value::Null)
        );
        assert_eq!(all[2]["last_run"]["state"], "waiting");

        // Nobody else sees the jobs of a server, and another team sees none of these.
        let admin = web.session(&team.admin).await;
        assert_eq!(names(&read(&admin).await), ["Mails", "Report"]);
        let other = Team::add(&web.cx, "other").await;
        assert!(read(&web.session(&other.owner).await).await.is_empty());

        // Somebody with one project sees only its jobs. Who may not read logs hears nothing of runs.
        let app = web.call(&owner, &format!("GET /services/{first}"), Value::Null).await.is(200);
        let set = async |permissions: Value| {
            let tx = db.begin_write().await.unwrap();
            roles::Entity::insert(roles::ActiveModel {
                id: Set("role_one".into()),
                team_id: Set(Some(team.id.clone())),
                name: Set("One".into()),
                permissions: Set(Json(permissions)),
                built_in: Set(false),
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            members::Entity::update_many()
                .col_expr(members::Column::RoleId, Expr::value("role_one"))
                .col_expr(members::Column::ProjectId, Expr::value(app["project_id"].as_str()))
                .filter(members::Column::UserId.eq(&team.member.id))
                .exec(&*tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        let member = web.session(&team.member).await;
        set(json!(["services.read"])).await;
        let all = read(&member).await;
        assert_eq!(names(&all), ["Mails"]);
        assert_eq!(all[0]["last_run"], Value::Null);

        // A service in the bin takes its jobs along.
        web.call(&owner, &format!("DELETE /services/{first}"), Value::Null).await.is(200);
        assert!(read(&member).await.is_empty());
        assert_eq!(names(&read(&admin).await), ["Report"]);

        // Page by page.
        let page = web.call(&owner, "GET /crons?limit=1", Value::Null).await.is(200);
        let next = format!("GET /crons?limit=1&after={}", page["next"].as_str().unwrap());
        let more = web.call(&owner, &next, Value::Null).await.is(200);
        assert_ne!(page["items"][0]["job"]["id"], more["items"][0]["job"]["id"]);
    })
    .await;
}
