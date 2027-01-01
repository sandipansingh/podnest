mod common;

use common::Web;
use podnest_actions::{areas::deploys::set_stopped, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    entities::{
        alerts, databases, deploys, domains, env_vars, members, roles, servers, service_servers,
        services,
    },
    kinds::{AlertState, DeployState, DeployTrigger, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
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
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let line = format!("GET /environments?project_id={project}");
        let list = web.call(&owner, &line, Value::Null).await.is(200);
        let production = list["items"][0]["id"].as_str().unwrap().to_owned();
        Self { web, team, owner, project, production }
    }

    async fn app(&self, environment: &str, name: &str) -> String {
        let new = json!({ "environment_id": environment, "kind": "app", "name": name });
        let made = self.web.call(&self.owner, "POST /services", new).await.is(200);
        made["id"].as_str().unwrap().to_owned()
    }

    /// Turns an app into a database, because there is no route that makes one yet.
    async fn database(&self, environment: &str, name: &str) -> String {
        let id = self.app(environment, name).await;
        self.edit(&id, |row| row.kind = Set(ServiceKind::Database)).await;
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let row = databases::ActiveModel {
            id: Set(new_id("dbs")),
            service_id: Set(id.clone()),
            engine: Set("postgres".to_owned()),
            version: Set("17".to_owned()),
            tls: Set(false),
            ..Default::default()
        };
        databases::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn edit(&self, id: &str, change: impl FnOnce(&mut services::ActiveModel)) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        change(&mut row);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn env(&self, service: &str, new: Value) -> String {
        let line = format!("POST /services/{service}/env-vars");
        let made = self.web.call(&self.owner, &line, new).await.is(200);
        made["id"].as_str().unwrap().to_owned()
    }

    async fn domain(&self, service: &str, host: &str, path: &str) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let row = domains::ActiveModel {
            id: Set(new_id("dom")),
            service_id: Set(service.to_owned()),
            host: Set(host.to_owned()),
            path: Set(path.to_owned()),
            headers: Set(Json(json!([]))),
            access_rules: Set(Json(json!({}))),
            status: Set("waiting".to_owned()),
            ..Default::default()
        };
        domains::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn staging(&self) -> String {
        let new = json!({ "project_id": self.project, "name": "Staging" });
        let made = self.web.call(&self.owner, "POST /environments", new).await.is(200);
        made["id"].as_str().unwrap().to_owned()
    }

    async fn map(&self, cookie: &str) -> Value {
        self.web.call(cookie, &self.line(), Value::Null).await.is(200)
    }

    fn line(&self) -> String {
        format!("GET /projects/{}/map", self.project)
    }
}

#[tokio::test]
async fn the_map_shows_services_domains_and_who_uses_whom() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        let database = shop.database(&shop.production, "Shop DB").await;
        let secret = json!({
            "name": "DATABASE_URL", "value": "postgres://shop:hunter2@shop-db:5432/shop",
        });
        shop.env(&app, secret).await;
        shop.env(&app, json!({ "name": "PGHOST", "value": "shop-db", "secret": false })).await;
        let from = json!({ "database_id": database, "part": "password" });
        shop.env(&app, json!({ "name": "PGPASSWORD", "database": from })).await;
        shop.domain(&app, "shop.example.com", "/").await;

        let reply = shop.web.call(&shop.owner, &shop.line(), Value::Null).await;
        assert!(!reply.text.contains("hunter2"), "{}", reply.text);
        let map = reply.is(200);
        assert_eq!(map["environments"][0]["id"], *shop.production);
        let list = map["services"].as_array().unwrap();
        assert_eq!(list.len(), 2, "{map}");
        assert_eq!(list[0]["id"], *app);
        assert_eq!((&list[0]["kind"], &list[0]["name"]), (&json!("app"), &json!("Web")));
        assert_eq!((&list[0]["live"], &list[0]["last_deploy"]), (&json!(false), &Value::Null));
        assert_eq!(
            (&list[1]["kind"], &list[1]["engine"]),
            (&json!("database"), &json!("postgres"))
        );
        assert_eq!(
            map["links"],
            json!([{ "from": app, "to": database, "env_vars": ["DATABASE_URL", "PGHOST", "PGPASSWORD"] }])
        );
        assert_eq!(map["domains"][0]["service_id"], *app);
        assert_eq!(map["domains"][0]["host"], "shop.example.com");
        assert_eq!(map["domains"][0]["status"], "waiting");
    })
    .await;
}

#[tokio::test]
async fn the_state_of_the_newest_deploy_is_shown() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        let mut last = String::new();
        for (number, state) in [(1, DeployState::Ready), (2, DeployState::Failed)] {
            last = new_id("dep");
            let tx = shop.web.cx.db.begin_write().await.unwrap();
            let row = deploys::ActiveModel {
                id: Set(last.clone()),
                service_id: Set(app.clone()),
                number: Set(number),
                state: Set(state),
                url_id: Set(format!("url{number}")),
                trigger: Set(DeployTrigger::Manual),
                tries: Set(0),
                ..Default::default()
            };
            deploys::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            if number == 1 {
                let live = last.clone();
                shop.edit(&app, |row| row.live_deploy_id = Set(Some(live))).await;
            }
        }
        let map = shop.map(&shop.owner).await;
        let service = &map["services"][0];
        assert_eq!(service["live"], true);
        assert_eq!(service["last_deploy"], json!({ "id": last, "state": "failed" }));
    })
    .await;
}

#[tokio::test]
async fn links_follow_what_the_network_allows() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let staging = shop.staging().await;
        let app = shop.app(&staging, "Web").await;
        let api = shop.app(&shop.production, "Api").await;
        shop.database(&shop.production, "Shop DB").await;
        // The private name of a service only works inside its own environment.
        shop.env(&app, json!({ "name": "DATABASE_URL", "value": "postgres://shop-db/x" })).await;
        assert_eq!(shop.map(&shop.owner).await["links"], json!([]));

        // Its domain works from everywhere.
        shop.domain(&api, "api.example.com", "/").await;
        shop.env(&app, json!({ "name": "API", "value": "https://API.example.com/v1" })).await;
        let map = shop.map(&shop.owner).await;
        assert_eq!(map["links"], json!([{ "from": app, "to": api, "env_vars": ["API"] }]));

        // A service that names itself has no link.
        shop.env(&api, json!({ "name": "SELF_URL", "value": "https://api.example.com" })).await;
        assert_eq!(shop.map(&shop.owner).await["links"].as_array().unwrap().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_private_name_does_not_reach_another_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        let database = shop.database(&shop.production, "Shop DB").await;
        shop.env(&app, json!({ "name": "DATABASE_URL", "value": "postgres://shop-db/x" })).await;
        assert_eq!(shop.map(&shop.owner).await["links"].as_array().unwrap().len(), 1);

        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let row = servers::Entity::find().one(&*tx).await.unwrap().unwrap();
        let row = servers::ActiveModel { id: Set("srv_second".to_owned()), ..row.into() };
        servers::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.edit(&database, |row| row.server_id = Set("srv_second".to_owned())).await;
        assert_eq!(shop.map(&shop.owner).await["links"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn the_address_that_podnest_gives_an_app_counts_too() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let mut config = common::config(shop.web.folder.path());
        config.apps_domain = Some("apps.example.com".to_owned());
        let engine = podnest_api::EngineClient::new(&config.engine_socket);
        shop.web.router = podnest_api::app(shop.web.cx.clone(), engine, &config).0;
        let app = shop.app(&shop.staging().await, "Web").await;
        let api = shop.app(&shop.production, "Api").await;
        shop.env(&app, json!({ "name": "API", "value": "https://api.apps.example.com" })).await;
        let map = shop.map(&shop.owner).await;
        assert_eq!(map["links"], json!([{ "from": app, "to": api, "env_vars": ["API"] }]));

        // It has no address once visitors may not open it.
        let line = format!("PATCH /services/{api}");
        let show = async || {
            let line = format!("GET /services/{api}");
            shop.web.call(&shop.owner, &line, Value::Null).await.is(200)["url"].clone()
        };
        assert_eq!(show().await, "https://api.apps.example.com");
        for reach in ["private", "nobody"] {
            let change = json!({ "settings": { "reach": reach } });
            shop.web.call(&shop.owner, &line, change).await.is(200);
            assert_eq!(show().await, Value::Null);
            assert_eq!(shop.map(&shop.owner).await["links"], json!([]));
        }
    })
    .await;
}

/// The `*` record leads to Podnest's own server, which knows nothing of an app somewhere else.
#[tokio::test]
async fn an_app_on_another_server_has_no_address_from_podnest() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let mut config = common::config(shop.web.folder.path());
        config.apps_domain = Some("apps.example.com".to_owned());
        let engine = podnest_api::EngineClient::new(&config.engine_socket);
        shop.web.router = podnest_api::app(shop.web.cx.clone(), engine, &config).0;
        let app = shop.app(&shop.production, "Web").await;
        let show = async |what: &str, field: &str| {
            let line = format!("GET /services/{app}{what}");
            shop.web.call(&shop.owner, &line, Value::Null).await.is(200)[field].clone()
        };
        assert_eq!(show("", "url").await, "https://web.apps.example.com");
        assert_eq!(show("/sleep", "cannot").await, Value::Null);

        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let row = servers::Entity::find().one(&*tx).await.unwrap().unwrap();
        let row = servers::ActiveModel { id: Set("srv_second".to_owned()), ..row.into() };
        servers::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.edit(&app, |row| row.server_id = Set("srv_second".to_owned())).await;
        assert_eq!(show("", "url").await, Value::Null);
        assert!(show("/sleep", "cannot").await.as_str().unwrap().contains("no address"));

        // Whoever leads the name there by hand can add it, but no other name of Podnest.
        let add = async |host: &str| {
            let line = format!("POST /services/{app}/domains");
            shop.web.call(&shop.owner, &line, json!({ "host": host })).await
        };
        for host in ["api.apps.example.com", "x.web.apps.example.com", "*.apps.example.com"] {
            add(host).await.fails(400, "invalid");
        }
        let id = add("Web.apps.example.com").await.is(200)["id"].as_str().unwrap().to_owned();
        // Back on Podnest's own server, the domain stays, and a new one would be refused again.
        shop.edit(&app, |row| row.server_id = Set("srv_local".to_owned())).await;
        assert_eq!(show(&format!("/domains/{id}"), "host").await, "web.apps.example.com");
        assert_eq!(show("", "url").await, "https://web.apps.example.com");
        let line = format!("DELETE /services/{app}/domains/{id}");
        shop.web.call(&shop.owner, &line, Value::Null).await.is(200);
        add("web.apps.example.com").await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn what_someone_may_not_see_is_left_out() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let staging = shop.staging().await;
        let app = shop.app(&shop.production, "Web").await;
        let hidden = shop.app(&staging, "Secret Api").await;
        shop.domain(&hidden, "hidden.example.com", "/").await;
        shop.env(&app, json!({ "name": "API", "value": "https://hidden.example.com" })).await;
        assert_eq!(shop.map(&shop.owner).await["links"].as_array().unwrap().len(), 1);

        // The member may only see the project itself and what is in production.
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let role = roles::ActiveModel {
            id: Set("role_project".to_owned()),
            team_id: Set(Some(shop.team.id.clone())),
            name: Set("Only the project".to_owned()),
            permissions: Set(Json(json!(["projects.read"]))),
            built_in: Set(false),
        };
        roles::Entity::insert(role).exec_without_returning(&*tx).await.unwrap();
        let row = members::Entity::find()
            .filter(members::Column::UserId.eq(&shop.team.member.id))
            .one(&*tx)
            .await
            .unwrap()
            .unwrap();
        let mut limited = row.clone().into_active_model();
        limited.environment_id = Set(Some(shop.production.clone()));
        limited.project_id = Set(Some(shop.project.clone()));
        limited.update(&*tx).await.unwrap();
        let whole = members::ActiveModel {
            id: Set("mem_project".to_owned()),
            role_id: Set("role_project".to_owned()),
            ..row.into()
        };
        members::Entity::insert(whole).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let member = shop.web.session(&shop.team.member).await;
        let reply = shop.web.call(&member, &shop.line(), Value::Null).await;
        for word in ["hidden", "Secret", "Staging", &*hidden, &*staging] {
            assert!(!reply.text.contains(word), "{word}: {}", reply.text);
        }
        let map = reply.is(200);
        assert_eq!((&map["links"], &map["services"][0]["id"]), (&json!([]), &json!(app)));
    })
    .await;
}

#[tokio::test]
async fn each_service_says_where_it_runs() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        shop.app(&shop.production, "Worker").await;
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let home = servers::Entity::find().one(&*tx).await.unwrap().unwrap();
        for (id, name) in [("srv_b", "Paris"), ("srv_c", "Mumbai")] {
            let row = servers::ActiveModel {
                id: Set(id.to_owned()),
                name: Set(name.to_owned()),
                ..home.clone().into()
            };
            servers::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        }
        // It also runs on another one.
        let copy = service_servers::ActiveModel {
            id: Set(new_id("ssv")),
            service_id: Set(app.clone()),
            server_id: Set("srv_c".to_owned()),
            replicas: Set(1),
        };
        service_servers::Entity::insert(copy).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.edit(&app, |row| row.server_id = Set("srv_b".to_owned())).await;

        let map = shop.map(&shop.owner).await;
        // Its own server comes first.
        assert_eq!(
            map["services"][0]["servers"],
            json!([{ "id": "srv_b", "name": "Paris" }, { "id": "srv_c", "name": "Mumbai" }])
        );
        assert_eq!(map["services"][1]["servers"], json!([{ "id": home.id, "name": home.name }]));

        // The name takes the right to see servers.
        let some = json!(["projects.read", "environments.read", "services.read"]);
        let reply = map_with_key(&shop, some, None).await;
        assert!(!reply.text.contains("Paris"), "{}", reply.text);
        let hidden = json!({ "id": "srv_b", "name": null });
        assert_eq!(reply.is(200)["services"][0]["servers"][0], hidden);
    })
    .await;
}

#[tokio::test]
async fn a_live_version_that_does_not_answer_is_named() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        let fine = shop.app(&shop.production, "Api").await;
        // What the map, the list and the page of the app say: stopped, crashing and on a lost server.
        let says = async |expected: [bool; 3]| {
            let map = shop.map(&shop.owner).await["services"].clone();
            let list = shop.web.call(&shop.owner, "GET /services", Value::Null).await.is(200);
            let line = format!("GET /services/{app}");
            let one = shop.web.call(&shop.owner, &line, Value::Null).await.is(200);
            let find = |all: &Value, id: &str| {
                all.as_array().unwrap().iter().find(|one| one["id"] == *id).unwrap().clone()
            };
            for (answer, expected) in [
                (find(&map, &app), expected),
                (find(&list["items"], &app), expected),
                (one, expected),
                (find(&map, &fine), [false; 3]),
            ] {
                let found = ["stopped", "crashing", "server_lost"].map(|name| &answer[name]);
                assert_eq!(found.map(|found| found.as_bool().unwrap()), expected, "{answer}");
            }
        };
        says([false; 3]).await;

        let tx = shop.web.cx.db.begin_write().await.unwrap();
        for (id, rule, state) in [
            ("alr_1", "app.crashing", AlertState::Open),
            ("alr_2", "site.down", AlertState::Open),
            ("alr_3", "app.crashing", AlertState::Closed),
        ] {
            let row = alerts::ActiveModel {
                id: Set(id.to_owned()),
                team_id: Set(shop.team.id.clone()),
                service_id: Set(Some(if id == "alr_1" { app.clone() } else { fine.clone() })),
                rule: Set(rule.to_owned()),
                state: Set(state),
                opened_at: Set(1),
                ..Default::default()
            };
            alerts::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        says([false, true, false]).await;

        // A version that went live after the alert may be the cure, until it had time to crash too.
        let now = shop.web.cx.clock.now_ms();
        for (number, live_at, opened_at, crashing) in
            [(1, now, 1, false), (2, now - 7 * 60_000, 1, true), (3, now - 60_000, now, true)]
        {
            let tx = shop.web.cx.db.begin_write().await.unwrap();
            let id = new_id("dep");
            let row = deploys::ActiveModel {
                id: Set(id.clone()),
                service_id: Set(app.clone()),
                number: Set(number),
                state: Set(DeployState::Ready),
                url_id: Set(format!("url{number}")),
                trigger: Set(DeployTrigger::Manual),
                tries: Set(0),
                live_at: Set(Some(live_at)),
                ..Default::default()
            };
            deploys::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            let alert = alerts::ActiveModel {
                id: Set("alr_1".to_owned()),
                opened_at: Set(opened_at),
                ..Default::default()
            };
            alert.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            shop.edit(&app, |row| row.live_deploy_id = Set(Some(id))).await;
            says([false, crashing, false]).await;
        }

        let tx = shop.web.cx.db.begin_write().await.unwrap();
        alerts::Entity::delete_by_id("alr_1").exec(&*tx).await.unwrap();
        set_stopped(&tx, &app, true).await.unwrap();
        let home = servers::Entity::find().one(&*tx).await.unwrap().unwrap();
        for (id, status) in [("srv_b", "offline"), ("srv_c", "online")] {
            let row = servers::ActiveModel {
                id: Set(id.to_owned()),
                status: Set(status.to_owned()),
                ..home.clone().into()
            };
            servers::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        shop.edit(&app, |row| row.server_id = Set("srv_b".to_owned())).await;
        says([true, false, true]).await;

        // On several servers it still answers on the others.
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let copy = service_servers::ActiveModel {
            id: Set(new_id("ssv")),
            service_id: Set(app.clone()),
            server_id: Set("srv_c".to_owned()),
            replicas: Set(1),
        };
        service_servers::Entity::insert(copy).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        says([true, false, false]).await;
    })
    .await;
}

#[tokio::test]
async fn the_nearest_env_var_counts() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let web = shop.app(&shop.production, "Web").await;
        let worker = shop.app(&shop.production, "Worker").await;
        let old = shop.database(&shop.production, "Old DB").await;
        let new = shop.database(&shop.production, "New DB").await;
        let shared = json!({
            "name": "DATABASE_URL", "value": "postgres://old-db/x", "scope_type": "project",
        });
        shop.env(&web, shared).await;
        shop.env(&web, json!({ "name": "DATABASE_URL", "value": "postgres://new-db/x" })).await;
        // Databases get no env vars, so the shared one links nothing to them.
        let map = shop.map(&shop.owner).await;
        assert_eq!(
            map["links"],
            json!([
                { "from": web, "to": new, "env_vars": ["DATABASE_URL"] },
                { "from": worker, "to": old, "env_vars": ["DATABASE_URL"] },
            ])
        );
    })
    .await;
}

#[tokio::test]
async fn a_value_that_cannot_be_opened_gives_no_link() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        shop.database(&shop.production, "Shop DB").await;
        let shared = json!({
            "name": "DB_HOST", "value": "shop-db", "scope_type": "project",
        });
        shop.env(&app, shared).await;
        let near = shop.env(&app, json!({ "name": "DB_HOST", "value": "shop-db" })).await;
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let row = env_vars::Entity::find_by_id(&near).one(&*tx).await.unwrap().unwrap();
        // Sealed for another place.
        let sealed = shop.web.cx.secrets.seal(b"shop-db", "somewhere else").unwrap();
        let mut row = row.into_active_model();
        row.value_sealed = Set(sealed.into());
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        // The shared one below it is not used by the app, so it must not count instead.
        let map = shop.map(&shop.owner).await;
        assert_eq!(map["links"], json!([]));
        assert_eq!(map["services"].as_array().unwrap().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn what_is_in_the_bin_is_not_on_the_map() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        let gone = shop.app(&shop.production, "Old").await;
        shop.domain(&gone, "old.example.com", "/").await;
        shop.env(&app, json!({ "name": "OLD_URL", "value": "http://old" })).await;
        shop.web.call(&shop.owner, &format!("DELETE /services/{gone}"), Value::Null).await.is(200);
        let map = shop.map(&shop.owner).await;
        assert_eq!(map["services"].as_array().unwrap().len(), 1);
        assert_eq!((&map["links"], &map["domains"]), (&json!([]), &json!([])));
    })
    .await;
}

#[tokio::test]
async fn others_learn_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.app(&shop.production, "Web").await;
        let member = shop.web.session(&shop.team.member).await;
        assert_eq!(shop.map(&member).await["services"].as_array().unwrap().len(), 1);

        let other = Team::add(&shop.web.cx, "other").await;
        let stranger = shop.web.session(&other.owner).await;
        let real = shop.web.call(&stranger, &shop.line(), Value::Null).await;
        let fake = shop.web.call(&stranger, "GET /projects/prj_none/map", Value::Null).await;
        assert_eq!((real.status, &real.text), (404, &fake.text));
        shop.web.call("", &shop.line(), Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

/// Reads the map with an API key that has only these permissions.
async fn map_with_key(shop: &Shop, permissions: Value, project: Option<&str>) -> common::Reply {
    let new = json!({
        "team_id": shop.team.id, "name": "CI", "permissions": permissions, "project_id": project,
    });
    let made = shop.web.call(&shop.owner, "POST /api-keys", new).await.is(200);
    let mut request = common::request("", &shop.line(), Value::Null);
    let token = format!("Bearer {}", made["token"].as_str().unwrap());
    request.headers_mut().insert("authorization", token.parse().unwrap());
    shop.web.send(request).await
}

#[tokio::test]
async fn a_limited_key_sees_only_what_it_was_given() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        shop.database(&shop.production, "Shop DB").await;
        shop.domain(&app, "shop.example.com", "/").await;
        shop.env(
            &app,
            json!({ "name": "MY_SECRET_NAME", "value": "postgres://u:hunter2@shop-db/x" }),
        )
        .await;

        let none = map_with_key(&shop, json!(["projects.read"]), None).await.is(200);
        for part in ["environments", "services", "domains", "links"] {
            assert_eq!(none[part], json!([]), "{part}");
        }

        let some = json!(["projects.read", "environments.read", "services.read"]);
        let reply = map_with_key(&shop, some, None).await;
        for word in ["MY_SECRET_NAME", "hunter2", "shop.example.com"] {
            assert!(!reply.text.contains(word), "{word}: {}", reply.text);
        }
        let map = reply.is(200);
        assert_eq!(map["services"].as_array().unwrap().len(), 2);
        assert_eq!(map["links"], json!([]));

        let without = json!(["services.read", "env_vars.read"]);
        assert_eq!(map_with_key(&shop, without, None).await.status, 403);
        let elsewhere = shop.web.new_project(&shop.owner, &shop.team, "Other").await;
        let reply = map_with_key(&shop, json!(["*.read"]), Some(&elsewhere)).await;
        assert_ne!(reply.status, 200);
        assert!(!reply.text.contains("Web"), "{}", reply.text);
    })
    .await;
}

#[tokio::test]
async fn the_engine_of_a_database_needs_databases_read() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.database(&shop.production, "Shop DB").await;
        let some = json!(["projects.read", "environments.read", "services.read"]);
        let map = map_with_key(&shop, some, None).await.is(200);
        assert_eq!(map["services"][0]["engine"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn services_of_another_project_or_team_never_appear() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = shop.app(&shop.production, "Web").await;
        // Another project of the same team.
        let project = shop.web.new_project(&shop.owner, &shop.team, "Other").await;
        let line = format!("GET /environments?project_id={project}");
        let list = shop.web.call(&shop.owner, &line, Value::Null).await.is(200);
        let near = shop.app(list["items"][0]["id"].as_str().unwrap(), "Near").await;
        shop.domain(&near, "near.example.com", "/").await;
        // A project of another team.
        let other = Team::add(&shop.web.cx, "other").await;
        let stranger = shop.web.session(&other.owner).await;
        let project = shop.web.new_project(&stranger, &other, "Far").await;
        let line = format!("GET /environments?project_id={project}");
        let list = shop.web.call(&stranger, &line, Value::Null).await.is(200);
        let new = json!({
            "environment_id": list["items"][0]["id"], "kind": "app", "name": "Far",
        });
        let far = shop.web.call(&stranger, "POST /services", new).await.is(200);
        let far = far["id"].as_str().unwrap().to_owned();
        shop.domain(&far, "far.example.com", "/").await;

        let value = "https://near.example.com https://far.example.com http://near http://far";
        shop.env(&app, json!({ "name": "USES", "value": value })).await;
        let reply = shop.web.call(&shop.owner, &shop.line(), Value::Null).await;
        for word in [&*near, &*far, "near.example.com", "far.example.com"] {
            assert!(!reply.text.contains(word), "{word}: {}", reply.text);
        }
        assert_eq!(reply.is(200)["links"], json!([]));
    })
    .await;
}
