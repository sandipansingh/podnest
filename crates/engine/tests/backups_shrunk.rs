//! Messages about a planned backup that is suddenly much smaller, from the saved sizes to the message
//! that waits to be sent. It needs no Docker.

use podnest_actions::{
    Cx, Outcome,
    areas::{
        backups::PODNEST,
        notifications::{CreateNotificationTarget, Fields},
        projects::CreateProject,
    },
    run,
    testing::Team,
};
use podnest_core::Secret;
use podnest_db::{
    Db,
    entities::{alerts, backup_plans, backup_stores, backups, environments, jobs, services},
    kinds::{AlertState, BackupReason, BackupState, ServiceKind, StoreKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder, sea_query::Expr,
    },
    testing::both,
};
use podnest_engine::backups::shrunk::check;

const MB: i64 = 1024 * 1024;

/// A team with one app that is backed up, and a place that gets all messages.
struct Shop {
    cx: Cx,
    made: std::sync::atomic::AtomicUsize,
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = CreateProject::new(&team.id, "shop");
        let Outcome::Done { value, .. } = run(&cx, &team.owner, project).await.unwrap() else {
            panic!("it waits for approval");
        };
        let url = [("url".to_owned(), Some(Secret::from("https://example.com/hook".to_owned())))];
        let place = CreateNotificationTarget::new(
            team.id.clone(),
            "webhook".into(),
            "Hook".into(),
            Fields::from(url),
            vec!["*".into()],
        );
        run(&cx, &team.owner, place).await.unwrap();
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(value.id))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let tx = cx.db.begin_write().await.unwrap();
        let service = services::ActiveModel {
            id: Set("svc_shop".into()),
            environment_id: Set(environment.id),
            server_id: Set("srv_local".into()),
            kind: Set(ServiceKind::App),
            name: Set("shop".into()),
            slug: Set("shop".into()),
            ..Default::default()
        };
        service.insert(&*tx).await.unwrap();
        let store = backup_stores::ActiveModel {
            id: Set("bst_far".into()),
            team_id: Set(team.id.clone()),
            kind: Set(StoreKind::S3),
            name: Set("Far".into()),
            settings_sealed: Set(String::new().into()),
        };
        backup_stores::Entity::insert(store).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let shop = Self { cx, made: Default::default() };
        shop.plan("bpl_shop", Some("svc_shop")).await;
        shop
    }

    async fn plan(&self, id: &str, service_id: Option<&str>) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let plan = backup_plans::ActiveModel {
            id: Set(id.into()),
            service_id: Set(service_id.map(str::to_owned)),
            part: Set(None),
            store_id: Set("bst_far".into()),
            schedule: Set("0 3 * * *".into()),
            time_zone: Set("UTC".into()),
            keep_count: Set(None),
            keep_days: Set(None),
            enabled: Set(true),
        };
        backup_plans::Entity::insert(plan).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The next backup has this size.
    async fn backup(&self, plan: &str, size: i64, state: BackupState, broken: bool) {
        self.backup_of(plan, (size, None), state, broken).await;
    }

    /// And its files had this size before they were made smaller.
    async fn backup_of(
        &self,
        plan: &str,
        (size, plain): (i64, Option<i64>),
        state: BackupState,
        broken: bool,
    ) {
        let number = self.made.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let plans = backup_plans::Entity::find_by_id(plan).one(self.cx.db.read()).await;
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = backups::ActiveModel {
            id: Set(format!("bak_{number:04}")),
            plan_id: Set(Some(plan.into())),
            service_id: Set(plans.unwrap().unwrap().service_id),
            store_id: Set("bst_far".into()),
            state: Set(state),
            size_bytes: Set(Some(size)),
            plain_bytes: Set(plain),
            checksum: Set(Some("5e".into())),
            reason: Set(BackupReason::Schedule),
            verify_result: Set(broken.then(|| "It is damaged.".into())),
            ..Default::default()
        };
        backups::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        check(&self.cx, Some("deploy.test")).await.unwrap();
    }

    async fn sizes(&self, sizes: &[i64]) {
        for size in sizes {
            self.backup("bpl_shop", *size, BackupState::Done, false).await;
        }
    }

    /// The messages since the last time somebody asked.
    async fn told(&self) -> Vec<serde_json::Value> {
        let rows = jobs::Entity::find().order_by_asc(jobs::Column::Id);
        let rows = rows.all(self.cx.db.read()).await.unwrap();
        let tx = self.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        rows.into_iter().map(|job| job.payload.0["notice"].clone()).collect()
    }

    async fn open(&self) -> usize {
        let open = alerts::Entity::find().filter(alerts::Column::State.eq(AlertState::Open));
        open.all(self.cx.db.read()).await.unwrap().len()
    }
}

#[tokio::test]
async fn a_team_hears_once_that_a_backup_shrank_and_that_it_is_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.sizes(&[40 * MB, 41 * MB, 42 * MB]).await;
        assert_eq!(shop.told().await.len(), 0);

        shop.sizes(&[3 * MB, 3 * MB]).await;
        let told = shop.told().await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["event"], "backup.shrunk");
        assert_eq!(told[0]["title"], "The backup of shop is much smaller than usual");
        let text = told[0]["text"].as_str().unwrap();
        assert!(text.contains("3.0 MB") && text.contains("about 41 MB"), "{text}");
        assert!(told[0]["url"].as_str().unwrap().ends_with("/apps/svc_shop/backups"), "{told:?}");

        shop.sizes(&[42 * MB, 42 * MB]).await;
        let told = shop.told().await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["title"], "The backup of shop has its usual size again");
        assert_eq!(shop.open().await, 0);
    })
    .await;
}

/// Old backups hold files as they are, and so does a new one if nobody could count the files.
#[tokio::test]
async fn files_that_take_less_room_are_not_missing() {
    const PACKED: (i64, Option<i64>) = (4 * MB, Some(40 * MB));
    const AS_IT_IS: (i64, Option<i64>) = (40 * MB, None);
    both(|db| async move {
        let shop = Shop::new(db).await;
        for (before, newest) in [(AS_IT_IS, PACKED), (PACKED, AS_IT_IS), (AS_IT_IS, PACKED)] {
            for sizes in [before; 5].into_iter().chain([newest]) {
                shop.backup_of("bpl_shop", sizes, BackupState::Done, false).await;
                assert_eq!((shop.told().await.len(), shop.open().await), (0, 0), "{sizes:?}");
            }
        }
        // Files are gone, though the backup is as large as the one before.
        shop.backup_of("bpl_shop", (4 * MB, Some(5 * MB)), BackupState::Done, false).await;
        let told = shop.told().await;
        assert_eq!(told.len(), 1, "{told:?}");
        let text = told[0]["text"].as_str().unwrap();
        assert!(text.contains("holds 5.0 MB") && text.contains("about 40 MB"), "{text}");
    })
    .await;
}

/// Nobody knows how large the files in them were before.
#[tokio::test]
async fn backups_found_again_after_a_lost_server_say_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.sizes(&[40 * MB, 40 * MB, 40 * MB, 40 * MB]).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let newest = backups::Entity::find_by_id("bak_0003").one(&*tx).await.unwrap().unwrap();
        let mut newest = newest.into_active_model();
        newest.size_bytes = Set(Some(4 * MB));
        newest.checksum = Set(None);
        newest.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        check(&shop.cx, None).await.unwrap();
        assert_eq!((shop.told().await.len(), shop.open().await), (0, 0));

        // The next one is compared with those from before.
        shop.sizes(&[3 * MB]).await;
        assert_eq!((shop.told().await.len(), shop.open().await), (1, 1));
    })
    .await;
}

#[tokio::test]
async fn small_becomes_usual_without_a_word() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.sizes(&[40 * MB, 40 * MB, 40 * MB, 3 * MB]).await;
        assert_eq!((shop.told().await.len(), shop.open().await), (1, 1));
        shop.sizes(&[3 * MB, 3 * MB, 3 * MB]).await;
        assert_eq!((shop.told().await.len(), shop.open().await), (0, 0));
    })
    .await;
}

#[tokio::test]
async fn backups_that_failed_or_are_broken_say_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.sizes(&[40 * MB, 40 * MB, 40 * MB]).await;
        shop.backup("bpl_shop", MB, BackupState::Failed, false).await;
        shop.backup("bpl_shop", MB, BackupState::Done, true).await;
        assert_eq!((shop.told().await.len(), shop.open().await), (0, 0));
    })
    .await;
}

#[tokio::test]
async fn podnests_own_data_counts_too_and_a_plan_that_is_off_is_forgotten() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        assert_eq!(PODNEST, "podnest");
        shop.plan("bpl_own", None).await;
        for size in [9 * MB, 9 * MB, MB] {
            shop.backup("bpl_own", size, BackupState::Done, false).await;
        }
        let told = shop.told().await;
        assert_eq!(told[0]["title"], "The backup of Podnest is much smaller than usual");
        assert_eq!(told[0]["url"], "https://deploy.test/backups");

        let tx = shop.cx.db.begin_write().await.unwrap();
        let plan = backup_plans::Entity::find_by_id("bpl_own").one(&*tx).await.unwrap().unwrap();
        let mut plan = plan.into_active_model();
        plan.enabled = Set(false);
        plan.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        check(&shop.cx, None).await.unwrap();
        assert_eq!((shop.told().await.len(), shop.open().await), (0, 0));
    })
    .await;
}

#[tokio::test]
async fn an_app_in_the_bin_says_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.sizes(&[40 * MB, 40 * MB, 40 * MB, 3 * MB]).await;
        assert_eq!((shop.told().await.len(), shop.open().await), (1, 1));
        let tx = shop.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::DeletedAt, Expr::value(1))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        shop.sizes(&[40 * MB]).await;
        assert_eq!((shop.told().await.len(), shop.open().await), (0, 0));
    })
    .await;
}
