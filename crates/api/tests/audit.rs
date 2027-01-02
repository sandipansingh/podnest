//! The history: who may read it, search, export, and the check for broken records.
mod common;

use async_trait::async_trait;
use common::{Web, request};
use podnest_actions::{
    Action, Actor, Change, Cx, Outcome, Risk, Target, Undo, mark, record, register_action, run,
    testing::Team,
};
use podnest_api::guard;
use podnest_core::{Result, Secret};
use podnest_db::{Db, WriteTx, sea_orm::ConnectionTrait, testing::both};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A change with a secret in it, as env vars and connections will have.
#[derive(Serialize, Deserialize)]
struct SetPassword {
    team_id: String,
    #[serde(with = "podnest_core::secret::for_sealing")]
    password: Secret,
}

register_action!(SetPassword);

#[async_trait]
impl Action for SetPassword {
    const NAME: &'static str = "tests.set_password";
    const PERMISSION: &'static str = "projects.update";
    const RISK: Risk = Risk::Safe;
    type Output = ();

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.team_id, "password"))
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        let sealed = mark(&"sealed".to_owned().into());
        Ok(Change { after: json!({ "password": sealed }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<((), Undo)> {
        let args = serde_json::to_value(self).unwrap();
        Ok(((), Undo::Run { action: Self::NAME, args, expects: Value::Null }))
    }
}

fn target(team_id: &str, kind: &'static str) -> Target {
    Target { team_id: team_id.to_owned(), project_id: None, environment_id: None, kind, id: None }
}

async fn write(cx: &Cx, actor: &Actor, event: &str, target: &Target, after: Value) -> String {
    let tx = cx.db.begin_write().await.unwrap();
    let change = Change { after, ..Default::default() };
    let id = record(&tx, actor, event, target, &change).await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn sql(db: &Db, text: &str) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(text).await.unwrap();
    tx.commit().await.unwrap();
}

async fn events(web: &Web, cookie: &str, query: &str) -> Vec<Value> {
    let page = web.call(cookie, &format!("GET /audit-events?{query}"), Value::Null).await.is(200);
    page["items"].as_array().unwrap().clone()
}

fn actions(events: &[Value]) -> Vec<&str> {
    events.iter().map(|event| event["action"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_record_says_who_did_it_and_whether_it_can_be_undone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Shop").await;
        let edit = json!({ "name": "Store" });
        let done = web.call(&owner, &format!("PATCH /projects/{id}"), edit).await.is(200);
        let member = web.session(&team.member).await;
        web.call(&member, &format!("DELETE /projects/{id}"), Value::Null).await.is(403);
        write(&web.cx, &team.key, "tests.by_key", &target(&team.id, "x"), Value::Null).await;
        let system = Actor::system("cleaner");
        write(&web.cx, &system, "tests.by_system", &target(&team.id, "x"), Value::Null).await;

        let list = events(&web, &owner, "").await;
        assert_eq!(
            actions(&list),
            [
                "tests.by_system",
                "tests.by_key",
                "projects.delete.refused",
                "projects.rename",
                "projects.create"
            ]
        );
        let names: Vec<_> = list.iter().map(|event| event["actor_name"].as_str()).collect();
        let expected = [Some("cleaner"), Some("test"), Some("role_member")];
        assert_eq!(names[..3], expected);
        assert_eq!(names[3], Some("role_owner"));
        // Nothing was changed, so there is nothing to undo.
        assert_eq!(list[2]["undo"], Value::Null);
        assert_eq!(list[3]["undo"], json!({ "state": "possible", "reason": null, "by": null }));

        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        let undone = web.call(&owner, &undo, Value::Null).await.is(200);
        let list = events(&web, &owner, "").await;
        assert_eq!(list[0]["undo_of"], done["audit_event_id"]);
        assert_eq!(
            list[4]["undo"],
            json!({ "state": "undone", "reason": null, "by": undone["audit_event_id"] })
        );

        sql(&web.cx.db, "UPDATE undo_steps SET impossible_reason = 'Files are gone.'").await;
        let list = events(&web, &owner, "action=projects.create").await;
        assert_eq!(
            list[0]["undo"],
            json!({ "state": "impossible", "reason": "Files are gone.", "by": null })
        );
    })
    .await;
}

#[tokio::test]
async fn the_history_can_be_searched_and_filtered() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let shop = web.new_project(&owner, &team, "Shop 100% \"új\"").await;
        web.new_project(&owner, &team, "Blog").await;
        let edit = json!({ "name": "Store" });
        web.call(&owner, &format!("PATCH /projects/{shop}"), edit).await.is(200);
        let member = web.session(&team.member).await;
        web.call(&member, &format!("DELETE /projects/{shop}"), Value::Null).await.is(403);

        for (query, expected) in [
            // In any field, in capitals or not.
            ("q=BLOG", vec!["projects.create"]),
            ("q=store", vec!["projects.rename"]),
            ("q=refused", vec!["projects.delete.refused"]),
            ("q=role_member", vec!["projects.delete.refused"]),
            ("q=member@team.example", vec!["projects.delete.refused"]),
            // These signs mean nothing special.
            ("q=100%25%20%22%C3%BAj%22", vec!["projects.rename", "projects.create"]),
            ("q=s%25p", vec![]),
            ("q=projects_create", vec![]),
            ("q=%5C", vec![]),
            (
                "q=",
                vec![
                    "projects.delete.refused",
                    "projects.rename",
                    "projects.create",
                    "projects.create",
                ],
            ),
            ("action=projects.rename", vec!["projects.rename"]),
            ("action=projects.rename&q=blog", vec![]),
            ("target_type=project&action=projects.create", vec!["projects.create"; 2]),
            ("target_type=server", vec![]),
            ("actor_type=mcp", vec![]),
        ] {
            assert_eq!(actions(&events(&web, &owner, query).await), expected, "{query}");
        }
        let of_shop = events(&web, &owner, &format!("target_id={shop}")).await;
        assert_eq!(of_shop.len(), 3);
        let by_member = events(&web, &owner, &format!("actor_id={}", team.member.id)).await;
        assert_eq!(actions(&by_member), ["projects.delete.refused"]);

        let at = of_shop[0]["at"].as_i64().unwrap();
        assert_eq!(events(&web, &owner, &format!("from={at}&to={at}")).await.len(), 4);
        assert_eq!(events(&web, &owner, &format!("from={}", at + 1)).await.len(), 0);
        assert_eq!(events(&web, &owner, &format!("to={}", at - 1)).await.len(), 0);
        web.call(&owner, "GET /audit-events?from=yesterday", Value::Null)
            .await
            .fails(400, "invalid");

        // Filters stay on the next page.
        let line = "GET /audit-events?action=projects.create&limit=1";
        let first = web.call(&owner, line, Value::Null).await.is(200);
        let next = first["next"].as_str().unwrap();
        let second = web.call(&owner, &format!("{line}&after={next}"), Value::Null).await.is(200);
        assert_eq!(second["items"][0]["target_id"], json!(shop));
    })
    .await;
}

#[tokio::test]
async fn no_search_or_export_reaches_another_team() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Hidden").await;
        let stranger = web.session(&other.owner).await;
        for query in [
            "q=hidden".to_owned(),
            format!("team_id={}", team.id),
            format!("target_id={id}"),
            format!("actor_id={}", team.owner.id),
        ] {
            assert_eq!(events(&web, &stranger, &query).await, Vec::<Value>::new(), "{query}");
            let line = format!("GET /audit-events/export?format=json&{query}");
            let export = web.call(&stranger, &line, Value::Null).await;
            assert_eq!((export.status, &*export.text), (200, ""), "{query}");
        }
        for path in ["", "/export", "/check"] {
            let line = format!("GET /audit-events{path}");
            web.call("", &line, Value::Null).await.fails(401, "signed_out");
        }
    })
    .await;
}

#[tokio::test]
async fn a_role_for_one_project_shows_only_the_persons_own_records() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Shop").await;
        sql(
            &web.cx.db,
            &format!("UPDATE members SET project_id = '{id}' WHERE user_id = '{}'", team.member.id),
        )
        .await;
        let member = web.session(&team.member).await;
        assert!(events(&web, &member, "").await.is_empty());
        web.call(&member, &format!("DELETE /projects/{id}"), Value::Null).await.is(403);
        assert_eq!(actions(&events(&web, &member, "").await), ["projects.delete.refused"]);
        web.call(&member, "GET /audit-events/check", Value::Null).await.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn the_export_has_every_record_that_was_asked_for() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        // More than are read at once.
        let tx = web.cx.db.begin_write().await.unwrap();
        for number in 0..1203 {
            let change = Change { after: json!({ "n": number }), ..Default::default() };
            let target = target(&team.id, "thing");
            record(&tx, &team.owner, "tests.many", &target, &change).await.unwrap();
        }
        tx.commit().await.unwrap();
        write(&web.cx, &team.owner, "tests.other", &target(&team.id, "x"), Value::Null).await;

        let line = "GET /audit-events/export?format=json&action=tests.many";
        let text = web.call(&owner, line, Value::Null).await.text;
        let rows: Vec<Value> =
            text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        // Oldest first, as a history is read.
        let numbers: Vec<_> = rows.iter().map(|row| row["after"]["n"].as_i64().unwrap()).collect();
        assert_eq!(numbers, (0..1203).collect::<Vec<_>>());
        assert_eq!(rows[0]["actor_name"], "role_owner");
        assert_eq!(rows[1]["previous_fingerprint"], rows[0]["fingerprint"]);

        let csv = web.call(&owner, "GET /audit-events/export", Value::Null).await.text;
        assert_eq!(csv.lines().count(), 1 + 1204);
    })
    .await;
}

#[tokio::test]
async fn a_spreadsheet_reads_the_export_and_runs_nothing_in_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let name = "=HYPERLINK(\"http://evil.example\"),\nx";
        let system = Actor::system(name);
        let after = json!({ "name": "a \"b\", c" });
        write(&web.cx, &system, "tests.csv", &target(&team.id, "x"), after).await;
        let answer = web.call(&owner, "GET /audit-events/export", Value::Null).await;
        assert_eq!(answer.status, 200);
        let (head, rows) = answer.text.split_once("\r\n").unwrap();
        assert_eq!(
            head,
            "sequence,time,team_id,actor_type,actor_id,actor_name,action,target_type,target_id,\
             before,after,ip,id,previous_fingerprint,fingerprint"
        );
        assert!(rows.contains(r#","'=HYPERLINK(""http://evil.example""),"#), "{rows}");
        assert!(rows.contains(r#","{""name"":""a \""b\"", c""}","#), "{rows}");
        // 2026-12-30T22:33:13.000Z
        let time = rows.split(',').nth(1).unwrap();
        assert!(time.len() == 24 && time.ends_with('Z') && time.contains('T'), "{time}");

        web.call(&owner, "GET /audit-events/export?format=pdf", Value::Null)
            .await
            .fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_secret_is_in_no_answer() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let password = Secret::from("hunter2");
        let set = SetPassword { team_id: team.id.clone(), password };
        let outcome = run(&web.cx, &team.owner, set).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = outcome else { panic!("it waits") };
        let undo = web
            .call(&owner, &format!("POST /audit-events/{audit_event_id}/undo"), Value::Null)
            .await;
        let mut answers = vec![undo.text];
        for line in [
            "GET /audit-events",
            "GET /audit-events/export",
            "GET /audit-events/export?format=json",
            "GET /audit-events/check",
        ] {
            answers.push(web.call(&owner, line, Value::Null).await.text);
        }
        for answer in &answers {
            assert!(!answer.contains("hunter2") && !answer.contains("sealed"), "{answer}");
        }
        assert!(answers[1].contains("tests.set_password"), "{}", answers[1]);
        // Nor does a search give away that it is there.
        assert!(events(&web, &owner, "q=hunter2").await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_broken_record_is_reported() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let check = "GET /audit-events/check";
        let empty = web.call(&owner, check, Value::Null).await.is(200);
        assert_eq!(empty, json!({ "ok": true, "records": 0, "first_broken": null }));
        for name in ["a", "b", "c"] {
            web.new_project(&owner, &team, name).await;
        }
        let good = web.call(&owner, check, Value::Null).await.is(200);
        assert_eq!(good, json!({ "ok": true, "records": 3, "first_broken": null }));

        // Someone with access to the database file gets around the triggers.
        let sqlite = db.read().get_database_backend() == podnest_db::sea_orm::DbBackend::Sqlite;
        let off = if sqlite {
            "DROP TRIGGER audit_events_no_update"
        } else {
            "ALTER TABLE audit_events DISABLE TRIGGER ALL"
        };
        sql(&db, off).await;
        sql(&db, "UPDATE audit_events SET actor_id = 'usr_x' WHERE sequence = 2").await;
        let broken = web.call(&owner, check, Value::Null).await.is(200);
        assert_eq!(broken, json!({ "ok": false, "records": 3, "first_broken": 2 }));
        let member = web.session(&team.member).await;
        web.call(&member, check, Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_look_at_an_undo_shows_it_and_never_makes_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Shop").await;
        let event = events(&web, &owner, "").await[0]["id"].as_str().unwrap().to_owned();
        let line = format!("POST /audit-events/{event}/undo?plan=true");
        let shown = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(shown["plan_id"], Value::Null);
        assert_eq!(shown["change"]["before"]["name"], "Shop");
        assert_eq!(shown["change"]["after"]["in_bin"], true);
        let member = web.session(&team.member).await;
        web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        web.call(&owner, &format!("GET /projects/{id}"), Value::Null).await.is(200);
        assert_eq!(events(&web, &owner, "").await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn undo_needs_the_permission_for_the_change_itself() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Shop").await;
        let event = events(&web, &owner, "").await[0]["id"].as_str().unwrap().to_owned();
        let undo = format!("POST /audit-events/{event}/undo");
        let member = web.session(&team.member).await;
        let message = web.call(&member, &undo, Value::Null).await.fails(403, "forbidden");
        assert!(message.contains("projects.delete"), "{message}");
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &undo, Value::Null).await.fails(404, "not_found");
        web.call(&owner, &format!("GET /projects/{id}"), Value::Null).await.is(200);
        let admin = web.session(&team.admin).await;
        web.call(&admin, &undo, Value::Null).await.is(200);
        web.call(&owner, &format!("GET /projects/{id}"), Value::Null).await.is(404);
    })
    .await;
}

#[tokio::test]
async fn only_the_first_team_checks_the_log_of_the_whole_install() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let check = "GET /audit-events/check";
        for stranger in [&other.owner, &other.member] {
            let stranger = web.session(stranger).await;
            web.call(&stranger, check, Value::Null).await.fails(404, "not_found");
        }
        let owner = web.session(&team.owner).await;
        web.call(&owner, check, Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn who_leaves_a_team_no_longer_reads_its_records() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let admin = web.session(&team.admin).await;
        web.new_project(&admin, &team, "Secret plan").await;
        write(&web.cx, &team.admin, "sign_in", &target("", "user"), Value::Null).await;
        assert_eq!(events(&web, &admin, "").await.len(), 2);
        let leave = format!("DELETE FROM members WHERE user_id = '{}'", team.admin.id);
        sql(&web.cx.db, &leave).await;
        // Their own sign-ins belong to no team.
        assert_eq!(actions(&events(&web, &admin, "").await), ["sign_in"]);
        assert!(events(&web, &admin, "q=secret").await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_the_install_sees_records_without_a_team() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let nobody = Actor::person("", None);
        write(&web.cx, &nobody, "sign_in.refused", &target("", "user"), Value::Null).await;
        let owner = web.session(&team.owner).await;
        assert_eq!(actions(&events(&web, &owner, "").await), ["sign_in.refused"]);
        // They hold the addresses of people from every team.
        for person in [&team.admin, &team.member, &other.owner] {
            let person = web.session(person).await;
            assert!(events(&web, &person, "").await.is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn a_limited_key_reads_only_its_own_records() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Shop").await;
        write(&web.cx, &team.key, "tests.by_key", &target(&team.id, "x"), Value::Null).await;
        let hash = guard::hash_token("pod_test");
        sql(&db, &format!("UPDATE api_keys SET token_hash = '{hash}'")).await;
        let read = async |path: &str| {
            let mut request = request("", &format!("GET /audit-events{path}"), Value::Null);
            request.headers_mut().insert("authorization", "Bearer pod_test".parse().unwrap());
            web.send(request).await
        };
        for (limit, all) in [
            (r#"permissions = '["*"]', project_id = NULL"#.to_owned(), true),
            (r#"permissions = '["audit.read"]', project_id = NULL"#.to_owned(), true),
            (r#"permissions = '["projects.*"]', project_id = NULL"#.to_owned(), false),
            (format!(r#"permissions = '["*"]', project_id = '{id}'"#), false),
        ] {
            sql(&db, &format!("UPDATE api_keys SET {limit}")).await;
            let expected =
                if all { vec!["tests.by_key", "projects.create"] } else { vec!["tests.by_key"] };
            let list = read("").await.is(200);
            assert_eq!(actions(list["items"].as_array().unwrap()), expected, "{limit}");
            let export = read("/export?format=json").await.text;
            assert_eq!(export.lines().count(), expected.len(), "{limit}");
            assert_eq!(read("/check").await.status, if all { 200 } else { 403 }, "{limit}");
        }
    })
    .await;
}

#[tokio::test]
async fn only_the_first_teams_owner_chooses_how_long_the_history_is_kept() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let new = json!({ "days": 90 });
        for (person, status, code) in [
            (&team.admin, 403, "forbidden"),
            (&team.member, 403, "forbidden"),
            (&other.owner, 404, "not_found"),
        ] {
            let session = web.session(person).await;
            web.call(&session, "PUT /audit-events/limit", new.clone()).await.fails(status, code);
        }
        let owner = web.session(&team.owner).await;
        let read = async || web.call(&owner, "GET /audit-events/limit", Value::Null).await.is(200);
        assert_eq!(read().await, json!({ "days": null, "begins_at": null }));
        let wrong = web.call(&owner, "PUT /audit-events/limit", json!({ "days": 1 })).await;
        assert_eq!(wrong.is(400)["error"]["field"], "days");
        let done = web.call(&owner, "PUT /audit-events/limit", new).await.is(200);
        let now = read().await;
        assert_eq!(now["days"], 90);
        assert!(now["begins_at"].as_i64().is_some());
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(read().await["days"], Value::Null);
    })
    .await;
}
