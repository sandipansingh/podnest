//! What would be gone if a server is lost today.

mod common;

use common::Web;
use podnest_actions::{LOCAL_SERVER, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    entities::{
        backup_plans, backup_stores, backups, environments, jobs, servers, services, volumes,
    },
    kinds::{BackupReason, BackupState, JobState, ServerKind, ServiceKind, StoreKind, VolumeKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, QueryOrder,
        sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

struct Shop {
    web: Web,
    cookie: String,
    environment: String,
    /// A place at somebody else's.
    far: String,
    team: Team,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let cookie = web.session(&team.owner).await;
        web.new_project(&cookie, &team, "Shop").await;
        let environment = environments::Entity::find().one(web.cx.db.read()).await;
        let environment = environment.unwrap().unwrap().id;
        let mut shop = Self { web, cookie, environment, far: String::new(), team };
        shop.far = shop.store("Box", "https://dav.example.com/backups").await;
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let store = backup_stores::ActiveModel {
            id: Set("bst_here".into()),
            team_id: Set(shop.team.id.clone()),
            kind: Set(StoreKind::Local),
            name: Set("Here".into()),
            settings_sealed: Set(String::new().into()),
        };
        backup_stores::Entity::insert(store).exec_without_returning(&*tx).await.unwrap();
        let server = servers::ActiveModel {
            id: Set("srv_two".into()),
            name: Set("Two".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("203.0.113.9".into())),
            roles: Set(Json(json!(["run"]))),
            builds_at_once: Set(1),
            status: Set("ready".into()),
            ..Default::default()
        };
        servers::Entity::insert(server).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop
    }

    async fn store(&self, name: &str, url: &str) -> String {
        let (team_id, settings) = (&self.team.id, json!({ "url": url }));
        let new =
            json!({ "team_id": team_id, "kind": "webdav", "name": name, "settings": settings });
        let made = self.web.call(&self.cookie, "POST /backup-stores", new).await.is(200);
        made["id"].as_str().unwrap().to_owned()
    }

    async fn service(&self, id: &str, kind: ServiceKind, server: &str, volume: Option<VolumeKind>) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let service = services::ActiveModel {
            id: Set(id.into()),
            environment_id: Set(self.environment.clone()),
            server_id: Set(server.into()),
            kind: Set(kind),
            name: Set(id.into()),
            slug: Set(id.replace('_', "-")),
            ..Default::default()
        };
        services::Entity::insert(service).exec_without_returning(&*tx).await.unwrap();
        if let Some(kind) = volume {
            let volume = volumes::ActiveModel {
                id: Set(new_id("vol")),
                service_id: Set(id.into()),
                name: Set("data".into()),
                mount_path: Set("/data".into()),
                kind: Set(kind),
                marker_id: Set(Some("/srv/data".into())),
                ..Default::default()
            };
            volumes::Entity::insert(volume).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
    }

    async fn backup(
        &self,
        service: &str,
        store: &str,
        change: impl FnOnce(&mut backups::ActiveModel),
    ) -> String {
        // Two IDs of the same moment have no order.
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        let id = new_id("bak");
        let mut row = backups::ActiveModel {
            id: Set(id.clone()),
            service_id: Set(Some(service.into())),
            store_id: Set(store.into()),
            state: Set(BackupState::Done),
            reason: Set(BackupReason::Schedule),
            ..Default::default()
        };
        change(&mut row);
        let tx = self.web.cx.db.begin_write().await.unwrap();
        backups::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn read(&self) -> Value {
        self.web.call(&self.cookie, "GET /at-risk", Value::Null).await.is(200)
    }

    async fn one(&self, id: &str) -> Value {
        let all = self.read().await;
        let all = all["services"].as_array().unwrap();
        all.iter().find(|one| one["id"] == *id).unwrap_or(&Value::Null).clone()
    }
}

#[tokio::test]
async fn only_a_good_copy_on_another_machine_counts() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.service("svc_db", ServiceKind::Database, LOCAL_SERVER, None).await;
        assert_eq!(shop.one("svc_db").await["safe"], Value::Null);

        let here = shop.backup("svc_db", "bst_here", |_| ()).await;
        let found = shop.one("svc_db").await;
        assert_eq!(found["safe"], Value::Null);
        assert_eq!(found["same_server"]["backup_id"], json!(here));

        let far = shop.backup("svc_db", &shop.far, |row| row.verified_at = Set(Some(5))).await;
        let found = shop.one("svc_db").await;
        assert_eq!(found["safe"]["backup_id"], json!(far));
        assert_eq!(found["safe"]["checked"], true);
        // The newest one is outside, so nothing newer would be lost.
        assert_eq!(found["same_server"], Value::Null);

        // None of these would bring the data back.
        shop.backup("svc_db", &shop.far, |row| row.state = Set(BackupState::Failed)).await;
        shop.backup("svc_db", &shop.far, |row| row.verify_result = Set(Some("Bad.".into()))).await;
        shop.backup("svc_db", &shop.far, |row| row.reason = Set(BackupReason::BeforeRestore)).await;
        shop.backup("svc_db", &shop.far, |row| row.part = Set(Some("db".into()))).await;
        let found = shop.one("svc_db").await;
        assert_eq!(found["safe"]["backup_id"], json!(far));
        assert_eq!(found["parts"][0]["name"], "db");
    })
    .await;
}

#[tokio::test]
async fn a_place_on_the_same_server_is_no_safe_copy() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.service("svc_db", ServiceKind::Database, LOCAL_SERVER, None).await;
        shop.service("svc_two", ServiceKind::Database, "srv_two", None).await;
        // A storage that runs on the second server.
        let near = shop.store("Near", "http://203.0.113.9:9000/").await;
        for id in ["svc_db", "svc_two"] {
            shop.backup(id, &near, |_| ()).await;
        }
        assert_eq!(shop.one("svc_db").await["safe"]["store_name"], "Near");
        let two = shop.one("svc_two").await;
        assert_eq!(two["safe"], Value::Null);
        assert_eq!(two["same_server"]["store_name"], "Near");
    })
    .await;
}

#[tokio::test]
async fn says_what_a_copy_leaves_out_and_prefers_a_place_that_works() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.service("svc_db", ServiceKind::Database, LOCAL_SERVER, None).await;
        let names = json!(["the database reports"]);
        let whole = shop.backup("svc_db", &shop.far, |row| {
            row.left_out = Set(Some(Json(names.clone())));
        });
        let whole = whole.await;
        let found = shop.one("svc_db").await;
        assert_eq!(found["safe"]["left_out"], names);
        assert_eq!(found["safe"]["store_fails"], false);

        let broken = shop.store("Broken", "https://dav2.example.com/").await;
        let lost = shop.backup("svc_db", &broken, |_| ()).await;
        assert_eq!(shop.one("svc_db").await["safe"]["backup_id"], json!(lost));
        // Its check fails after that.
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        // The first check, from when it was added, is over by now.
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let over = Expr::value(JobState::Done);
        let first = jobs::Entity::update_many().col_expr(jobs::Column::State, over);
        first.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let check = format!("POST /backup-stores/{broken}/check");
        shop.web.call(&shop.cookie, &check, json!({})).await.is(200);
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        let jobs = jobs::Entity::find().order_by_desc(jobs::Column::Id).all(&*tx).await.unwrap();
        let job = jobs.into_iter().find(|job| job.payload.0["store_id"] == *broken).unwrap();
        let mut job = job.into_active_model();
        job.state = Set(JobState::Failed);
        job.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let found = shop.one("svc_db").await;
        // That one is older, but surely there.
        assert_eq!(found["safe"]["backup_id"], json!(whole));
    })
    .await;
}

#[tokio::test]
async fn a_folder_of_podnests_server_is_safe_for_another_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.service("svc_db", ServiceKind::Database, "srv_two", None).await;
        let here = shop.backup("svc_db", "bst_here", |_| ()).await;
        assert_eq!(shop.one("svc_db").await["safe"]["backup_id"], json!(here));
    })
    .await;
}

#[tokio::test]
async fn apps_count_only_with_data_and_the_worst_comes_first() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (app, volume) = (ServiceKind::App, VolumeKind::Volume);
        shop.service("svc_a", app, LOCAL_SERVER, Some(volume)).await;
        shop.service("svc_b", app, LOCAL_SERVER, Some(volume)).await;
        shop.service("svc_c", app, LOCAL_SERVER, Some(VolumeKind::Folder)).await;
        shop.service("svc_plain", app, LOCAL_SERVER, None).await;
        shop.service("svc_file", app, LOCAL_SERVER, Some(VolumeKind::File)).await;
        shop.backup("svc_b", &shop.far, |_| ()).await;
        shop.backup("svc_a", &shop.far, |_| ()).await;
        let plan = backup_plans::ActiveModel {
            id: Set("bpl_a".into()),
            service_id: Set(Some("svc_a".into())),
            part: Set(None),
            store_id: Set(shop.far.clone()),
            schedule: Set("0 3 * * *".into()),
            time_zone: Set("UTC".into()),
            keep_count: Set(None),
            keep_days: Set(None),
            enabled: Set(true),
        };
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        backup_plans::Entity::insert(plan).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let all = shop.read().await;
        let of = |key: &str| {
            let all = all["services"].as_array().unwrap().iter();
            all.map(|one| one[key].clone()).collect::<Vec<_>>()
        };
        assert_eq!(of("id"), ["svc_c", "svc_b", "svc_a"]);
        assert_eq!(of("planned"), [false, false, true]);
        assert_eq!(of("folders"), [json!(["/data"]), json!([]), json!([])]);
        assert_eq!(of("project_name"), ["Shop", "Shop", "Shop"]);
        assert_eq!(all["without_data"], 2);
    })
    .await;
}

#[tokio::test]
async fn other_teams_see_nothing_of_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.service("svc_db", ServiceKind::Database, LOCAL_SERVER, None).await;
        let other = Team::add(&shop.web.cx, "other").await;
        let cookie = shop.web.session(&other.owner).await;
        let seen = shop.web.call(&cookie, "GET /at-risk", Value::Null).await.is(200);
        assert_eq!(seen, json!({ "services": [], "without_data": 0 }));
    })
    .await;
}
