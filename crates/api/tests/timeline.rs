//! What happened to an app, on one line of time.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_core::new_id;
use podnest_db::{
    entities::{alerts, deploys, members, roles},
    kinds::{AlertState, DeployState},
    sea_orm::{ActiveValue::Set, EntityTrait, sea_query::Expr},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

const HOUR: i64 = 60 * 60 * 1000;
const SECRET: &str = "hunter2-never-show-this";

struct Shop {
    web: Web,
    team: Team,
    owner: String,
    project: String,
    environment: String,
    app: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let found = web.call(&owner, &line, Value::Null).await.is(200);
        let environment = found["items"][0]["id"].as_str().unwrap().to_owned();
        let mut shop = Self { web, team, owner, project, environment, app: String::new() };
        shop.app = shop.new_app("Shop").await;
        shop
    }

    async fn new_app(&self, name: &str) -> String {
        let new = json!({
            "environment_id": self.environment,
            "kind": "app",
            "name": name,
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let made = self.web.call(&self.owner, "POST /services", new).await.is(200);
        made["id"].as_str().unwrap().to_owned()
    }

    async fn go(&self, line: &str, body: Value) -> Value {
        self.web.call(&self.owner, line, body).await.is(200)
    }

    async fn see(&self, cookie: &str) -> Value {
        let line = format!("GET /services/{}/timeline", self.app);
        self.web.call(cookie, &line, Value::Null).await.is(200)
    }

    /// A deploy of the app that ended an hour ago, live or not.
    async fn deploy(&self, app: &str, state: DeployState, live_at: Option<i64>) -> String {
        let made = self.go(&format!("POST /services/{app}/deploys"), json!({})).await;
        let id = made["id"].as_str().unwrap().to_owned();
        let tx = self.web.cx.db.begin_write().await.unwrap();
        deploys::Entity::update_many()
            .col_expr(deploys::Column::State, Expr::value(state))
            .col_expr(deploys::Column::LiveAt, Expr::value(live_at))
            .filter_id(&id)
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn alert(&self, service: Option<&str>, server: Option<&str>, opened: i64, end: i64) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        alerts::Entity::insert(alerts::ActiveModel {
            id: Set(new_id("alr")),
            team_id: Set(self.team.id.clone()),
            service_id: Set(service.map(str::to_owned)),
            server_id: Set(server.map(str::to_owned)),
            rule: Set(if service.is_some() { "site.down" } else { "server.lost" }.to_owned()),
            state: Set(AlertState::Closed),
            opened_at: Set(opened),
            closed_at: Set(Some(end)),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// Gives the Member another role, for the whole team or only for the project.
    async fn member_may(&self, permissions: Value, project_id: Option<&str>) {
        use podnest_db::sea_orm::{ColumnTrait, QueryFilter};
        let role = new_id("role");
        let tx = self.web.cx.db.begin_write().await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set(role.clone()),
            team_id: Set(Some(self.team.id.clone())),
            name: Set(role.clone()),
            permissions: Set(Json(permissions)),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, Expr::value(role))
            .col_expr(members::Column::ProjectId, Expr::value(project_id.map(str::to_owned)))
            .filter(members::Column::UserId.eq(&self.team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}

trait FilterId {
    fn filter_id(self, id: &str) -> Self;
}

impl FilterId for podnest_db::sea_orm::UpdateMany<deploys::Entity> {
    fn filter_id(self, id: &str) -> Self {
        use podnest_db::sea_orm::{ColumnTrait, QueryFilter};
        self.filter(deploys::Column::Id.eq(id))
    }
}

fn of<'a>(seen: &'a Value, kind: &str) -> Vec<&'a Value> {
    let items = seen["items"].as_array().unwrap().iter();
    items.map(|item| &item[kind]).filter(|part| !part.is_null()).collect()
}

fn actions(seen: &Value) -> Vec<&str> {
    of(seen, "change").iter().map(|change| change["action"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_bad_deploy_stands_beside_its_change_and_its_alert() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let now = shop.web.cx.clock.now_ms();
        let app = &shop.app;
        let settings = json!({ "settings": { "memory_mb": 64 } });
        shop.go(&format!("PATCH /services/{app}"), settings).await;
        // It went live later than everything else happened.
        let bad = shop.deploy(app, DeployState::Ready, Some(now + 60_000)).await;
        shop.alert(Some(app), None, now + 120_000, now + 180_000).await;
        let failed = shop.deploy(app, DeployState::Failed, None).await;

        let seen = shop.see(&shop.owner).await;
        assert_eq!(seen["changes"], "all");
        assert_eq!((&seen["deploys"], &seen["alerts"]), (&json!(true), &json!(true)));
        assert_eq!(seen["more"], false);
        let times: Vec<_> =
            seen["items"].as_array().unwrap().iter().map(|one| one["at"].as_i64()).collect();
        assert!(times.is_sorted_by(|a, b| a >= b), "newest first: {times:?}");

        // The alert, then what caused it.
        assert_eq!(seen["items"][0]["alert"]["rule"], "site.down");
        assert_eq!(seen["items"][0]["alert"]["closed_at"], now + 180_000);
        assert_eq!(seen["items"][1]["deploy"]["id"], *bad);
        assert_eq!(seen["items"][1]["at"], now + 60_000);
        let deploys = of(&seen, "deploy");
        assert!(deploys.iter().any(|one| one["id"] == *failed && one["state"] == "failed"));
        // A deploy is there once, not also as somebody's change.
        assert_eq!(actions(&seen), ["services.change", "services.create"]);
        let change = of(&seen, "change")[0];
        assert_eq!(change["fields"], json!(["settings.memory_mb"]));
        assert_eq!(change["actor_name"], "role_owner");
    })
    .await;
}

#[tokio::test]
async fn it_names_an_env_var_but_never_its_value() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let other = shop.new_app("Other").await;
        let var = |name: &str| json!({ "name": name, "value": SECRET, "secret": true });
        let made = shop.go(&format!("POST /services/{}/env-vars", shop.app), var("API_KEY")).await;
        shop.go(&format!("POST /services/{other}/env-vars"), var("NOT_MINE")).await;
        let id = made["id"].as_str().unwrap();
        // One that is gone still explains why the app broke.
        shop.go(&format!("DELETE /services/{}/env-vars/{id}", shop.app), Value::Null).await;

        let seen = shop.see(&shop.owner).await;
        assert_eq!(
            actions(&seen),
            ["env_vars.delete", "env_vars.create", "services.create"],
            "{seen}"
        );
        let gone = of(&seen, "change")[0];
        assert_eq!((&gone["name"], &gone["scope"]), (&json!("API_KEY"), &json!("service")));
        let text = seen.to_string();
        assert!(!text.contains(SECRET) && !text.contains("NOT_MINE"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn it_shows_only_what_a_person_may_see_elsewhere() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let now = shop.web.cx.clock.now_ms();
        shop.deploy(&shop.app, DeployState::Ready, Some(now)).await;
        shop.alert(Some(&shop.app), None, now, now).await;
        shop.alert(None, Some(podnest_actions::LOCAL_SERVER), now, now).await;
        assert_eq!(of(&shop.see(&shop.owner).await, "alert").len(), 2);
        let member = shop.web.session(&shop.team.member).await;

        // The records of a team are for people whose role covers all of it.
        shop.member_may(json!(["*.read"]), Some(&shop.project)).await;
        let seen = shop.see(&member).await;
        assert_eq!(seen["changes"], "own");
        assert_eq!(actions(&seen), [""; 0]);
        assert_eq!(of(&seen, "deploy").len(), 1);
        // The server is not a part of the project.
        assert_eq!(of(&seen, "alert").len(), 1);
        assert_eq!(of(&seen, "alert")[0]["rule"], "site.down");

        shop.member_may(json!(["services.read"]), None).await;
        let seen = shop.see(&member).await;
        assert_eq!(seen["items"], json!([]), "{seen}");
        assert_eq!((&seen["deploys"], &seen["alerts"]), (&json!(false), &json!(false)));

        // Names of env vars are for those who may read them.
        let var = json!({ "name": "API_KEY", "value": SECRET, "secret": true });
        shop.go(&format!("POST /services/{}/env-vars", shop.app), var).await;
        shop.member_may(json!(["services.read", "audit.read"]), None).await;
        let seen = shop.see(&member).await;
        assert_eq!(seen["changes"], "all");
        assert!(actions(&seen).contains(&"env_vars.create"));
        assert!(!seen.to_string().contains("API_KEY"), "{seen}");

        shop.member_may(json!(["deploys.read"]), None).await;
        let line = format!("GET /services/{}/timeline", shop.app);
        shop.web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        let other = Team::add(&shop.web.cx, "other").await;
        let stranger = shop.web.session(&other.owner).await;
        shop.web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn it_goes_back_as_far_as_asked() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let now = shop.web.cx.clock.now_ms();
        let app = &shop.app;
        shop.alert(Some(app), None, now - 30 * HOUR, now - 29 * HOUR).await;
        // It began before, and ended within the time.
        shop.alert(Some(app), None, now - 26 * HOUR, now - HOUR).await;
        assert_eq!(of(&shop.see(&shop.owner).await, "alert").len(), 1);
        let line = |hours: i64| format!("GET /services/{app}/timeline?hours={hours}");
        let week = shop.web.call(&shop.owner, &line(168), Value::Null).await.is(200);
        assert_eq!(of(&week, "alert").len(), 2);
        assert_eq!(week["to"].as_i64().unwrap() - week["from"].as_i64().unwrap(), 168 * HOUR);
        for wrong in [0, 721] {
            let answer = shop.web.call(&shop.owner, &line(wrong), Value::Null).await;
            answer.fails(400, "invalid");
        }
    })
    .await;
}

#[tokio::test]
async fn a_very_busy_time_says_that_there_is_more() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let now = shop.web.cx.clock.now_ms();
        for at in 0..201 {
            shop.alert(Some(&shop.app), None, now - at, now).await;
        }
        let seen = shop.see(&shop.owner).await;
        assert_eq!(seen["more"], true);
        assert_eq!(of(&seen, "alert").len(), 200);
        assert_eq!(seen["items"][0]["at"], now);
    })
    .await;
}
