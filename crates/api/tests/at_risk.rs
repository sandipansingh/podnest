//! What would be gone if a server is lost today.

mod common;

use common::Web;
use podnest_actions::{LOCAL_SERVER, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    entities::{backup_plans, backup_stores, backups, environments, servers, services, volumes},
    kinds::{BackupReason, BackupState, ServerKind, ServiceKind, StoreKind, VolumeKind},
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

struct Shop {
    web: Web,
    cookie: String,
    environment: String,
    team: Team,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let cookie = web.session(&team.owner).await;
        web.new_project(&cookie, &team, "Shop").await;
        let environment = environments::Entity::find().one(web.cx.db.read()).await;
        let environment = environment.unwrap().unwrap().id;
        let shop = Self { web, cookie, environment, team };
        let tx = shop.web.cx.db.begin_write().await.unwrap();
        for (id, kind) in [("bst_here", StoreKind::Local), ("bst_far", StoreKind::S3)] {
            let store = backup_stores::ActiveModel {
                id: Set(id.into()),
                team_id: Set(shop.team.id.clone()),
                kind: Set(kind),
                name: Set(id.into()),
                settings_sealed: Set(String::new().into()),
            };
            backup_stores::Entity::insert(store).exec_without_returning(&*tx).await.unwrap();
        }
        let server = servers::ActiveModel {
            id: Set("srv_two".into()),
            name: Set("Two".into()),
            kind: Set(ServerKind::Ssh),
            roles: Set(Json(json!(["run"]))),
            builds_at_once: Set(1),
            status: Set("ready".into()),
            ..Default::default()
        };
        servers::Entity::insert(server).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop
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

        let far = shop.backup("svc_db", "bst_far", |row| row.verified_at = Set(Some(5))).await;
        let found = shop.one("svc_db").await;
        assert_eq!(found["safe"]["backup_id"], json!(far));
        assert_eq!(found["safe"]["checked"], true);
        // The newest one is outside, so nothing newer would be lost.
        assert_eq!(found["same_server"], Value::Null);

        // None of these would bring the data back.
        shop.backup("svc_db", "bst_far", |row| row.state = Set(BackupState::Failed)).await;
        shop.backup("svc_db", "bst_far", |row| row.verify_result = Set(Some("Bad.".into()))).await;
        shop.backup("svc_db", "bst_far", |row| row.reason = Set(BackupReason::BeforeRestore)).await;
        shop.backup("svc_db", "bst_far", |row| row.part = Set(Some("db".into()))).await;
        let found = shop.one("svc_db").await;
        assert_eq!(found["safe"]["backup_id"], json!(far));
        assert_eq!(found["parts"][0]["name"], "db");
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
        shop.backup("svc_b", "bst_far", |_| ()).await;
        shop.backup("svc_a", "bst_far", |_| ()).await;
        let plan = backup_plans::ActiveModel {
            id: Set("bpl_a".into()),
            service_id: Set(Some("svc_a".into())),
            part: Set(None),
            store_id: Set("bst_far".into()),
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
