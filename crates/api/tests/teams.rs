//! Teams, members, roles, invites and limits over HTTP. What each change checks is tested in
//! `crates/actions/src/areas/teams/tests.rs`.
mod common;

use common::Web;
use podnest_actions::{ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER, testing::Team};
use podnest_db::{
    Db,
    entities::users,
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter},
    testing::both,
};
use serde_json::{Value, json};

async fn sql(db: &Db, text: &str) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(text).await.unwrap();
    tx.commit().await.unwrap();
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a text: {value}"))
}

fn names<'a>(page: &'a Value, field: &str) -> Vec<&'a str> {
    page["items"].as_array().unwrap().iter().map(|item| text(&item[field])).collect()
}

/// Invites someone and returns the token of the link.
async fn invite(web: &Web, cookie: &str, new: Value) -> String {
    let made = web.call(cookie, "POST /invites", new).await.is(200);
    let url = text(&made["url"]);
    let token = url.strip_prefix("https://deploy.example.com/invite?token=").expect(url);
    assert!(token.len() > 40, "{token}");
    token.to_owned()
}

#[tokio::test]
async fn a_team_is_made_renamed_and_deleted() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let stranger = web.session(&other.owner).await;
        let new = json!({ "name": "Client" });
        web.call(&member, "POST /teams", new.clone()).await.fails(403, "forbidden");
        web.call(&stranger, "POST /teams", new.clone()).await.fails(404, "not_found");
        let made = web.call(&owner, "POST /teams", new).await.is(200);
        let line = format!("/teams/{}", text(&made["id"]));

        let edit = json!({ "name": "Client B", "colors": { "accent": "#ff8800" } });
        web.call(&owner, &format!("PATCH {line}"), edit).await.is(200);
        let read = web.call(&owner, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!((&read["name"], &read["slug"]), (&json!("Client B"), &json!("client")));
        // `null` removes, and what is missing stays.
        web.call(&owner, &format!("PATCH {line}"), json!({ "colors": null })).await.is(200);
        let read = web.call(&owner, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!((&read["name"], &read["colors"]), (&json!("Client B"), &Value::Null));

        web.call(&member, &format!("GET {line}"), Value::Null).await.fails(404, "not_found");
        web.call(&owner, &format!("DELETE {line}"), Value::Null).await.is(200);
        web.call(&owner, &format!("GET {line}"), Value::Null).await.fails(404, "not_found");
        let first = format!("DELETE /teams/{}", team.id);
        web.call(&owner, &first, Value::Null).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn people_see_their_own_teams_and_the_owner_of_the_install_all() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        for (person, expected) in [
            (&team.owner, vec!["team", "other"]),
            (&team.admin, vec!["team"]),
            (&team.member, vec!["team"]),
            (&other.owner, vec!["other"]),
        ] {
            let cookie = web.session(person).await;
            let list = web.call(&cookie, "GET /teams", Value::Null).await.is(200);
            assert_eq!(names(&list, "name"), expected);
        }
        // Seeing that a team exists is all: its people stay its own business.
        let owner = web.session(&team.owner).await;
        let list = web.call(&owner, "GET /members", Value::Null).await.is(200);
        assert_eq!(names(&list, "team_id"), [&*team.id; 3]);
    })
    .await;
}

#[tokio::test]
async fn members_are_listed_and_changed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let admin = web.session(&team.admin).await;
        let project = web.new_project(&admin, &team, "Shop").await;
        let line = format!("GET /members?team_id={}", team.id);
        let list = web.call(&admin, &line, Value::Null).await.is(200);
        let member = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|member| member["user_id"] == *team.member.id)
            .unwrap();
        assert_eq!(member["email"], "role_member@team.example");
        let line = format!("/members/{}", text(&member["id"]));

        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &format!("GET {line}"), Value::Null).await.fails(404, "not_found");
        let owner_role = json!({ "role_id": ROLE_OWNER });
        web.call(&admin, &format!("PATCH {line}"), owner_role).await.fails(403, "forbidden");
        let narrow = json!({ "project_id": project });
        web.call(&admin, &format!("PATCH {line}"), narrow).await.is(200);
        let read = web.call(&admin, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!((&read["project_id"], &read["role_id"]), (&json!(project), &json!(ROLE_MEMBER)));
        // Someone with a role for one project still sees their team, and not everyone in it.
        let cookie = web.session(&team.member).await;
        let teams = web.call(&cookie, "GET /teams", Value::Null).await.is(200);
        assert_eq!(names(&teams, "id"), [&*team.id]);
        let people = web.call(&cookie, "GET /members", Value::Null).await.is(200);
        assert_eq!(names(&people, "user_id"), [&*team.member.id]);

        let more = json!({ "team_id": team.id, "user_id": team.member.id, "role_id": ROLE_MEMBER });
        web.call(&admin, "POST /members", more).await.is(200);
        web.call(&admin, &format!("PATCH {line}"), json!({ "project_id": null }))
            .await
            .fails(409, "conflict");
        web.call(&admin, &format!("DELETE {line}"), Value::Null).await.is(200);
        web.call(&admin, &format!("GET {line}"), Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn own_roles_are_listed_beside_the_built_in_ones() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let new = json!({
            "team_id": team.id, "name": "Tester", "permissions": ["logs.read", "*.read", "*.read"],
        });
        let admin = web.session(&team.admin).await;
        web.call(&admin, "POST /roles", new.clone()).await.fails(403, "forbidden");
        let made = web.call(&owner, "POST /roles", new).await.is(200);
        let line = format!("/roles/{}", text(&made["id"]));
        let read = web.call(&admin, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!(read["permissions"], json!(["*.read", "logs.read"]));
        let mut list = web.call(&owner, "GET /roles", Value::Null).await.is(200);
        list["items"].as_array_mut().unwrap().sort_by_key(|role| role["name"].to_string());
        assert_eq!(names(&list, "name"), ["Admin", "Member", "Owner", "Tester"]);

        let stranger = web.session(&other.owner).await;
        let theirs = web.call(&stranger, "GET /roles", Value::Null).await.is(200);
        assert_eq!(theirs["items"].as_array().unwrap().len(), 3);
        web.call(&stranger, &format!("GET {line}"), Value::Null).await.fails(404, "not_found");
        web.call(&owner, &format!("PATCH {line}"), json!({ "name": "QA" })).await.is(200);
        web.call(&owner, &format!("DELETE {line}"), Value::Null).await.is(200);
        web.call(&owner, "DELETE /roles/role_member", Value::Null).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn someone_new_joins_with_an_invite() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let admin = web.session(&team.admin).await;
        let new = json!({ "team_id": team.id, "email": " New@B.example ", "role_id": ROLE_MEMBER });
        let token = invite(&web, &admin, new).await;
        let list = web.call(&admin, "GET /invites", Value::Null).await;
        assert!(!list.text.contains(&token) && !list.text.contains("token"), "{}", list.text);
        assert_eq!(names(&list.is(200), "email"), ["new@b.example"]);

        let look = web.call("", "POST /sign-in/invite/check", json!({ "token": token })).await;
        assert_eq!(
            look.is(200),
            json!({ "team": "team", "email": "new@b.example", "role": "Member", "ends_at": null })
        );
        let join = |password: &str| json!({ "token": token, "name": "New", "password": password });
        web.call("", "POST /sign-in/invite", join("short")).await.fails(400, "invalid");
        web.call("", "POST /sign-in/invite", json!({ "token": token })).await.fails(400, "invalid");
        let joined = web.call("", "POST /sign-in/invite", join("a long password")).await;
        assert_eq!(joined.status, 200, "{}", joined.text);
        let cookie = joined.cookie.unwrap();
        assert!(cookie.contains("HttpOnly"));
        let me = web.call(cookie.split(';').next().unwrap(), "GET /me", Value::Null).await.is(200);
        assert_eq!(
            (&me["email"], &me["teams"][0]["role"]),
            (&json!("new@b.example"), &json!("Member"))
        );
        // Joining signs in like every other way does.
        let list = web.call(&admin, "GET /audit-events", Value::Null).await.is(200);
        assert_eq!(names(&list, "action")[..2], ["sign_in", "invites.accept"]);
        let sign_in = json!({ "email": "new@b.example", "password": "a long password" });
        web.call("", "POST /sign-in", sign_in).await.is(200);

        for line in ["POST /sign-in/invite", "POST /sign-in/invite/check"] {
            web.call("", line, join("a long password")).await.fails(404, "not_found");
        }
        let list = web.call(&admin, "GET /invites", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn a_freelancer_is_out_after_their_last_day() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.fresh_session(&team.owner).await;
        web.new_project(&owner, &team, "Shop").await;
        let end = web.cx.clock.now_ms() + 60_000;
        let new = json!({
            "team_id": team.id, "email": "new@b.example", "role_id": ROLE_MEMBER, "ends_at": end,
        });
        let token = invite(&web, &owner, new).await;
        let list = web.call(&owner, "GET /invites", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["ends_at"], end);
        let look = web.call("", "POST /sign-in/invite/check", json!({ "token": token })).await;
        assert_eq!(look.is(200)["ends_at"], end);
        let join = json!({ "token": token, "name": "New", "password": "a long password" });
        let cookie = web.call("", "POST /sign-in/invite", join).await.cookie.unwrap();
        let cookie = cookie.split(';').next().unwrap();
        let projects = web.call(cookie, "GET /projects", Value::Null).await.is(200);
        assert_eq!(names(&projects, "name"), ["Shop"]);

        team.clock.advance(std::time::Duration::from_secs(60));
        let projects = web.call(cookie, "GET /projects", Value::Null).await.is(200);
        assert_eq!(projects["items"], json!([]));
        let me = web.call(cookie, "GET /me", Value::Null).await.is(200);
        assert_eq!(me["teams"], json!([]));

        // The same session works again as soon as the end is taken away.
        let list = web.call(&owner, "GET /members", Value::Null).await.is(200);
        let all = list["items"].as_array().unwrap();
        let member = all.iter().find(|member| member["email"] == "new@b.example").unwrap();
        assert_eq!(member["ends_at"], end);
        let line = format!("PATCH /members/{}", member["id"].as_str().unwrap());
        web.call(&owner, &line, json!({ "ends_at": null })).await.is(200);
        let projects = web.call(cookie, "GET /projects", Value::Null).await.is(200);
        assert_eq!(names(&projects, "name"), ["Shop"]);
    })
    .await;
}

#[tokio::test]
async fn an_invite_is_no_way_into_an_account_that_exists() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let email = "role_member@other.example";
        let new = json!({ "team_id": team.id, "email": email, "role_id": ROLE_ADMIN });
        let token = invite(&web, &owner, new).await;
        let join = json!({ "token": token, "name": "Me", "password": "a long password" });
        // Whoever sent the invite has the link too, and must not learn that this account exists.
        let look = web.call("", "POST /sign-in/invite/check", join.clone()).await.is(200);
        assert_eq!(
            look,
            json!({ "team": "team", "email": email, "role": "Admin", "ends_at": null })
        );

        let refused = web.call("", "POST /sign-in/invite", join.clone()).await;
        assert!(refused.cookie.is_none());
        refused.fails(409, "conflict");
        // Nor can anyone else use it who gets hold of the link.
        let someone = web.session(&other.admin).await;
        web.call(&someone, "POST /sign-in/invite", join.clone()).await.fails(409, "conflict");
        let hash = users::Entity::find().filter(users::Column::PasswordHash.is_not_null());
        assert_eq!(hash.count(db.read()).await.unwrap(), 0);

        let invited = web.session(&other.member).await;
        web.call(&invited, "POST /sign-in/invite", json!({ "token": token })).await.is(200);
        let me = web.call(&invited, "GET /me", Value::Null).await.is(200);
        assert_eq!(me["teams"].as_array().unwrap().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn someone_who_was_removed_cannot_come_back_with_another_invite() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let admin = web.session(&team.admin).await;
        let project = web.new_project(&admin, &team, "Shop").await;
        let mut new = json!({ "team_id": team.id, "email": "a@b.example", "role_id": ROLE_MEMBER });
        let whole_team = invite(&web, &admin, new.clone()).await;
        new["project_id"] = json!(project);
        let one_project = invite(&web, &admin, new.clone()).await;
        new["email"] = json!("other@b.example");
        let for_other = invite(&web, &admin, new).await;

        let join = json!({ "token": one_project, "name": "A", "password": "a long password" });
        let joined = web.call("", "POST /sign-in/invite", join).await;
        let cookie = joined.cookie.clone().unwrap();
        let cookie = cookie.split(';').next().unwrap();
        let user = joined.is(200)["user_id"].clone();
        let list = web.call(&admin, "GET /members", Value::Null).await.is(200);
        let items = list["items"].as_array().unwrap();
        let member = items.iter().find(|item| item["user_id"] == user).unwrap();
        let line = format!("DELETE /members/{}", text(&member["id"]));
        let shown = web.call(&admin, &format!("{line}?plan=true"), Value::Null).await;
        assert!(shown.text.contains("open invites"), "{}", shown.text);
        web.call(&admin, &line, Value::Null).await.is(200);

        let again = json!({ "token": whole_team });
        web.call(cookie, "POST /sign-in/invite", again).await.fails(404, "not_found");
        let look = json!({ "token": for_other });
        web.call("", "POST /sign-in/invite/check", look).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_team_with_company_login_takes_no_new_passwords() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let new = json!({ "team_id": team.id, "email": "a@b.example", "role_id": ROLE_MEMBER });
        let token = invite(&web, &owner, new).await;
        sql(&db, "UPDATE teams SET require_sso = TRUE").await;
        let join = json!({ "token": token, "name": "A", "password": "a long password" });
        web.call("", "POST /sign-in/invite", join).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_invite_that_is_too_old_can_still_be_seen() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let new = json!({
            "team_id": team.id, "email": "late@example.com", "role_id": ROLE_MEMBER,
        });
        let admin = web.session(&team.admin).await;
        let token = invite(&web, &admin, new.clone()).await;
        team.clock.advance(std::time::Duration::from_secs(8 * 24 * 60 * 60));
        let admin = web.session(&team.admin).await;
        let list = web.call(&admin, "GET /invites", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        let list = web.call(&admin, "GET /invites?expired=true", Value::Null).await.is(200);
        assert_eq!(names(&list, "email"), ["late@example.com"]);
        let look = json!({ "token": token });
        web.call("", "POST /sign-in/invite/check", look).await.fails(404, "not_found");
        // A new link takes its place.
        invite(&web, &admin, new).await;
        let list = web.call(&admin, "GET /invites?expired=true", Value::Null).await.is(200);
        assert_eq!(names(&list, "email"), ["late@example.com"]);
    })
    .await;
}

#[tokio::test]
async fn an_invite_that_was_taken_back_stops_working() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let admin = web.session(&team.admin).await;
        let new = json!({ "team_id": team.id, "email": "a@b.example", "role_id": ROLE_MEMBER });
        let shown = web.call(&admin, "POST /invites?plan=true", new.clone()).await;
        assert!(!shown.text.contains("token"), "{}", shown.text);
        let token = invite(&web, &admin, new.clone()).await;
        let list = web.call(&admin, "GET /invites", Value::Null).await.is(200);
        let line = format!("DELETE /invites/{}", names(&list, "id")[0]);
        web.call(&admin, &line, Value::Null).await.is(200);
        let look = json!({ "token": token });
        web.call("", "POST /sign-in/invite/check", look).await.fails(404, "not_found");

        let wrong = json!({ "team_id": team.id, "email": "nobody", "role_id": ROLE_MEMBER });
        web.call(&admin, "POST /invites", wrong).await.fails(400, "invalid");
        let member = web.session(&team.member).await;
        web.call(&member, "POST /invites", new).await.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn limits_are_read_by_the_team_and_set_by_the_owner_of_the_install() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let theirs = web.session(&other.owner).await;
        let project = web.new_project(&theirs, &other, "Shop").await;
        let new = |scope: &str, id: &str| {
            json!({
                "scope_type": scope, "scope_id": id, "memory_mb": 1024,
            })
        };
        web.call(&theirs, "POST /limits", new("team", &other.id)).await.fails(404, "not_found");
        let made = web.call(&owner, "POST /limits", new("team", &other.id)).await.is(200);
        let line = format!("/limits/{}", text(&made["id"]));
        web.call(&theirs, "POST /limits", new("project", &project)).await.is(200);

        let list = web.call(&theirs, "GET /limits", Value::Null).await.is(200);
        assert_eq!(names(&list, "scope_type"), ["team", "project"]);
        // The owner of the install sees the limits that they set, and not what is inside a team.
        let list = web.call(&owner, "GET /limits", Value::Null).await.is(200);
        assert_eq!(names(&list, "scope_type"), ["team"]);
        let member = web.session(&team.member).await;
        let list = web.call(&member, "GET /limits", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        web.call(&member, &format!("GET {line}"), Value::Null).await.fails(404, "not_found");

        let raise = json!({ "memory_mb": 4096 });
        web.call(&theirs, &format!("PATCH {line}"), raise.clone()).await.fails(404, "not_found");
        web.call(&owner, &format!("PATCH {line}"), json!({ "services_max": 3 })).await.is(200);
        web.call(&owner, &format!("PATCH {line}"), raise).await.is(200);
        let read = web.call(&theirs, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!((&read["memory_mb"], &read["services_max"]), (&json!(4096), &json!(3)));
        web.call(&owner, &format!("PATCH {line}"), json!({ "memory_mb": null })).await.is(200);
        let read = web.call(&theirs, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!((&read["memory_mb"], &read["services_max"]), (&Value::Null, &json!(3)));
        web.call(&owner, &format!("DELETE {line}"), Value::Null).await.is(200);
    })
    .await;
}
