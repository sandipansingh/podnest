//! Deleting one's own account, and one that is in no team any more.

mod common;

use common::Web;
use podnest_actions::{ROLE_MEMBER, ROLE_OWNER, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    entities::{api_keys, members, scim_users, users},
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

const MEMBER: &str = "role_member@team.example";
const NEW: &str = "new@example.com";

async fn delete(web: &Web, cookie: &str, path: &str) -> common::Reply {
    web.call(cookie, &format!("DELETE {path}"), Value::Null).await
}

async fn members_of(web: &Web) -> Vec<members::Model> {
    members::Entity::find().all(web.cx.db.read()).await.unwrap()
}

#[tokio::test]
async fn somebody_deletes_their_own_account() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (old, member) =
            (web.session(&team.member).await, web.fresh_session(&team.member).await);
        let project = json!({ "team_id": team.id, "name": "Mine" });
        let done = web.call(&owner, "POST /projects", project).await.is(200);
        assert!(done["id"].is_string());
        let key = json!({ "team_id": team.id, "name": "mine", "permissions": ["projects.read"] });
        web.call(&member, "POST /api-keys", key).await.is(200);
        // An open invite of this team, and one of a team that they are not in.
        let other = Team::add(&web.cx, "other").await;
        let invite = |id: &str| json!({ "team_id": id, "email": NEW, "role_id": ROLE_MEMBER });
        web.call(&owner, "POST /invites", invite(&team.id)).await.is(200);
        let others = web.session(&other.owner).await;
        let made = web.call(&others, "POST /invites", invite(&other.id)).await.is(200);
        let email = Set(NEW.to_owned());
        change(&web, &team.member.id, users::ActiveModel { email, ..Default::default() }).await;

        delete(&web, &old, "/me").await.fails(403, "sign_in_again");
        let plan = delete(&web, &member, "/me?plan=true").await.is(200);
        assert_eq!(plan["change"]["before"]["email"], NEW);
        web.call(&old, "GET /me", Value::Null).await.is(200);
        delete(&web, &member, "/me").await.is(200);

        for session in [&old, &member] {
            web.call(session, "GET /me", Value::Null).await.fails(401, "signed_out");
        }
        let keys = api_keys::Entity::find().all(web.cx.db.read()).await.unwrap();
        assert!(keys.iter().all(|key| key.user_id.as_ref() != Some(&team.member.id)));
        assert!(members_of(&web).await.iter().all(|row| row.user_id != team.member.id));
        let open = web.call(&owner, "GET /invites", Value::Null).await.is(200);
        assert_eq!(open["items"], json!([]));

        // What they did is still there, and who they were.
        let history = web.call(&owner, "GET /audit-events", Value::Null).await.is(200);
        let events = history["items"].as_array().unwrap();
        let gone = events.iter().find(|event| event["action"] == "me.delete").unwrap();
        assert_eq!(gone["before"]["email"], NEW);
        assert_eq!(gone["actor_id"], team.member.id);
        let undo = format!("POST /audit-events/{}/undo", gone["id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.fails(409, "conflict");

        // The same email can join again, as a new account.
        let token = made["url"].as_str().unwrap().split_once("token=").unwrap().1;
        let join = json!({ "token": token, "name": "New", "password": "a new long password" });
        web.call("", "POST /sign-in/invite", join).await.is(200);
        web.call(&owner, "POST /invites", invite(&team.id)).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn the_last_owner_of_a_team_stays() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.fresh_session(&team.owner).await;
        let why = delete(&web, &owner, "/me").await.fails(409, "conflict");
        assert!(why.contains("last Owner of the team"), "{why}");
        web.call(&owner, "GET /me", Value::Null).await.is(200);

        // Another Owner who is switched off does not count.
        let rows = members_of(&web).await;
        let admin = rows.iter().find(|row| row.user_id == team.admin.id).unwrap();
        let change = format!("PATCH /members/{}", admin.id);
        web.call(&owner, &change, json!({ "role_id": ROLE_OWNER })).await.is(200);
        switch(&web, &team.admin.id, Some(1)).await;
        delete(&web, &owner, "/me").await.fails(409, "conflict");
        switch(&web, &team.admin.id, None).await;
        delete(&web, &owner, "/me").await.is(200);
        web.call(&owner, "GET /me", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

async fn switch(web: &Web, user_id: &str, disabled_at: Option<i64>) {
    let disabled_at = Set(disabled_at);
    change(web, user_id, users::ActiveModel { disabled_at, ..Default::default() }).await;
}

async fn change(web: &Web, user_id: &str, new: users::ActiveModel) {
    let tx = web.cx.db.begin_write().await.unwrap();
    let user = users::ActiveModel { id: Set(user_id.to_owned()), ..new };
    users::Entity::update(user).exec(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn only_the_owner_of_the_install_deletes_who_is_in_no_team() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.fresh_session(&team.owner).await;
        let path = format!("/people/{}", team.member.id);
        let list = "GET /people/without-team";
        assert_eq!(web.call(&owner, list, Value::Null).await.is(200)["items"], json!([]));
        let why = delete(&web, &owner, &path).await.fails(409, "conflict");
        assert!(why.contains("still in a team"), "{why}");

        let rows = members_of(&web).await;
        let row = rows.iter().find(|row| row.user_id == team.member.id).unwrap();
        let removed = delete(&web, &owner, &format!("/members/{}", row.id)).await.is(200);
        let left = web.call(&owner, list, Value::Null).await.is(200);
        assert_eq!(left["items"].as_array().unwrap().len(), 1);
        assert_eq!(left["items"][0]["email"], MEMBER);

        for (who, status, code) in
            [(&team.admin, 403, "forbidden"), (&other.owner, 404, "not_found")]
        {
            let cookie = web.fresh_session(who).await;
            web.call(&cookie, list, Value::Null).await.fails(status, code);
            delete(&web, &cookie, &path).await.fails(status, code);
        }
        let old = web.session(&team.owner).await;
        delete(&web, &old, &path).await.fails(403, "sign_in_again");
        delete(&web, &owner, &path).await.is(200);
        delete(&web, &owner, &path).await.fails(404, "not_found");
        assert_eq!(web.call(&owner, list, Value::Null).await.is(200)["items"], json!([]));

        // Nobody can be brought back into the team without an account.
        let undo =
            format!("POST /audit-events/{}/undo", removed["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn an_account_of_a_company_stays() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let tx = web.cx.db.begin_write().await.unwrap();
        scim_users::Entity::insert(scim_users::ActiveModel {
            id: Set(new_id("scu")),
            team_id: Set(team.id.clone()),
            user_id: Set(team.member.id.clone()),
            user_name: Set("member".to_owned()),
            email: Set(MEMBER.to_owned()),
            created_account: Set(false),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let member = web.fresh_session(&team.member).await;
        let why = delete(&web, &member, "/me").await.fails(409, "conflict");
        assert!(why.contains("company"), "{why}");

        let rows = members_of(&web).await;
        let row = rows.iter().find(|row| row.user_id == team.member.id).unwrap();
        let owner = web.fresh_session(&team.owner).await;
        delete(&web, &owner, &format!("/members/{}", row.id)).await.is(200);
        let list = web.call(&owner, "GET /people/without-team", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        delete(&web, &owner, &format!("/people/{}", team.member.id)).await.fails(409, "conflict");
    })
    .await;
}
