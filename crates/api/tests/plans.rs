//! A risky change by an AI waits as a plan until a person decides.

mod common;

use std::time::Duration;

use common::{Reply, Web, request};
use podnest_actions::{ROLE_ADMIN, ROLE_MEMBER, testing::Team};
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    entities::{api_keys, audit_events, members, plans},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

/// Makes a key of the owner that may do everything, or everything in one project.
async fn new_key(web: &Web, team: &Team, project_id: Option<&str>) -> String {
    let token = guard::new_token("pod_").unwrap();
    let tx = web.cx.db.begin_write().await.unwrap();
    api_keys::Entity::insert(api_keys::ActiveModel {
        id: Set(new_id("key")),
        team_id: Set(team.id.clone()),
        user_id: Set(Some(team.owner.id.clone())),
        name: Set("test".to_owned()),
        token_hash: Set(guard::hash_token(&token)),
        permissions: Set(Json(json!(["*"]))),
        project_id: Set(project_id.map(str::to_owned)),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    token
}

async fn with_key(web: &Web, token: &str, mcp: bool, line: &str, body: Value) -> Reply {
    let mut request = request("", line, body);
    let headers = request.headers_mut();
    headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
    if mcp {
        headers.insert("x-podnest-client", "mcp".parse().unwrap());
    }
    web.send(request).await
}

async fn ask(web: &Web, token: &str, line: &str, body: Value) -> String {
    let waiting = with_key(web, token, true, line, body).await.is(202);
    waiting["plan_id"].as_str().unwrap().to_owned()
}

fn ids(page: &Value) -> Vec<&str> {
    page["items"].as_array().unwrap().iter().map(|plan| plan["id"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn no_key_decides_a_plan() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let (ai, other) = (new_key(&web, &team, None).await, new_key(&web, &team, None).await);
        let plan = ask(&web, &ai, &format!("DELETE /projects/{project}"), Value::Null).await;

        for decision in ["approve", "reject"] {
            let line = format!("POST /plans/{plan}/{decision}");
            for token in [&ai, &other] {
                // Leaving out the name of the MCP server does not help either.
                for mcp in [true, false] {
                    let reply = with_key(&web, token, mcp, &line, Value::Null).await;
                    reply.fails(403, "forbidden");
                }
            }
        }
        web.call(&owner, &format!("GET /projects/{project}"), Value::Null).await.is(200);
        let left = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(left["state"], "waiting");
    })
    .await;
}

#[tokio::test]
async fn an_approved_plan_does_what_it_showed_and_can_be_undone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let edit = json!({ "values": { "name": "Our server" } });
        let plan = ask(&web, &ai, "PATCH /settings", edit).await;

        let shown = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(shown["action"], "settings.change");
        assert_eq!(shown["actor_type"], "mcp");
        assert!(shown["preview"]["after"].to_string().contains("Our server"), "{shown}");
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({}));

        let approve = format!("POST /plans/{plan}/approve");
        let done = web.call(&owner, &approve, Value::Null).await.is(200);
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({ "name": "Our server" }));

        // The AI finds out what became of it.
        let line = format!("GET /plans/{plan}");
        let after = with_key(&web, &ai, true, &line, Value::Null).await.is(200);
        assert_eq!(after["state"], "approved");
        assert_eq!(after["decided_by"], json!(team.owner.id));

        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({}));
    })
    .await;
}

#[tokio::test]
async fn a_plan_is_refused_if_something_changed_since() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let name = |name: &str| json!({ "values": { "name": name } });
        let plan = ask(&web, &ai, "PATCH /settings", name("From the AI")).await;
        web.call(&owner, "PATCH /settings", name("From a person")).await.is(200);

        let approve = format!("POST /plans/{plan}/approve");
        let message = web.call(&owner, &approve, Value::Null).await.fails(409, "conflict");
        assert!(message.contains("changed since"), "{message}");
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({ "name": "From a person" }));
        let after = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(after["state"], "failed");
        // Not even when everything is as it was again.
        web.call(&owner, "PATCH /settings", json!({ "values": { "name": null } })).await.is(200);
        web.call(&owner, &approve, Value::Null).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_old_plan_is_over_before_anyone_touches_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let plan = ask(&web, &ai, &format!("DELETE /projects/{project}"), Value::Null).await;

        team.clock.advance(Duration::from_secs(24 * 60 * 60));
        let owner = web.session(&team.owner).await;
        let row = plans::Entity::find_by_id(&plan).one(db.read()).await.unwrap().unwrap();
        assert_eq!(serde_json::to_value(row.state).unwrap(), "waiting");
        let one = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(one["state"], "expired");
        let waiting = web.call(&owner, "GET /plans?state=waiting", Value::Null).await.is(200);
        assert_eq!(ids(&waiting), Vec::<&str>::new());
        let expired = web.call(&owner, "GET /plans?state=expired", Value::Null).await.is(200);
        assert_eq!(ids(&expired), [&plan]);

        let approve = format!("POST /plans/{plan}/approve");
        web.call(&owner, &approve, Value::Null).await.fails(409, "conflict");
        web.call(&owner, &format!("GET /projects/{project}"), Value::Null).await.is(200);
        // The same after the state was written down.
        let expired = web.call(&owner, "GET /plans?state=expired", Value::Null).await.is(200);
        assert_eq!(ids(&expired), [&plan]);
    })
    .await;
}

#[tokio::test]
async fn plans_are_listed_by_state_and_page() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let mut plans = Vec::new();
        for name in ["A", "B", "C"] {
            let project = web.new_project(&owner, &team, name).await;
            plans.push(ask(&web, &ai, &format!("DELETE /projects/{project}"), Value::Null).await);
        }
        let reject = format!("POST /plans/{}/reject", plans[1]);
        web.call(&owner, &reject, Value::Null).await.is(200);

        let all = web.call(&owner, "GET /plans", Value::Null).await.is(200);
        assert_eq!(ids(&all), [&plans[2], &plans[1], &plans[0]]);
        let rejected = web.call(&owner, "GET /plans?state=rejected", Value::Null).await.is(200);
        assert_eq!(ids(&rejected), [&plans[1]]);
        let first = web.call(&owner, "GET /plans?state=waiting&limit=1", Value::Null).await.is(200);
        assert_eq!(ids(&first), [&plans[2]]);
        let next = first["next"].as_str().unwrap();
        let line = format!("GET /plans?state=waiting&limit=1&after={next}");
        let second = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(ids(&second), [&plans[0]]);
        web.call(&owner, "GET /plans?state=nope", Value::Null).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_plan_is_seen_by_its_team_and_by_the_key_that_made_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let ai = new_key(&web, &team, Some(&project)).await;
        let blog = web.new_project(&owner, &team, "Blog").await;
        let second = new_key(&web, &team, Some(&blog)).await;
        let plan = ask(&web, &ai, &format!("DELETE /projects/{project}"), Value::Null).await;
        let line = format!("GET /plans/{plan}");

        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        for decision in ["approve", "reject"] {
            let line = format!("POST /plans/{plan}/{decision}");
            web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
        }
        let list = web.call(&stranger, "GET /plans", Value::Null).await.is(200);
        assert_eq!(ids(&list), Vec::<&str>::new());

        with_key(&web, &ai, true, &line, Value::Null).await.is(200);
        with_key(&web, &second, true, &line, Value::Null).await.fails(403, "forbidden");
        let list = with_key(&web, &second, true, "GET /plans", Value::Null).await.is(200);
        assert_eq!(ids(&list), Vec::<&str>::new());
        web.call(&owner, "GET /plans/plan_nope", Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_role_for_one_project_reaches_only_the_plans_of_that_project() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let shop = web.new_project(&owner, &team, "Shop").await;
        let blog = web.new_project(&owner, &team, "Blog").await;
        let tx = db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, Expr::value(ROLE_ADMIN))
            .col_expr(members::Column::ProjectId, Expr::value(shop.clone()))
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let person = web.session(&team.member).await;

        let delete = |project: &str| format!("DELETE /projects/{project}");
        let first = ask(&web, &ai, &delete(&shop), Value::Null).await;
        let hidden = ask(&web, &ai, &delete(&blog), Value::Null).await;
        let whole_team = json!({ "values": { "name": "Our server" } });
        let settings = ask(&web, &ai, "PATCH /settings", whole_team).await;

        let list = web.call(&person, "GET /plans", Value::Null).await.is(200);
        assert_eq!(ids(&list), [&first]);
        assert_eq!(list["items"][0]["project_id"], json!(shop));
        web.call(&person, &format!("GET /plans/{first}"), Value::Null).await.is(200);
        for plan in [&hidden, &settings] {
            let one = format!("GET /plans/{plan}");
            web.call(&person, &one, Value::Null).await.fails(403, "forbidden");
            for decision in ["approve", "reject"] {
                let line = format!("POST /plans/{plan}/{decision}");
                web.call(&person, &line, Value::Null).await.fails(403, "forbidden");
            }
        }
        web.call(&person, &format!("POST /plans/{first}/reject"), Value::Null).await.is(200);
        let again = ask(&web, &ai, &delete(&shop), Value::Null).await;
        web.call(&person, &format!("POST /plans/{again}/approve"), Value::Null).await.is(200);

        let list = web.call(&owner, "GET /plans", Value::Null).await.is(200);
        assert_eq!(ids(&list), [&again, &settings, &hidden, &first]);
    })
    .await;
}

#[tokio::test]
async fn a_plan_names_the_one_item_it_changes() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        web.new_project(&owner, &team, "Shop").await;
        let second = web.new_project(&owner, &team, "Shop").await;
        let plan = ask(&web, &ai, &format!("DELETE /projects/{second}"), Value::Null).await;
        let settings = json!({ "values": { "name": "Our server" } });
        let settings = ask(&web, &ai, "PATCH /settings", settings).await;

        let shown = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(shown["target_type"], "project");
        assert_eq!(shown["target_id"], json!(second));
        assert_eq!(shown["target_name"], "Shop");
        assert_eq!(shown["project_id"], json!(second));
        assert_eq!(shown["project_name"], "Shop");
        assert_eq!(shown["environment_id"], Value::Null);
        // It is about no single item, so a setting called "name" is not taken for one.
        let shown = web.call(&owner, &format!("GET /plans/{settings}"), Value::Null).await.is(200);
        assert_eq!(shown["target_type"], "setting");
        assert_eq!(shown["target_id"], Value::Null);
        assert_eq!(shown["target_name"], Value::Null);

        // The name stays what it was, also when the project has another one by now.
        let rename = format!("PATCH /projects/{second}");
        web.call(&owner, &rename, json!({ "name": "Blog" })).await.is(200);
        let shown = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(shown["target_name"], "Shop");
    })
    .await;
}

/// An app called "Web" in a new project.
async fn app(web: &Web, owner: &str, team: &Team, project: &str) -> (String, String) {
    let project = web.new_project(owner, team, project).await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "app",
        "name": "Web",
        "source": { "kind": "github", "repo": "someone/shop" },
    });
    let made = web.call(owner, "POST /services", new).await.is(200);
    (project, made["id"].as_str().unwrap().to_owned())
}

/// Only for one project, or the whole team.
async fn make_admin(web: &Web, team: &Team, project: Option<&str>, role: &str) {
    let tx = web.cx.db.begin_write().await.unwrap();
    members::Entity::update_many()
        .col_expr(members::Column::RoleId, Expr::value(role))
        .col_expr(members::Column::ProjectId, Expr::value(project.map(str::to_owned)))
        .filter(members::Column::UserId.eq(&team.member.id))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Otherwise the person would approve `NODE_OPTIONS` without knowing what it is set to.
#[tokio::test]
async fn a_person_looks_at_a_new_value_before_approving_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let (project, id) = app(&web, &owner, &team, "Shop").await;
        let path = format!("/services/{id}/env-vars");
        let old = json!({ "name": "OLD", "value": "long-ago" });
        let old = web.call(&owner, &format!("POST {path}"), old).await.is(200);
        let old = format!("{path}/{}", old["id"].as_str().unwrap());

        let hidden = json!({ "name": "A", "value": "hunter2" });
        let visible = json!({ "name": "B", "value": "hunter2", "secret": false });
        let new = ask(&web, &ai, &format!("POST {path}"), hidden).await;
        let open = ask(&web, &ai, &format!("POST {path}"), visible).await;
        let edit = ask(&web, &ai, &format!("PATCH {old}"), json!({ "value": "hunter2" })).await;
        let flag = ask(&web, &ai, &format!("PATCH {old}"), json!({ "build_time": false })).await;
        let gone = ask(&web, &ai, &format!("DELETE {old}"), Value::Null).await;

        // The plan says what happens to which variable of which app, but not the value.
        for (plan, name, before, after, hides) in [
            (&new, "A", false, true, true),
            (&open, "B", false, true, true),
            (&edit, "OLD", true, true, true),
            (&flag, "OLD", true, true, false),
            (&gone, "OLD", true, false, false),
        ] {
            let shown = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
            assert_eq!((&shown["target_name"], &shown["undo_of"]), (&json!(name), &Value::Null));
            assert_eq!(
                (&shown["scope_name"], &shown["hidden_value"]),
                (&json!("Web"), &json!(hides))
            );
            let preview = &shown["preview"];
            for (side, there) in [("before", before), ("after", after)] {
                assert_eq!(preview[side].is_object(), there, "{shown}");
                if there {
                    assert_eq!(preview[side]["scope_type"], "service");
                    assert_eq!(preview[side]["scope_id"], json!(id));
                }
            }
            assert!(!shown.to_string().contains("hunter2"), "{shown}");
        }

        let reveal = |plan: &str| format!("POST /plans/{plan}/reveal");
        for plan in [&new, &open, &edit] {
            let shown = web.call(&owner, &reveal(plan), Value::Null).await.is(200);
            assert_eq!(shown, json!({ "values": { "value": "hunter2" } }));
        }
        for plan in [&flag, &gone] {
            web.call(&owner, &reveal(plan), Value::Null).await.fails(409, "conflict");
        }

        // Looking is in the history, with who and what, but without the value.
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(!format!("{events:?}").contains("hunter2"));
        let looks: Vec<_> = events.iter().filter(|event| event.action == "plans.reveal").collect();
        assert_eq!(looks.len(), 3);
        assert_eq!(looks[0].actor_id.as_ref(), Some(&team.owner.id));
        assert_eq!(looks[0].target_type, "env var");
        assert_eq!(
            looks[0].after.as_ref().unwrap().0,
            json!({ "plan_id": new, "shown": ["value"] })
        );

        // Looking decides nothing. After the decision there is nothing left to look at.
        web.call(&owner, &format!("POST /plans/{new}/approve"), Value::Null).await.is(200);
        web.call(&owner, &format!("POST /plans/{open}/reject"), Value::Null).await.is(200);
        for plan in [&new, &open] {
            web.call(&owner, &reveal(plan), Value::Null).await.fails(409, "conflict");
        }
        web.call(&owner, &format!("GET /projects/{project}"), Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn only_a_person_who_may_approve_looks_at_a_value() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let (shop, id) = app(&web, &owner, &team, "Shop").await;
        let (blog, _) = app(&web, &owner, &team, "Blog").await;
        let new = json!({ "name": "A", "value": "hunter2" });
        let plan = ask(&web, &ai, &format!("POST /services/{id}/env-vars"), new).await;
        let reveal = format!("POST /plans/{plan}/reveal");

        web.call("", &reveal, Value::Null).await.fails(401, "signed_out");
        for mcp in [true, false] {
            with_key(&web, &ai, mcp, &reveal, Value::Null).await.fails(403, "forbidden");
        }
        let person = web.session(&team.member).await;
        for (project, role) in [(None, ROLE_MEMBER), (Some(&blog), ROLE_ADMIN)] {
            make_admin(&web, &team, project.map(String::as_str), role).await;
            web.call(&person, &reveal, Value::Null).await.fails(403, "forbidden");
        }
        let stranger = web.session(&Team::add(&web.cx, "Other").await.owner).await;
        web.call(&stranger, &reveal, Value::Null).await.fails(404, "not_found");
        make_admin(&web, &team, Some(&shop), ROLE_ADMIN).await;
        web.call(&person, &reveal, Value::Null).await.is(200);

        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let count = |name: &str| events.iter().filter(|event| event.action == name).count();
        assert_eq!((count("plans.reveal"), count("plans.reveal.refused")), (1, 4));
        assert!(!format!("{events:?}").contains("hunter2"));
    })
    .await;
}

/// Undoing brings back a value that Podnest never shows again. An AI's plan must not be a way to
/// see it.
#[tokio::test]
async fn an_older_value_is_not_shown() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let ai = new_key(&web, &team, None).await;
        let (_, id) = app(&web, &owner, &team, "Shop").await;
        let path = format!("/services/{id}/env-vars");
        let new = json!({ "name": "A", "value": "hunter2" });
        let var = web.call(&owner, &format!("POST {path}"), new).await.is(200);
        let line = format!("DELETE {path}/{}", var["id"].as_str().unwrap());
        let gone = web.call(&owner, &line, Value::Null).await.is(200);
        let undo = format!("POST /audit-events/{}/undo", gone["audit_event_id"].as_str().unwrap());
        let plan = ask(&web, &ai, &undo, Value::Null).await;

        let shown = web.call(&owner, &format!("GET /plans/{plan}"), Value::Null).await.is(200);
        assert_eq!(shown["hidden_value"], false);
        assert_eq!(shown["undo_of"], gone["audit_event_id"]);
        let reveal = format!("POST /plans/{plan}/reveal");
        let message = web.call(&owner, &reveal, Value::Null).await.fails(409, "conflict");
        assert!(message.contains("older"), "{message}");
        web.call(&owner, &format!("POST /plans/{plan}/approve"), Value::Null).await.is(200);
    })
    .await;
}
