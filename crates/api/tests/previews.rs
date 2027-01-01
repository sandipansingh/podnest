//! What people see of previews, and what they may do. Whole pull requests are tested in
//! `crates/engine/tests/previews.rs`.

mod common;

use common::Web;
use podnest_actions::{
    Actor,
    areas::previews::{self, Pull, UpdatePreview},
    run,
    testing::Team,
};
use podnest_db::{
    Db,
    entities::{connections, deploys, environments},
    kinds::ConnectionKind,
    sea_orm::{ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter},
    testing::both,
};
use serde_json::{Value, json};

const ONE: &str = "1111111111111111111111111111111111111111";
const TWO: &str = "2222222222222222222222222222222222222222";

struct Shop {
    web: Web,
    team: Team,
    owner: String,
    member: String,
    app: String,
    connection: connections::Model,
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let project = web.new_project(&owner, &team, "Shop").await;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(web.cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let connection = connections::Model {
            id: "con_1".into(),
            team_id: team.id.clone(),
            kind: ConnectionKind::Git,
            provider: "gitea".into(),
            name: "Git".into(),
            settings_sealed: "x".to_owned().into(),
            status: "ok".into(),
        };
        let tx = web.cx.db.begin_write().await.unwrap();
        let row = connection.clone().into_active_model();
        connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let new = json!({
            "environment_id": environment, "kind": "app", "name": "Shop",
            "source": { "kind": "git", "connection_id": "con_1", "repo": "acme/shop",
                        "branch": "main" },
        });
        let done = web.call(&owner, "POST /services", new).await.is(200);
        let app = done["id"].as_str().unwrap().to_owned();
        Self { web, team, owner, member, app, connection }
    }

    async fn hear(&self, number: u64, commit: &str, from_fork: bool) -> usize {
        let pull = Pull {
            repo: "acme/shop".into(),
            number,
            title: "Make it blue".into(),
            branch: "blue".into(),
            commit: commit.into(),
            into: "main".into(),
            from_fork,
            open: true,
            author: None,
            from_repo: None,
            changed_at: None,
            labels: None,
            relabeled: false,
            main: None,
        };
        previews::received(&self.web.cx, &Actor::system("git"), &self.connection, &pull)
            .await
            .unwrap()
    }

    async fn list(&self) -> Vec<Value> {
        let line = format!("GET /services/{}/previews", self.app);
        let page = self.web.call(&self.member, &line, Value::Null).await.is(200);
        page["items"].as_array().unwrap().clone()
    }
}

#[tokio::test]
async fn previews_are_switched_on_listed_and_closed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, settings) = (&shop.web, format!("/services/{}/previews/settings", shop.app));
        let read = format!("GET {settings}");
        assert_eq!(
            web.call(&shop.member, &read, Value::Null).await.is(200),
            json!({ "on": false, "branches": { "on": false, "names": [], "most": 5 }, "comments": true, "data": null,
                    "only_touched": false, "label": null, "any_base": false, "refused": [] })
        );
        assert_eq!(shop.hear(7, ONE, false).await, 0);

        let change = format!("PATCH {settings}");
        web.call(&shop.member, &change, json!({ "on": true })).await.fails(403, "forbidden");
        web.call(&shop.owner, &change, json!({ "on": true })).await.is(200);
        web.call(&shop.owner, &change, json!({ "comments": false })).await.is(200);
        let now = web.call(&shop.member, &read, Value::Null).await.is(200);
        assert_eq!((&now["on"], &now["comments"]), (&json!(true), &json!(false)));
        assert_eq!(web.call(&shop.member, &read, Value::Null).await.is(200)["on"], json!(true));
        assert_eq!(shop.hear(7, ONE, false).await, 1);
        assert_eq!(shop.hear(8, ONE, false).await, 1);

        let [new, old] = shop.list().await.try_into().unwrap();
        assert_eq!((&new["pull_request"], &old["pull_request"]), (&json!(8), &json!(7)));
        let expected = json!({
            "service_id": shop.app, "branch": "blue", "title": "Make it blue", "commit_sha": ONE,
            "from_fork": false, "needs_approval": false, "url": null, "closed_at": null,
        });
        for (name, value) in expected.as_object().unwrap() {
            assert_eq!(&old[name], value, "{name}");
        }

        let close = format!("POST /previews/{}/close", old["id"].as_str().unwrap());
        web.call(&shop.member, &close, Value::Null).await.fails(403, "forbidden");
        web.call(&shop.owner, &close, Value::Null).await.is(200);
        web.call(&shop.owner, &close, Value::Null).await.fails(409, "conflict");
        assert!(shop.list().await[1]["closed_at"].is_i64());
        for (open, left) in [(true, &new), (false, &old)] {
            let line = format!("GET /services/{}/previews?open={open}", shop.app);
            let page = web.call(&shop.member, &line, Value::Null).await.is(200);
            assert_eq!(page["items"].as_array().unwrap().len(), 1, "{open}");
            assert_eq!(page["items"][0]["id"], left["id"], "{open}");
        }
        web.call(&shop.owner, "POST /previews/prv_none/close", Value::Null)
            .await
            .fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_person_approves_the_commit_they_looked_at() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let web = &shop.web;
        let line = format!("PATCH /services/{}/previews/settings", shop.app);
        web.call(&shop.owner, &line, json!({ "on": true })).await.is(200);
        shop.hear(7, TWO, true).await;
        let [row] = shop.list().await.try_into().unwrap();
        assert_eq!((&row["from_fork"], &row["needs_approval"]), (&json!(true), &json!(true)));

        let line = format!("POST /previews/{}/approve", row["id"].as_str().unwrap());
        let yes = |commit: &str| json!({ "commit_sha": commit });
        web.call(&shop.member, &line, yes(TWO)).await.fails(403, "forbidden");
        web.call(&shop.owner, &line, yes(ONE)).await.fails(409, "conflict");
        let left = deploys::Entity::find().all(web.cx.db.read()).await.unwrap();
        assert!(left.is_empty());
        web.call(&shop.owner, &line, yes(TWO)).await.is(200);
        let [deploy] =
            deploys::Entity::find().all(web.cx.db.read()).await.unwrap().try_into().unwrap();
        assert_eq!(deploy.commit_sha.as_deref(), Some(TWO));
        assert_eq!(deploy.actor_id.as_deref(), Some(&*shop.team.owner.id));
        assert_eq!(shop.list().await[0]["needs_approval"], json!(false));
    })
    .await;
}

#[tokio::test]
async fn another_team_sees_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let stranger = Team::add(&shop.web.cx, "other").await;
        let cookie = shop.web.session(&stranger.owner).await;
        for line in ["previews", "previews/settings"] {
            let line = format!("GET /services/{}/{line}", shop.app);
            shop.web.call(&cookie, &line, Value::Null).await.fails(404, "not_found");
        }
    })
    .await;
}

#[tokio::test]
async fn branches_have_settings_of_their_own() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, settings) = (&shop.web, format!("/services/{}/previews/settings", shop.app));
        let (read, change) = (format!("GET {settings}"), format!("PATCH {settings}"));
        let wanted = json!({ "on": true, "names": ["fix/*"], "most": 2 });
        let body = json!({ "branches": wanted });
        web.call(&shop.member, &change, body.clone()).await.fails(403, "forbidden");
        web.call(&shop.owner, &change, body).await.is(200);
        let now = web.call(&shop.member, &read, Value::Null).await.is(200);
        let expected = json!({
            "on": false, "branches": wanted, "comments": true, "data": null,
            "only_touched": false, "label": null, "any_base": false, "refused": [],
        });
        assert_eq!(now, expected);
        let wrong = json!({ "branches": { "on": true, "names": [], "most": 11 } });
        web.call(&shop.owner, &change, wrong).await.fails(400, "invalid");
        // Leaving the names out would mean every branch.
        let wrong = json!({ "branches": { "on": true, "most": 2 } });
        web.call(&shop.owner, &change, wrong).await.fails(400, "invalid");
        assert_eq!(web.call(&shop.member, &read, Value::Null).await.is(200), now);

        let new = UpdatePreview::of_branch(&shop.app, "acme/shop", "fix/a", ONE, "Fix it");
        run(&web.cx, &Actor::system("git"), new).await.unwrap();
        let [row] = shop.list().await.try_into().unwrap();
        assert_eq!((&row["pull_request"], &row["branch"]), (&Value::Null, &json!("fix/a")));
        assert_eq!((&row["title"], &row["needs_approval"]), (&json!("Fix it"), &json!(false)));
    })
    .await;
}

#[tokio::test]
async fn previews_get_a_copy_of_the_database_with_hidden_data() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, path) = (&shop.web, format!("/services/{}/previews", shop.app));
        let app = web.call(&shop.owner, &format!("GET /services/{}", shop.app), Value::Null).await;
        let environment = app.is(200)["environment_id"].clone();
        let new = json!({
            "environment_id": environment, "name": "Shop db", "kind": "database",
            "database": { "engine": "postgres" },
        });
        let made = web.call(&shop.owner, "POST /services", new).await.is(200);
        let id = made["id"].as_str().unwrap();
        let var = json!({ "name": "PGHOST", "value": "shop-db" });
        let add = format!("POST /services/{}/env-vars", shop.app);
        web.call(&shop.owner, &add, var).await.is(200);
        let on = json!({ "on": true });
        web.call(&shop.owner, &format!("PATCH {path}/settings"), on).await.is(200);

        let data = json!({ "database_id": id, "keep": ["orders.state"], "hide": [] });
        let set = format!("PUT {path}/data");
        web.call(&shop.member, &set, data.clone()).await.fails(403, "forbidden");
        web.call(&shop.owner, &set, data.clone()).await.is(200);
        let read = format!("GET {path}/settings");
        assert_eq!(web.call(&shop.member, &read, Value::Null).await.is(200)["data"], data);

        shop.hear(7, ONE, false).await;
        let row = shop.list().await.remove(0);
        assert_eq!(
            (&row["data"]["state"], &row["data"]["reason"]),
            (&json!("waiting"), &Value::Null)
        );
        assert!(row["data"]["database_id"].as_str().is_some_and(|own| own != id));
        let copy = row["copy_id"].as_str().unwrap();
        previews::data_done(&web.cx, copy, Some("No backup.".into())).await.unwrap();
        let row = shop.list().await.remove(0);
        assert_eq!(
            row["data"],
            json!({ "state": "failed", "reason": "No backup.", "database_id": null })
        );

        let again = format!("POST /previews/{}/data", row["id"].as_str().unwrap());
        web.call(&shop.member, &again, Value::Null).await.fails(403, "forbidden");
        web.call(&shop.owner, &format!("DELETE {path}/data"), Value::Null).await.is(200);
        assert_eq!(web.call(&shop.member, &read, Value::Null).await.is(200)["data"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn a_pull_request_without_a_preview_is_named() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let line = format!("/services/{}/previews/settings", shop.app);
        let change = json!({ "on": true, "only_touched": true });
        let done = shop.web.call(&shop.owner, &format!("PATCH {line}"), change).await.is(200);
        assert_eq!(done["only_touched"], json!(true));
        for number in 1..=11 {
            shop.hear(number, ONE, false).await;
        }
        let now = shop.web.call(&shop.member, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!(now["only_touched"], json!(true));
        let all = now["refused"].as_array().unwrap();
        assert_eq!((all.len(), &all[0]["pull_request"]), (1, &json!(11)));
        assert_eq!(all[0]["title"], json!("Make it blue"));
        assert!(all[0]["reason"].as_str().unwrap().contains("10 previews"), "{all:?}");
    })
    .await;
}

#[tokio::test]
async fn env_vars_only_for_previews_are_set_and_read() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, path) = (&shop.web, format!("/services/{}/previews/env-vars", shop.app));
        let (read, set) = (format!("GET {path}"), format!("PUT {path}"));
        let none = json!({ "items": [] });
        assert_eq!(web.call(&shop.owner, &read, Value::Null).await.is(200), none);

        let new = json!({ "items": [
            { "name": "KEY", "value": "hunter2" },
            { "name": "APP_URL", "value": "${PODNEST_URL}", "secret": false, "build_time": false },
        ] });
        web.call(&shop.member, &set, new.clone()).await.fails(403, "forbidden");
        web.call(&shop.owner, &set, new).await.is(200);
        let saved = json!({ "items": [
            { "name": "APP_URL", "value": "${PODNEST_URL}", "secret": false, "build_time": false },
            { "name": "KEY", "value": null, "secret": true, "build_time": true },
        ] });
        assert_eq!(web.call(&shop.owner, &read, Value::Null).await.is(200), saved);

        // What is left out is removed, and a value that is left out stays.
        let fewer = json!({ "items": [{ "name": "KEY" }] });
        web.call(&shop.owner, &set, fewer).await.is(200);
        let now = web.call(&shop.owner, &read, Value::Null).await.is(200);
        assert_eq!(now["items"], json!([saved["items"][1]]));
        let visible = json!({ "items": [{ "name": "KEY", "secret": false }] });
        web.call(&shop.owner, &set, visible).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_label_and_a_branch_can_be_asked_for() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, path) = (&shop.web, format!("/services/{}/previews", shop.app));
        let change = format!("PATCH {path}/settings");
        web.call(&shop.owner, &change, json!({ "label": "preview" })).await.is(200);
        let now = web.call(&shop.member, &format!("GET {path}/settings"), Value::Null).await;
        assert_eq!(now.is(200)["label"], json!("preview"));
        let make = format!("POST {path}");
        let new = json!({ "branch": "blue" });
        web.call(&shop.member, &make, new.clone()).await.fails(403, "forbidden");
        web.call(&shop.owner, &make, new).await.is(200);
        web.call(&shop.owner, &make, json!({ "branch": "main" })).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn a_ci_job_makes_and_closes_the_preview_of_an_image() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (web, app) = (&shop.web, format!("/services/{}", shop.app));
        let image = json!({ "source": { "kind": "image", "repo": "acme/shop:v1" } });
        web.call(&shop.owner, &format!("PATCH {app}"), image).await.is(200);
        let make = format!("POST {app}/previews");
        let new = json!({ "tag": "pr-12", "pull_request": 12, "days": 3 });
        web.call(&shop.member, &make, new.clone()).await.fails(403, "forbidden");
        let made = web.call(&shop.owner, &make, new.clone()).await.is(200);
        assert_eq!(web.call(&shop.owner, &make, new).await.is(200)["id"], made["id"]);

        let list = format!("GET {app}/previews?open=true");
        let all = web.call(&shop.member, &list, Value::Null).await.is(200);
        let [one] = all["items"].as_array().unwrap().as_slice() else { panic!("{all}") };
        assert_eq!((&one["id"], &one["tag"]), (&made["id"], &json!("pr-12")));
        assert_eq!(one["pull_request"], json!(12));
        assert!(one["closes_at"].is_i64());
        for wrong in [
            json!({}),
            json!({ "tag": "pr-12" }),
            json!({ "branch": "blue" , "tag": "pr-12", "pull_request": 12 }),
            json!({ "branch": "blue" , "days": 3 }),
        ] {
            web.call(&shop.owner, &make, wrong).await.fails(400, "invalid");
        }

        let close = format!("DELETE {app}/previews/pull-requests/12");
        web.call(&shop.member, &close, Value::Null).await.fails(403, "forbidden");
        web.call(&shop.owner, &close, Value::Null).await.is(200);
        web.call(&shop.owner, &close, Value::Null).await.fails(404, "not_found");
        let all = web.call(&shop.member, &list, Value::Null).await.is(200);
        assert_eq!(all["items"], json!([]));
    })
    .await;
}
