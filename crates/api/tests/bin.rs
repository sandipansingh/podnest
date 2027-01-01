//! What is in the bin, and who sees it.
mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::{Db, sea_orm::ConnectionTrait, testing::both};
use serde_json::{Value, json};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

async fn sql(db: &Db, text: &str) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(text).await.unwrap();
    tx.commit().await.unwrap();
}

/// A project with a second environment and one service with a volume.
async fn project(web: &Web, cookie: &str, team: &Team, name: &str) -> String {
    let id = web.new_project(cookie, team, name).await;
    sql(
        &web.cx.db,
        &format!(
            "INSERT INTO environments (id, project_id, name, kind) \
             VALUES ('env_{name}', '{id}', 'staging', 'standard'); \
             INSERT INTO services (id, environment_id, server_id, kind, name, slug) \
             VALUES ('svc_{name}', 'env_{name}', 'srv_local', 'app', 'web', '{name}'); \
             INSERT INTO volumes (id, service_id, name, mount_path, kind) \
             VALUES ('vol_{name}', 'svc_{name}', 'data', '/data', 'volume')"
        ),
    )
    .await;
    id
}

async fn bin(web: &Web, cookie: &str) -> Vec<Value> {
    let page = web.call(cookie, "GET /bin", Value::Null).await.is(200);
    page["items"].as_array().unwrap().clone()
}

fn ids(items: &[Value]) -> Vec<&str> {
    items.iter().map(|item| item["id"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn the_bin_shows_what_was_deleted_and_when_it_is_gone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        assert!(bin(&web, &owner).await.is_empty());
        let id = project(&web, &owner, &team, "shop").await;
        web.call(&owner, &format!("DELETE /projects/{id}"), Value::Null).await.is(200);
        let now = web.cx.clock.now_ms();
        // Its service and volume went with it and come back with it, so they are not listed.
        assert_eq!(
            bin(&web, &owner).await,
            [json!({
                "id": id, "kind": "project", "name": "shop",
                "deleted_at": now, "purged_at": now + 7 * DAY_MS, "first": null,
            })]
        );
        web.call("", "GET /bin", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn every_kind_is_listed_newest_first_and_page_by_page() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        for name in ["a", "b", "c", "d"] {
            project(&web, &owner, &team, name).await;
        }
        let now = web.cx.clock.now_ms();
        sql(
            &db,
            &format!(
                "UPDATE volumes SET deleted_at = {now} - 3 WHERE id = 'vol_a'; \
                 UPDATE services SET deleted_at = {now} - 1 WHERE id = 'svc_b'; \
                 UPDATE volumes SET deleted_at = {now} - 1 WHERE id = 'vol_b'; \
                 UPDATE environments SET deleted_at = {now} - 1 WHERE id = 'env_c'; \
                 UPDATE projects SET deleted_at = {now} WHERE name = 'd'; \
                 UPDATE services SET deleted_at = {now} - 9 WHERE id = 'svc_d'"
            ),
        )
        .await;
        let all = bin(&web, &owner).await;
        let kinds: Vec<_> = all.iter().map(|item| item["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["project", "service", "environment", "volume", "service"]);
        assert_eq!(ids(&all)[1..], ["svc_b", "env_c", "vol_a", "svc_d"]);

        let (mut seen, mut line) = (Vec::new(), "GET /bin?limit=1".to_owned());
        for _ in 0..5 {
            let page = web.call(&owner, &line, Value::Null).await.is(200);
            seen.extend(page["items"].as_array().unwrap().clone());
            match page["next"].as_str() {
                Some(next) => line = format!("GET /bin?limit=1&after={next}"),
                None => break,
            }
        }
        assert_eq!(seen, all);
        web.call(&owner, "GET /bin?after=nonsense", Value::Null).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn the_bin_shows_only_what_the_person_may_see() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let mine = project(&web, &owner, &team, "mine").await;
        let hidden = project(&web, &owner, &team, "hidden").await;
        for id in [&mine, &hidden] {
            web.call(&owner, &format!("DELETE /projects/{id}"), Value::Null).await.is(200);
        }
        let stranger = web.session(&other.owner).await;
        assert!(bin(&web, &stranger).await.is_empty());
        let member = web.session(&team.member).await;
        assert_eq!(bin(&web, &member).await.len(), 2);
        sql(
            &db,
            &format!(
                "UPDATE members SET project_id = '{mine}' WHERE user_id = '{}'",
                team.member.id
            ),
        )
        .await;
        assert_eq!(ids(&bin(&web, &member).await), [&*mine]);

        // The same for things inside a project.
        sql(
            &db,
            "UPDATE projects SET deleted_at = NULL; UPDATE environments SET deleted_at = NULL; \
             UPDATE volumes SET deleted_at = NULL",
        )
        .await;
        assert_eq!(ids(&bin(&web, &member).await), ["svc_mine"]);
        assert_eq!(bin(&web, &owner).await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn something_comes_back_from_the_bin() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        let id = project(&web, &owner, &team, "shop").await;
        let restore = format!("POST /bin/{id}/restore");
        web.call(&owner, &restore, Value::Null).await.fails(404, "not_found");

        // Twice, so the newest deletion must be the one that is taken back.
        for _ in 0..2 {
            web.call(&owner, &format!("DELETE /projects/{id}"), Value::Null).await.is(200);
            let member = web.session(&team.member).await;
            web.call(&member, &restore, Value::Null).await.fails(403, "forbidden");
            // Someone from another team does not learn that it exists.
            let stranger = web.session(&other.owner).await;
            let real = web.call(&stranger, &restore, Value::Null).await;
            let fake = web.call(&stranger, "POST /bin/prj_none/restore", Value::Null).await;
            assert_eq!((real.status, real.text), (404, fake.text));

            let shown = web.call(&owner, &format!("{restore}?plan=true"), Value::Null).await;
            assert_eq!(shown.is(200)["change"]["after"]["in_bin"], false);
            assert_eq!(ids(&bin(&web, &owner).await), [&*id]);

            let done = web.call(&owner, &restore, Value::Null).await.is(200);
            assert_eq!(done["id"], json!(id));
            assert!(bin(&web, &owner).await.is_empty());
            web.call(&owner, &format!("GET /projects/{id}"), Value::Null).await.is(200);
            web.call(&owner, &restore, Value::Null).await.fails(404, "not_found");
        }
        let line = "GET /audit-events?action=projects.restore";
        let list = web.call(&owner, line, Value::Null).await.is(200);
        assert_eq!(list["items"].as_array().unwrap().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn an_older_deletion_does_not_get_in_the_way() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "shop").await;
        let delete =
            async || web.call(&owner, &format!("DELETE /projects/{id}"), Value::Null).await.is(200);
        delete().await;
        // Not through the bin, so the first deletion is never marked as undone.
        let again = podnest_actions::areas::projects::RestoreProject { id: id.clone() };
        podnest_actions::run(&web.cx, &team.owner, again).await.unwrap();
        let last = delete().await;
        let restore = format!("POST /bin/{id}/restore");
        web.call(&owner, &restore, Value::Null).await.is(200);
        let line = format!("GET /audit-events?target_id={id}&limit=1");
        let list = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(list["items"][0]["undo_of"], last["audit_event_id"]);
        web.call(&owner, &restore, Value::Null).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn only_what_was_in_the_bin_comes_back_from_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let new = json!({ "name": "Second", "host": "203.0.113.7", "username": "root" });
        let made = web.call(&owner, "POST /servers", new).await.is(200);
        let id = made["id"].as_str().unwrap();
        let line = format!("DELETE /servers/{id}");
        let done = web.call(&owner, &line, Value::Null).await.is(200);
        // This has an undo that is called restore too.
        let restore = format!("POST /bin/{id}/restore");
        web.call(&owner, &restore, Value::Null).await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn what_was_deleted_before_its_project_is_listed_with_what_comes_back_first() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let id = project(&web, &owner, &team, "shop").await;
        let delete = async |what: String| {
            // Each at its own time, as when a person does it.
            let service = "UPDATE volumes SET deleted_at = deleted_at - 1; \
                           UPDATE services SET deleted_at = deleted_at - 1; \
                           UPDATE environments SET deleted_at = deleted_at - 1";
            sql(&db, service).await;
            web.call(&owner, &format!("DELETE {what}"), Value::Null).await.is(200);
        };
        delete("/services/svc_shop".into()).await;
        assert_eq!(bin(&web, &owner).await[0]["first"], Value::Null);
        delete("/environments/env_shop".into()).await;
        let environment = json!({ "id": "env_shop", "kind": "environment", "name": "staging" });
        let all = bin(&web, &owner).await;
        assert_eq!(ids(&all), ["env_shop", "svc_shop"]);
        assert_eq!(all[1]["first"], environment);
        // The volume went with its app, and is not listed.
        delete(format!("/projects/{id}")).await;
        let all = bin(&web, &owner).await;
        assert_eq!(ids(&all), [&*id, "env_shop", "svc_shop"]);
        let first = json!({ "id": id, "kind": "project", "name": "shop" });
        assert_eq!([&all[0]["first"], &all[1]["first"]], [&Value::Null, &first]);
        assert_eq!(all[2]["first"], first);

        // One after the other, each can come back.
        web.call(&owner, "POST /bin/svc_shop/restore", Value::Null).await.fails(409, "conflict");
        for (item, next) in [(&*id, environment), ("env_shop", Value::Null)] {
            web.call(&owner, &format!("POST /bin/{item}/restore"), Value::Null).await.is(200);
            assert_eq!(bin(&web, &owner).await.last().unwrap()["first"], next);
        }
        web.call(&owner, "POST /bin/svc_shop/restore", Value::Null).await.is(200);
        assert!(bin(&web, &owner).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn who_may_not_see_the_project_does_not_learn_its_name() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let id = project(&web, &owner, &team, "secret").await;
        sql(
            &db,
            &format!(
                "UPDATE services SET deleted_at = 5; UPDATE environments SET deleted_at = 9; \
                 UPDATE projects SET deleted_at = 9; \
                 UPDATE members SET environment_id = 'env_secret' WHERE user_id = '{}'",
                team.member.id
            ),
        )
        .await;
        let member = web.session(&team.member).await;
        let all = bin(&web, &member).await;
        assert_eq!(ids(&all), ["svc_secret"]);
        assert_eq!(all[0]["first"], json!({ "id": id, "kind": "project", "name": null }));
    })
    .await;
}

#[tokio::test]
async fn the_volume_from_before_an_update_of_a_database_is_not_listed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        project(&web, &owner, &team, "shop").await;
        sql(&db, "UPDATE volumes SET deleted_at = 5").await;
        assert_eq!(ids(&bin(&web, &owner).await), ["vol_shop"]);
        sql(&db, "UPDATE services SET kind = 'database'").await;
        assert!(bin(&web, &owner).await.is_empty());
        sql(&db, "UPDATE services SET deleted_at = 9").await;
        assert_eq!(ids(&bin(&web, &owner).await), ["svc_shop"]);
    })
    .await;
}
