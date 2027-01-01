mod common;

use std::time::Duration;

use common::{Reply, Web, request};
use podnest_actions::{Actor, ROLE_MEMBER, ROLE_OWNER, testing::Team};
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{api_keys, audit_events, environments, members, roles, undo_steps, users},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

impl Web {
    async fn new_key(&self, cookie: &str, team: &Team, permissions: Value) -> (String, String) {
        let new = json!({ "team_id": team.id, "name": "CI", "permissions": permissions });
        self.new_key_with(cookie, new).await
    }

    async fn new_key_with(&self, cookie: &str, new: Value) -> (String, String) {
        let made = self.call(cookie, "POST /api-keys", new).await.is(200);
        (made["id"].as_str().unwrap().to_owned(), made["token"].as_str().unwrap().to_owned())
    }

    async fn with_key(&self, token: &str, line: &str, body: Value) -> Reply {
        let mut request = request("", line, body);
        let header = format!("Bearer {token}").parse().unwrap();
        request.headers_mut().insert("authorization", header);
        self.send(request).await
    }
}

async fn row(db: &Db, id: &str) -> Option<api_keys::Model> {
    api_keys::Entity::find_by_id(id).one(db.read()).await.unwrap()
}

async fn change_member(db: &Db, person: &Actor, column: members::Column, value: &str) {
    let tx = db.begin_write().await.unwrap();
    members::Entity::update_many()
        .col_expr(column, Expr::value(value))
        .filter(members::Column::UserId.eq(&person.id))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_key_is_shown_once_and_only_its_hash_is_kept() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let (id, token) = web.new_key(&owner, &team, json!(["projects.read"])).await;
        assert!(token.starts_with("pod_") && token.len() > 40);

        let saved = row(&db, &id).await.unwrap();
        assert_eq!(saved.token_hash, guard::hash_token(&token));
        assert_eq!(saved.user_id.as_ref(), Some(&team.owner.id));

        for line in [format!("GET /api-keys/{id}"), "GET /api-keys".into()] {
            let answer = web.call(&owner, &line, Value::Null).await;
            assert!(!answer.text.contains(&token) && !answer.text.contains(&saved.token_hash));
            assert!(answer.is(200).to_string().contains(&id));
        }
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(events.last().unwrap().action, "api_keys.create");
        assert_eq!(events.last().unwrap().team_id, Some(team.id.clone()));
        let events = format!("{events:?}");
        assert!(!events.contains(&token) && !events.contains(&saved.token_hash));
        let undo = undo_steps::Entity::find().all(db.read()).await.unwrap();
        assert!(!format!("{undo:?}").contains(&token));
    })
    .await;
}

#[tokio::test]
async fn looking_first_makes_no_key() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let new = json!({ "team_id": team.id, "name": "CI", "permissions": ["*"] });
        let answer = web.call(&owner, "POST /api-keys?plan=true", new).await.is(200);
        assert_eq!(answer["change"]["after"]["name"], "CI");
        assert!(answer.get("token").is_none());
        assert_eq!(api_keys::Entity::find().all(db.read()).await.unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_key_does_only_what_it_was_given() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let shop = web.new_project(&owner, &team, "Shop").await;
        let blog = web.new_project(&owner, &team, "Blog").await;

        let (_, reads) = web.new_key(&owner, &team, json!(["projects.read"])).await;
        web.with_key(&reads, &format!("GET /projects/{shop}"), Value::Null).await.is(200);
        let delete = web.with_key(&reads, &format!("DELETE /projects/{shop}"), Value::Null).await;
        assert!(delete.fails(403, "forbidden").contains("projects.delete"));

        let (_, only_shop) = web
            .new_key_with(
                &owner,
                json!({ "team_id": team.id, "name": "Shop", "permissions": ["*"],
                        "project_id": shop }),
            )
            .await;
        let list = web.with_key(&only_shop, "GET /projects", Value::Null).await.is(200);
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        let edit = json!({ "name": "Mine" });
        web.with_key(&only_shop, &format!("PATCH /projects/{shop}"), edit.clone()).await.is(200);
        let other = web.with_key(&only_shop, &format!("PATCH /projects/{blog}"), edit).await;
        other.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn nobody_gives_a_key_more_than_they_may_do() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let member = web.session(&team.member).await;
        let admin = web.session(&team.admin).await;
        let new = |permissions: Value| {
            json!({ "team_id": team.id, "name": "CI", "permissions": permissions })
        };
        for too_much in ["*", "projects.delete", "projects.*", "deploys.*", "*.create"] {
            let answer = web.call(&member, "POST /api-keys", new(json!(["*.read", too_much]))).await;
            assert!(answer.fails(403, "forbidden").contains(too_much), "{too_much}");
        }
        web.new_key(&member, &team, json!(["*.read", "deploys.create"])).await;
        web.new_key(&admin, &team, json!(["projects.*"])).await;
        web.call(&admin, "POST /api-keys", new(json!(["settings.update"])))
            .await
            .fails(403, "forbidden");
        web.call(&admin, "POST /api-keys", new(json!(["me.update"]))).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_key_follows_its_owners_role() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, admin) = (web.session(&team.owner).await, web.session(&team.admin).await);
        let id = web.new_project(&owner, &team, "Shop").await;
        let (_, key) = web.new_key(&admin, &team, json!(["projects.*"])).await;
        let edit = json!({ "name": "Store" });
        let line = format!("PATCH /projects/{id}");
        web.with_key(&key, &line, edit.clone()).await.is(200);
        change_member(&db, &team.admin, members::Column::RoleId, ROLE_MEMBER).await;
        web.with_key(&key, &line, edit).await.fails(403, "forbidden");
        web.with_key(&key, &format!("GET /projects/{id}"), Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn someone_with_one_project_gets_keys_for_that_project_only() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, admin) = (web.session(&team.owner).await, web.session(&team.admin).await);
        let shop = web.new_project(&owner, &team, "Shop").await;
        let blog = web.new_project(&owner, &team, "Blog").await;
        change_member(&db, &team.admin, members::Column::ProjectId, &shop).await;
        let new = |project: Value| {
            json!({ "team_id": team.id, "name": "CI", "permissions": ["services.create"],
                    "project_id": project })
        };
        web.call(&admin, "POST /api-keys", new(Value::Null)).await.fails(403, "forbidden");
        web.call(&admin, "POST /api-keys", new(json!(blog))).await.fails(403, "forbidden");
        web.new_key_with(&admin, new(json!(shop))).await;

        // Also when the role is only for one environment.
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&shop))
            .one(db.read())
            .await
            .unwrap()
            .unwrap();
        change_member(&db, &team.admin, members::Column::EnvironmentId, &environment.id).await;
        web.new_key_with(&admin, new(json!(shop))).await;
        web.call(&admin, "POST /api-keys", new(json!(blog))).await.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn a_key_makes_and_changes_no_keys() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (id, key) = web.new_key(&owner, &team, json!(["*"])).await;
        let new = json!({ "team_id": team.id, "name": "More", "permissions": ["*"] });
        web.with_key(&key, "POST /api-keys", new).await.fails(409, "conflict");
        let edit = json!({ "name": "More" });
        web.with_key(&key, &format!("PATCH /api-keys/{id}"), edit).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_key_expires() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let now = web.cx.clock.now_ms();
        let new = |end: i64| {
            json!({ "team_id": team.id, "name": "CI", "permissions": ["*"], "expires_at": end })
        };
        let past = web.call(&owner, "POST /api-keys", new(now)).await.is(400);
        assert_eq!(past["error"]["field"], "expires_at");
        let look = web.call(&owner, "POST /api-keys?plan=true", new(now + 1000)).await.is(200);
        assert_eq!(look["change"]["after"]["expires_at"], now + 1000);
        let (_, key) = web.new_key_with(&owner, new(now + 1000)).await;
        web.with_key(&key, "GET /projects", Value::Null).await.is(200);
        team.clock.advance(Duration::from_secs(1));
        web.with_key(&key, "GET /projects", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn a_deleted_key_stops_at_once_and_never_comes_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let member = web.session(&team.member).await;
        let (id, key) = web.new_key(&member, &team, json!(["*.read"])).await;
        web.with_key(&key, "GET /projects", Value::Null).await.is(200);
        let done = web.call(&member, &format!("DELETE /api-keys/{id}"), Value::Null).await.is(200);
        web.with_key(&key, "GET /projects", Value::Null).await.fails(401, "signed_out");
        assert!(row(&db, &id).await.is_none());
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&member, &undo, Value::Null).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_new_key_can_be_undone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let new = json!({ "team_id": team.id, "name": "CI", "permissions": ["*"] });
        let made = web.call(&owner, "POST /api-keys", new).await.is(200);
        let undo = format!("POST /audit-events/{}/undo", made["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert!(row(&db, made["id"].as_str().unwrap()).await.is_none());
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_the_team_deletes_other_peoples_keys() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let (owners, _) = web.new_key(&owner, &team, json!(["*"])).await;
        let (members, _) = web.new_key(&member, &team, json!(["*.read"])).await;
        let line = format!("DELETE /api-keys/{owners}");
        web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        web.call(&owner, &format!("DELETE /api-keys/{members}"), Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn everyone_finds_their_own_keys() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let (id, _) = web.new_key(&member, &team, json!(["deploys.create"])).await;
        let (owners, _) = web.new_key(&owner, &team, json!(["*"])).await;
        // A role that may not read keys.
        let tx = db.begin_write().await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set("role_deployer".into()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Deployer".into()),
            permissions: Set(Json(json!(["deploys.create"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        change_member(&db, &team.member, members::Column::RoleId, "role_deployer").await;

        let list = web.call(&member, "GET /api-keys", Value::Null).await.is(200);
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        assert_eq!(list["items"][0]["id"], id);
        web.call(&member, &format!("GET /api-keys/{id}"), Value::Null).await.is(200);
        let other = web.call(&member, &format!("GET /api-keys/{owners}"), Value::Null).await;
        other.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn a_field_that_does_not_exist_is_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        // Otherwise a mistyped limit would give a key without one.
        let new = json!({ "team_id": team.id, "name": "CI", "permissions": ["*"], "expires": 1 });
        web.call(&owner, "POST /api-keys", new).await.fails(400, "invalid");
        let (id, _) = web.new_key(&owner, &team, json!(["*"])).await;
        let edit = json!({ "name": "CI", "expires_at": 1 });
        web.call(&owner, &format!("PATCH /api-keys/{id}"), edit).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn only_its_person_changes_a_key() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let (id, _) = web.new_key(&member, &team, json!(["*.read"])).await;
        let line = format!("PATCH /api-keys/{id}");
        // The owner could otherwise give a key to somebody who has it already.
        web.call(&owner, &line, json!({ "permissions": ["*"] })).await.fails(403, "forbidden");
        web.call(&member, &line, json!({ "permissions": ["*"] })).await.fails(403, "forbidden");
        web.call(&member, &line, json!({ "permissions": [] })).await.fails(400, "invalid");
        web.call(&member, &line, json!({ "name": " " })).await.fails(400, "invalid");

        let edit = json!({ "name": "Laptop", "permissions": ["projects.read"] });
        let done = web.call(&member, &line, edit).await.is(200);
        let key = web.call(&member, &format!("GET /api-keys/{id}"), Value::Null).await.is(200);
        assert_eq!(
            (&key["name"], &key["permissions"]),
            (&json!("Laptop"), &json!(["projects.read"]))
        );
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&member, &undo, Value::Null).await.is(200);
        let key = web.call(&member, &format!("GET /api-keys/{id}"), Value::Null).await.is(200);
        assert_eq!((&key["name"], &key["permissions"]), (&json!("CI"), &json!(["*.read"])));
    })
    .await;
}

#[tokio::test]
async fn a_key_is_useless_when_its_person_leaves_or_is_disabled() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, admin) = (web.session(&team.owner).await, web.session(&team.admin).await);
        let member = web.session(&team.member).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let (key_id, key) = web.new_key(&admin, &team, json!(["*.read"])).await;
        let (_, disabled) = web.new_key(&member, &team, json!(["*.read"])).await;
        web.with_key(&disabled, "GET /projects", Value::Null).await.is(200);

        let tx = db.begin_write().await.unwrap();
        members::Entity::delete_many()
            .filter(members::Column::UserId.eq(&team.admin.id))
            .exec(&*tx)
            .await
            .unwrap();
        // They still belong to another team, which must not help.
        members::Entity::insert(members::ActiveModel {
            id: Set(new_id("mbr")),
            team_id: Set(other.id.clone()),
            user_id: Set(team.admin.id.clone()),
            role_id: Set(ROLE_MEMBER.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        users::Entity::update_many()
            .col_expr(users::Column::DisabledAt, Expr::value(1_i64))
            .filter(users::Column::Id.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // Also where any key is enough.
        for line in [&*format!("GET /projects/{project}"), "GET /system/version"] {
            web.with_key(&key, line, Value::Null).await.fails(401, "signed_out");
        }
        web.with_key(&disabled, "GET /projects", Value::Null).await.fails(401, "signed_out");
        // Nor can they touch the team through the key they once had.
        let edit = json!({ "name": "Still here" });
        web.call(&admin, &format!("PATCH /api-keys/{key_id}"), edit).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_key_of_the_team_goes_on_without_its_maker() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        change_member(&db, &team.admin, members::Column::RoleId, ROLE_OWNER).await;
        let (maker, owner) = (web.fresh_session(&team.admin).await, web.session(&team.owner).await);
        let project = json!({ "team_id": team.id, "name": "Shop" });
        let project = web.call(&owner, "POST /projects", project).await.is(200)["id"].clone();
        let new = json!({
            "team_id": team.id, "name": "Terraform", "permissions": ["projects.read"],
        });
        let plan = web.call(&maker, "POST /api-keys/for-team?plan=true", new.clone()).await.is(200);
        assert!(plan["change"]["warnings"][0].as_str().unwrap().contains("goes on working"));
        let made = web.call(&maker, "POST /api-keys/for-team", new).await.is(200);
        let (id, token) = (made["id"].as_str().unwrap(), made["token"].as_str().unwrap());
        assert_eq!(row(&db, id).await.unwrap().user_id, None);

        // Its maker leaves, and the account is deleted.
        let tx = db.begin_write().await.unwrap();
        users::Entity::delete_by_id(&team.admin.id).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let seen = web.with_key(token, "GET /projects", Value::Null).await.is(200);
        assert_eq!(seen["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            web.with_key(token, "GET /api-keys/current", Value::Null).await.is(200)["id"],
            id
        );

        // It does only what it was given, in its team, and nothing that needs a person.
        let path = format!("/projects/{}", project.as_str().unwrap());
        let edit = json!({ "name": "New" });
        web.with_key(token, &format!("PATCH {path}"), edit).await.fails(403, "forbidden");
        web.with_key(token, "GET /me", Value::Null).await.fails(409, "conflict");
        let theirs = json!({ "team_id": other.id, "name": "Theirs" });
        let others = web.session(&other.owner).await;
        let theirs = web.call(&others, "POST /projects", theirs).await.is(200)["id"].clone();
        let theirs = format!("GET /projects/{}", theirs.as_str().unwrap());
        web.with_key(token, &theirs, Value::Null).await.fails(404, "not_found");

        // Everybody who reads keys sees whose it is. Nobody changes it, and an Owner deletes it.
        let one = format!("/api-keys/{id}");
        let shown = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(shown["user_id"], Value::Null);
        let more = json!({ "permissions": ["*"] });
        web.call(&owner, &format!("PATCH {one}"), more).await.fails(409, "conflict");
        let member = web.session(&team.member).await;
        let delete = format!("DELETE {one}");
        web.call(&member, &delete, Value::Null).await.fails(403, "forbidden");
        web.call(&others, &delete, Value::Null).await.fails(404, "not_found");
        web.call(&owner, &delete, Value::Null).await.is(200);
        web.with_key(token, "GET /projects", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn only_an_owner_who_just_signed_in_makes_a_key_of_the_team() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let line = "POST /api-keys/for-team";
        let new = |more: Value| {
            let mut new = json!({ "team_id": team.id, "name": "CI", "permissions": ["*"] });
            new.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            new
        };
        let plain = || new(json!({}));
        for (person, status, code) in [
            (&team.admin, 403, "forbidden"),
            (&team.member, 403, "forbidden"),
            (&other.owner, 404, "not_found"),
        ] {
            let session = web.fresh_session(person).await;
            web.call(&session, line, plain()).await.fails(status, code);
        }
        let old = web.session(&team.owner).await;
        web.call(&old, line, plain()).await.fails(403, "sign_in_again");

        let owner = web.fresh_session(&team.owner).await;
        let theirs = web.session(&other.owner).await;
        let project = json!({ "team_id": other.id, "name": "Theirs" });
        let project = web.call(&theirs, "POST /projects", project).await.is(200)["id"].clone();
        let foreign = new(json!({ "project_id": project }));
        web.call(&owner, line, foreign).await.fails(404, "not_found");
        let over = new(json!({ "expires_at": 1 }));
        web.call(&owner, line, over).await.fails(400, "invalid");

        // Not even one that may do everything makes another, or a team that nobody owns.
        let made = web.call(&owner, line, plain()).await.is(200);
        let token = made["token"].as_str().unwrap();
        web.with_key(token, line, plain()).await.fails(409, "conflict");
        let key = json!({ "team_id": team.id, "name": "x", "permissions": ["*"] });
        web.with_key(token, "POST /api-keys", key).await.fails(409, "conflict");
        let message = web.with_key(token, "POST /teams", json!({ "name": "New" })).await;
        assert!(message.fails(409, "conflict").contains("belongs to no person"));

        // The time ends it like any other.
        let end = web.cx.clock.now_ms() + 1000;
        let short = web.call(&owner, line, new(json!({ "expires_at": end }))).await.is(200);
        let short = short["token"].as_str().unwrap();
        web.with_key(short, "GET /projects", Value::Null).await.is(200);
        team.clock.advance(Duration::from_secs(2));
        web.with_key(short, "GET /projects", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn who_removes_somebody_sees_which_keys_stop() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let member = web.session(&team.member).await;
        let key =
            json!({ "team_id": team.id, "name": "Deploys", "permissions": ["projects.read"] });
        web.call(&member, "POST /api-keys", key).await.is(200);
        let rows = members::Entity::find().filter(members::Column::UserId.eq(&team.member.id));
        let id = rows.one(db.read()).await.unwrap().unwrap().id;
        let owner = web.session(&team.owner).await;
        let plan = format!("DELETE /members/{id}?plan=true");
        let plan = web.call(&owner, &plan, Value::Null).await.is(200);
        let warning = plan["change"]["warnings"][0].as_str().unwrap();
        assert!(warning.contains("what uses them stops: Deploys."), "{warning}");
    })
    .await;
}

#[tokio::test]
async fn another_team_does_not_learn_about_a_key() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        let (id, _) = web.new_key(&owner, &team, json!(["*"])).await;
        for (line, body) in [
            ("GET /api-keys/", Value::Null),
            ("DELETE /api-keys/", Value::Null),
            ("PATCH /api-keys/", json!({ "name": "Mine" })),
        ] {
            let real = web.call(&stranger, &format!("{line}{id}"), body.clone()).await;
            let fake = web.call(&stranger, &format!("{line}key_none"), body).await;
            assert_eq!((real.status, &real.text), (404, &fake.text), "{line}");
        }
        let list = web.call(&stranger, "GET /api-keys", Value::Null).await.is(200);
        assert!(!list.to_string().contains(&id));

        let theirs = web.new_project(&owner, &team, "Shop").await;
        let new = |team: &str, project: Value| {
            json!({ "team_id": team, "name": "CI", "permissions": ["*"], "project_id": project })
        };
        web.call(&stranger, "POST /api-keys", new(&team.id, Value::Null))
            .await
            .fails(404, "not_found");
        web.call(&stranger, "POST /api-keys", new(&other.id, json!(theirs)))
            .await
            .fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn wrong_permissions_are_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        for wrong in [json!([]), json!(["projects"]), json!(["Projects.read"]), json!(["a.b.c"])] {
            let new = json!({ "team_id": team.id, "name": "CI", "permissions": wrong });
            let body = web.call(&owner, "POST /api-keys", new).await.is(400);
            assert_eq!(body["error"]["field"], "permissions", "{wrong}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_key_can_ask_what_it_is() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        // It works without any permission to read keys.
        let (id, key) = web.new_key(&owner, &team, json!(["deploys.create"])).await;
        let current = web.with_key(&key, "GET /api-keys/current", Value::Null).await.is(200);
        assert_eq!((&current["id"], &current["name"]), (&json!(id), &json!("CI")));
        web.call(&owner, "GET /api-keys/current", Value::Null).await.fails(404, "not_found");
        web.call("", "GET /api-keys/current", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

/// Waits for the write that a request leaves behind.
async fn last_use(db: &Db, id: &str, wanted: i64) {
    for _ in 0..200 {
        if row(db, id).await.unwrap().last_used_at == Some(wanted) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("last_used_at is {:?}, not {wanted}", row(db, id).await.unwrap().last_used_at);
}

#[tokio::test]
async fn the_last_use_is_saved_once_a_minute() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let (id, key) = web.new_key(&owner, &team, json!(["*"])).await;
        let first = web.cx.clock.now_ms();
        web.with_key(&key, "GET /projects", Value::Null).await.is(200);
        last_use(&db, &id, first).await;

        team.clock.advance(Duration::from_secs(59));
        web.with_key(&key, "GET /projects", Value::Null).await.is(200);
        tokio::time::sleep(Duration::from_millis(100)).await;
        last_use(&db, &id, first).await;

        team.clock.advance(Duration::from_secs(1));
        web.with_key(&key, "GET /projects", Value::Null).await.is(200);
        last_use(&db, &id, first + 60_000).await;
    })
    .await;
}

#[tokio::test]
async fn a_request_does_not_wait_until_its_use_is_saved() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let (id, key) = web.new_key(&owner, &team, json!(["*"])).await;
        let busy = db.begin_write().await.unwrap();
        let answer = web.with_key(&key, "GET /projects", Value::Null);
        tokio::time::timeout(Duration::from_secs(2), answer).await.unwrap().is(200);
        assert_eq!(row(&db, &id).await.unwrap().last_used_at, None);
        drop(busy);
        last_use(&db, &id, web.cx.clock.now_ms()).await;
    })
    .await;
}

#[tokio::test]
async fn a_key_for_an_ai_says_so_and_stays_one() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let new = json!({ "team_id": team.id, "name": "AI", "permissions": ["*"], "for_ai": true });
        let (id, key) = web.new_key_with(&owner, new).await;
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(events.last().unwrap().after.as_ref().unwrap().0["for_ai"], true);

        let edit = json!({ "name": "Mine", "for_ai": false });
        web.call(&owner, &format!("PATCH /api-keys/{id}"), edit).await.fails(400, "invalid");
        let current = web.with_key(&key, "GET /api-keys/current", Value::Null).await.is(200);
        assert_eq!(current["for_ai"], true);
        // It asks first, without saying that it is an AI. Also before it deletes a key.
        let (ordinary, _) = web.new_key(&owner, &team, json!(["*"])).await;
        for line in [format!("DELETE /projects/{project}"), format!("DELETE /api-keys/{ordinary}")]
        {
            web.with_key(&key, &line, Value::Null).await.is(202);
        }
        let line = format!("GET /api-keys/{ordinary}");
        assert_eq!(web.call(&owner, &line, Value::Null).await.is(200)["for_ai"], false);
    })
    .await;
}
