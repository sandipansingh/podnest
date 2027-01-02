//! What someone sees whose role is only for one project, or only for one environment of it.

mod common;

use common::{Reply, Web, request};
use podnest_actions::{LOCAL_SERVER, ROLE_ADMIN, ROLE_MEMBER, testing::Team};
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{api_keys, environments, members, roles},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

/// Two projects. "Shop" also has the environment "Staging", with an app in each.
struct Shop {
    web: Web,
    team: Team,
    owner: String,
    member: String,
    project: String,
    other: String,
    staging: String,
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let project = web.new_project(&owner, &team, "Shop").await;
        let other = web.new_project(&owner, &team, "Other").await;
        let new = json!({ "project_id": project, "name": "Staging" });
        let made = web.call(&owner, "POST /environments", new).await.is(200);
        let staging = made["id"].as_str().unwrap().to_owned();
        let shop = Self { web, team, owner, member, project, other, staging };
        let production = shop.production(&shop.project).await;
        shop.app(&production, "Hidden Api").await;
        shop.app(&shop.staging, "Web").await;
        shop
    }

    async fn production(&self, project: &str) -> String {
        let rows = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .filter(environments::Column::Id.ne(&self.staging));
        rows.one(self.web.cx.db.read()).await.unwrap().unwrap().id
    }

    async fn app(&self, environment: &str, name: &str) -> String {
        let new = json!({ "environment_id": environment, "kind": "app", "name": name });
        let made = self.web.call(&self.owner, "POST /services", new).await.is(200);
        made["id"].as_str().unwrap().to_owned()
    }

    /// Without a team it is shared with every team.
    async fn server(&self, team: Option<&str>, name: &str, host: &str) -> String {
        let new = json!({ "team_id": team, "name": name, "host": host, "port": 2222,
            "username": "deployer" });
        let made = self.web.call(&self.owner, "POST /servers", new).await.is(200);
        made["id"].as_str().unwrap().to_owned()
    }

    /// Gives the member only this role, in this project or environment.
    async fn limit(&self, role: &str, project: &str, environment: Option<&str>) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let row = members::Entity::find()
            .filter(members::Column::UserId.eq(&self.team.member.id))
            .one(&*tx)
            .await
            .unwrap()
            .unwrap();
        let mut row = row.into_active_model();
        row.role_id = Set(role.to_owned());
        row.project_id = Set(Some(project.to_owned()));
        row.environment_id = Set(environment.map(str::to_owned));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn role(&self, permissions: Value) -> String {
        let id = new_id("role");
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let role = roles::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(Some(self.team.id.clone())),
            name: Set(id.clone()),
            permissions: Set(Json(permissions)),
            built_in: Set(false),
        };
        roles::Entity::insert(role).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// As the member.
    async fn get(&self, path: &str) -> Reply {
        self.web.call(&self.member, &format!("GET {path}"), Value::Null).await
    }

    /// With an API key of the member.
    async fn get_with_key(&self, path: &str, permissions: Value, project: Option<&str>) -> Reply {
        let token = guard::new_token("").unwrap();
        let tx = self.web.cx.db.begin_write().await.unwrap();
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(new_id("key")),
            team_id: Set(self.team.id.clone()),
            user_id: Set(Some(self.team.member.id.clone())),
            project_id: Set(project.map(str::to_owned)),
            name: Set("CI".to_owned()),
            token_hash: Set(guard::hash_token(&token)),
            permissions: Set(Json(permissions)),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let mut request = request("", &format!("GET {path}"), Value::Null);
        request.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
        self.web.send(request).await
    }
}

fn ids(list: &Value) -> Vec<&str> {
    list["items"].as_array().unwrap().iter().map(|one| one["id"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_role_for_one_environment_opens_its_project() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for role in [ROLE_MEMBER, ROLE_ADMIN] {
            shop.limit(role, &shop.project, Some(&shop.staging)).await;
            let list = shop.get("/projects").await.is(200);
            assert_eq!(ids(&list), [&*shop.project], "{role}");
            let one = shop.get(&format!("/projects/{}", shop.project)).await.is(200);
            assert_eq!(one["name"], "Shop");

            let reply = shop.get(&format!("/projects/{}/map", shop.project)).await;
            for word in ["Production", "Hidden"] {
                assert!(!reply.text.contains(word), "{word}: {}", reply.text);
            }
            let map = reply.is(200);
            assert_eq!(map["environments"].as_array().unwrap().len(), 1);
            assert_eq!(map["environments"][0]["id"], json!(shop.staging));
            assert_eq!(map["services"].as_array().unwrap().len(), 1);
            assert_eq!(map["services"][0]["name"], "Web");
        }
    })
    .await;
}

#[tokio::test]
async fn a_role_for_one_environment_changes_nothing_of_the_project() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        // Even one that may do everything there.
        let all = shop.role(json!(["*"])).await;
        shop.limit(&all, &shop.project, Some(&shop.staging)).await;
        let one = format!("/projects/{}", shop.project);
        let app = ids(&shop.get("/services").await.is(200))[0].to_owned();
        let var = json!({ "name": "A", "value": "b", "scope_type": "project" });
        for (line, body) in [
            (format!("PATCH {one}"), json!({ "name": "Mine" })),
            (format!("DELETE {one}"), Value::Null),
            (format!("POST {one}/duplicate"), json!({ "name": "Copy" })),
            (format!("GET {one}/export"), Value::Null),
            (format!("GET {one}/export?format=compose"), Value::Null),
            ("POST /environments".to_owned(), json!({ "project_id": shop.project, "name": "X" })),
            (format!("POST /services/{app}/env-vars"), var),
        ] {
            shop.web.call(&shop.member, &line, body).await.fails(403, "forbidden");
        }
        let other = format!("/projects/{}", shop.other);
        shop.get(&other).await.fails(403, "forbidden");
        shop.get(&format!("{other}/map")).await.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn a_project_stays_closed_without_an_environment_that_gives_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (one, map) =
            (format!("/projects/{}", shop.project), format!("/projects/{}/map", shop.project));
        let closed = async || {
            assert_eq!(ids(&shop.get("/projects").await.is(200)), [""; 0]);
            shop.get(&one).await.fails(403, "forbidden");
            shop.get(&map).await.fails(403, "forbidden");
        };

        // The role must have the permission itself.
        let some = shop.role(json!(["environments.read", "services.read"])).await;
        shop.limit(&some, &shop.project, Some(&shop.staging)).await;
        closed().await;

        // A key narrows down what its owner may do, also here.
        shop.limit(ROLE_MEMBER, &shop.project, Some(&shop.staging)).await;
        let read = json!(["*.read"]);
        shop.get_with_key(&one, read.clone(), None).await.is(200);
        shop.get_with_key(&one, read.clone(), Some(&shop.project)).await.is(200);
        for (permissions, project) in [(json!(["services.read"]), None), (read, Some(&*shop.other))]
        {
            for path in [&one, &map] {
                shop.get_with_key(path, permissions.clone(), project).await.fails(403, "forbidden");
            }
            let list = shop.get_with_key("/projects", permissions, project).await.is(200);
            assert_eq!(list["items"], json!([]));
        }

        // An environment in the bin opens nothing.
        let delete = format!("DELETE /environments/{}", shop.staging);
        shop.web.call(&shop.owner, &delete, Value::Null).await.is(200);
        closed().await;
    })
    .await;
}

#[tokio::test]
async fn who_may_make_apps_in_one_project_can_choose_their_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let second = shop.server(Some(&shop.team.id), "Second", "203.0.113.7").await;
        let shared = shop.server(None, "Shared", "203.0.113.9").await;
        let create = shop.role(json!(["services.create"])).await;
        let databases = shop.role(json!(["databases.create"])).await;
        for (role, environment) in [
            (ROLE_ADMIN, None),
            (ROLE_ADMIN, Some(&*shop.staging)),
            (&create, None),
            (&databases, None),
        ] {
            shop.limit(role, &shop.project, environment).await;
            let reply = shop.get("/servers").await;
            for word in ["203.0.113", "2222", "deployer"] {
                assert!(!reply.text.contains(word), "{word}: {}", reply.text);
            }
            let list = reply.is(200);
            let mut seen = ids(&list);
            seen.sort();
            let mut all = [LOCAL_SERVER, &*second, &*shared];
            all.sort();
            assert_eq!(seen, all, "{role}");

            let one = shop.get(&format!("/servers/{second}")).await.is(200);
            assert_eq!(one["name"], "Second");
            for hidden in
                ["host", "port", "username", "public_key", "fingerprint", "problem", "rented"]
            {
                assert_eq!(one[hidden], Value::Null, "{hidden}");
            }
        }

        shop.limit(ROLE_ADMIN, &shop.project, None).await;
        let new = json!({ "environment_id": shop.staging, "kind": "app", "name": "Api",
            "server_id": second });
        let made = shop.web.call(&shop.member, "POST /services", new).await.is(200);
        let app = format!("/services/{}", made["id"].as_str().unwrap());
        assert_eq!(shop.get(&app).await.is(200)["server_id"], json!(second));
    })
    .await;
}

#[tokio::test]
async fn a_server_shows_only_its_name_and_only_to_who_needs_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let second = shop.server(Some(&shop.team.id), "Second", "203.0.113.7").await;
        let strangers = Team::add(&shop.web.cx, "strangers").await;
        // Nobody can add a server to a team that is not theirs, so this one is moved there.
        let theirs = shop.server(Some(&shop.team.id), "Theirs", "203.0.113.8").await;
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        podnest_db::entities::servers::ActiveModel {
            id: Set(theirs.clone()),
            team_id: Set(Some(strangers.id.clone())),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        shop.limit(ROLE_ADMIN, &shop.project, None).await;
        assert!(!ids(&shop.get("/servers").await.is(200)).contains(&&*theirs));
        shop.get(&format!("/servers/{theirs}")).await.fails(404, "not_found");

        // A name is all. Nothing else of the server opens.
        let one = format!("/servers/{second}");
        for (line, body) in [
            (format!("GET {one}/usage"), Value::Null),
            (format!("PATCH {one}"), json!({ "name": "Mine" })),
            (format!("DELETE {one}"), Value::Null),
            (format!("POST {one}/check"), Value::Null),
        ] {
            shop.web.call(&shop.member, &line, body).await.fails(403, "forbidden");
        }

        // Who cannot make anything there has no use for it.
        shop.limit(ROLE_MEMBER, &shop.project, None).await;
        assert_eq!(shop.get("/servers").await.is(200)["items"], json!([]));
        shop.get(&one).await.fails(403, "forbidden");

        // Nor has a key that cannot, whoever made it.
        shop.limit(ROLE_ADMIN, &shop.project, None).await;
        for (permissions, project) in
            [(json!(["projects.read"]), None), (json!(["*"]), Some(&*shop.other))]
        {
            let list = shop.get_with_key("/servers", permissions, project).await.is(200);
            assert_eq!(list["items"], json!([]));
        }
    })
    .await;
}
