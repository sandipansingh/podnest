//! Two environments side by side: what is told, and that no secret is.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_core::new_id;
use podnest_db::{
    entities::{members, roles},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

struct Shop {
    web: Web,
    team: Team,
    owner: String,
    project: String,
    production: String,
    staging: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let list = web.call(&owner, &line, Value::Null).await.is(200);
        let production = text(&list["items"][0]["id"]);
        let new = json!({ "project_id": project, "name": "staging" });
        let staging = web.call(&owner, "POST /environments", new).await.is(200);
        Self { web, team, owner, project, production, staging: text(&staging["id"]) }
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        self.web.call(&self.owner, &format!("POST {path}"), body).await.is(200)
    }

    async fn app(&self, environment: &str, name: &str, memory_mb: u64) -> String {
        let new = json!({ "environment_id": environment, "kind": "app", "name": name,
            "source": { "kind": "git", "repo": "https://git.example/shop.git" },
            "settings": { "memory_mb": memory_mb } });
        text(&self.post("/services", new).await["id"])
    }

    async fn var(&self, app: &str, scope: &str, name: &str, value: &str, secret: bool) {
        let new = json!({ "name": name, "value": value, "secret": secret, "scope_type": scope });
        self.post(&format!("/services/{app}/env-vars"), new).await;
    }

    fn line(&self) -> String {
        format!("GET /environments/{}/compare/{}", self.production, self.staging)
    }

    async fn compare(&self) -> Value {
        self.web.call(&self.owner, &self.line(), Value::Null).await.is(200)
    }

    /// Gives the member only these permissions, in one environment or the whole team.
    async fn only(&self, permissions: &[&str], environment: Option<&str>) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let role = new_id("role");
        roles::Entity::insert(roles::ActiveModel {
            id: Set(role.clone()),
            team_id: Set(Some(self.team.id.clone())),
            name: Set(role.clone()),
            permissions: Set(Json(json!(permissions))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .set(members::ActiveModel {
                role_id: Set(role),
                project_id: Set(environment.map(|_| self.project.clone())),
                environment_id: Set(environment.map(str::to_owned)),
                ..Default::default()
            })
            .filter(members::Column::UserId.eq(&self.team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

/// Such as `env_var KEY only_here`.
fn told(compared: &Value) -> Vec<String> {
    let all = compared["differences"].as_array().unwrap().iter();
    all.map(|one| {
        let word = |name: &str| one[name].as_str().unwrap().to_owned();
        format!("{} {} {}", word("kind"), word("name"), word("state"))
    })
    .collect()
}

fn not_compared(compared: &Value) -> Vec<&str> {
    let all = compared["not_compared"].as_array().unwrap().iter();
    all.map(|one| one["name"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn what_is_missing_or_different_is_told() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let here = shop.app(&shop.production, "web", 512).await;
        let there = shop.app(&shop.staging, "web", 256).await;
        shop.app(&shop.production, "api", 256).await;
        shop.app(&shop.staging, "api", 256).await;
        shop.app(&shop.production, "old", 256).await;
        shop.app(&shop.staging, "new", 256).await;

        for (app, mode) in [(&here, "live"), (&there, "test")] {
            shop.var(app, "service", "MODE", mode, false).await;
            shop.var(app, "service", "SAME", "one", false).await;
        }
        shop.var(&here, "service", "ONLY_LIVE", "x", false).await;
        shop.var(&there, "service", "ONLY_TEST", "x", true).await;
        // Said once, and not for each app that gets it.
        shop.var(&here, "environment", "REGION", "x", false).await;
        // Both get it, so nothing is missing. Then one has its own.
        shop.var(&here, "project", "BRAND", "shop", false).await;
        shop.var(&here, "project", "LEVEL", "1", false).await;
        shop.var(&there, "service", "LEVEL", "2", false).await;

        let all = shop.compare().await;
        let services = all["services"].as_array().unwrap();
        let places: Vec<_> = services
            .iter()
            .map(|one| {
                let is = |name: &str| one[name].is_string();
                (one["name"].as_str().unwrap(), is("here_id"), is("there_id"))
            })
            .collect();
        assert_eq!(
            places,
            [("api", true, true), ("new", false, true), ("old", true, false), ("web", true, true)]
        );
        for same in &services[..3] {
            assert!(told(same).is_empty(), "{same}");
        }
        assert_eq!(
            told(&services[3]),
            [
                "setting memory_mb different",
                "env_var LEVEL different",
                "env_var MODE different",
                "env_var ONLY_LIVE only_here",
                "env_var ONLY_TEST only_there",
            ]
        );
        let memory = &services[3]["differences"][0];
        assert_eq!((&memory["here"], &memory["there"]), (&json!(512), &json!(256)));
        assert_eq!(told(&all["shared"]), ["env_var REGION only_here"]);
        assert_eq!(all["env_vars"], true);
    })
    .await;
}

#[tokio::test]
async fn no_secret_is_told_or_compared() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let here = shop.app(&shop.production, "web", 256).await;
        let there = shop.app(&shop.staging, "web", 256).await;
        for (app, other) in [(&here, "hunter2-live"), (&there, "hunter2-test")] {
            shop.var(app, "service", "SAME_KEY", "hunter2-same", true).await;
            shop.var(app, "service", "OTHER_KEY", other, true).await;
            shop.var(app, "service", "PLAIN", other, false).await;
        }
        // Somebody forgot to make it secret in one of them.
        shop.var(&here, "service", "HALF", "hunter2-half", true).await;
        shop.var(&there, "service", "HALF", "hunter2-half", false).await;
        let dockerfile = json!({ "environment_id": shop.production, "kind": "app",
            "name": "pasted", "dockerfile": "FROM hunter2" });
        shop.post("/services", dockerfile.clone()).await;
        let mut other = dockerfile;
        other["environment_id"] = json!(shop.staging);
        shop.post("/services", other).await;

        let answer = shop.web.call(&shop.owner, &shop.line(), Value::Null).await;
        assert!(!answer.text.contains("hunter2"), "{}", answer.text);
        let all = answer.is(200);
        let [pasted, web] = &all["services"].as_array().unwrap()[..] else { panic!("{all}") };
        // Those with the same value and those with another one read alike.
        assert_eq!(not_compared(web), ["HALF", "OTHER_KEY", "SAME_KEY"]);
        assert_eq!(told(web), ["env_var PLAIN different"]);
        assert_eq!(not_compared(pasted), ["dockerfile"]);
        assert!(told(pasted).is_empty(), "{pasted}");
    })
    .await;
}

#[tokio::test]
async fn each_environment_has_its_own_database() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for (environment, other) in [(&shop.production, "one"), (&shop.staging, "two")] {
            let app = shop.app(environment, "web", 256).await;
            for name in ["shop", other] {
                let new = json!({ "environment_id": environment, "kind": "database",
                    "name": name, "database": { "engine": "postgres" } });
                let id = text(&shop.post("/services", new).await["id"]);
                let var = json!({ "name": if name == "shop" { "DB" } else { "OTHER" },
                    "database": { "database_id": id, "part": "url" } });
                shop.post(&format!("/services/{app}/env-vars"), var).await;
            }
        }
        let all = shop.compare().await;
        let web = all["services"].as_array().unwrap().iter().find(|one| one["name"] == "web");
        let web = web.unwrap();
        assert_eq!(told(web), ["env_var OTHER different"], "{all}");
        assert!(not_compared(web).is_empty());
    })
    .await;
}

#[tokio::test]
async fn it_takes_the_right_to_read_both() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let here = shop.app(&shop.production, "web", 256).await;
        shop.app(&shop.staging, "web", 256).await;
        shop.var(&here, "service", "ONLY_LIVE", "x", false).await;
        let member = shop.web.session(&shop.team.member).await;
        let back = format!("GET /environments/{}/compare/{}", shop.staging, shop.production);

        shop.only(&["services.read", "env_vars.read"], Some(&shop.staging)).await;
        for line in [shop.line(), back] {
            let answer = shop.web.call(&member, &line, Value::Null).await;
            assert!(!answer.text.contains("web"), "{}", answer.text);
            answer.fails(403, "forbidden");
        }
        // Without the env vars, it does not even say that there are any.
        shop.only(&["services.read"], None).await;
        let answer = shop.web.call(&member, &shop.line(), Value::Null).await;
        assert!(!answer.text.contains("ONLY_LIVE"), "{}", answer.text);
        assert_eq!(answer.is(200)["env_vars"], false);

        let stranger = Team::add(&shop.web.cx, "other").await;
        let stranger = shop.web.session(&stranger.owner).await;
        shop.web.call(&stranger, &shop.line(), Value::Null).await.fails(404, "not_found");

        let other = shop.web.new_project(&shop.owner, &shop.team, "Blog").await;
        let line = format!("GET /environments?project_id={other}");
        let list = shop.web.call(&shop.owner, &line, Value::Null).await.is(200);
        for other in [text(&list["items"][0]["id"]), shop.production.clone()] {
            let line = format!("GET /environments/{}/compare/{other}", shop.production);
            shop.web.call(&shop.owner, &line, Value::Null).await.fails(409, "conflict");
        }
    })
    .await;
}
