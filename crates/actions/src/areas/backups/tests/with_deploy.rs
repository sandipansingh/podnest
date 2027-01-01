//! Which copy of the database goes back with an app, and who may do that.

use podnest_core::created_at_ms;
use podnest_db::{
    entities::{limits, servers},
    kinds::{DeployState, DeployTrigger, ScopeType, ServerKind, ServiceKind, SourceKind},
};

use super::*;
use crate::{
    areas::{
        databases::ConnectApp,
        deploys::{CreateDeploy, ResumeDeploys, Rollback},
        moves::{Left, MoveService, save_left},
        servers::ONLINE,
        services::{CreateService, SourceSpec},
        spread::Spread,
        volumes::DeleteVolume,
    },
    preview,
};

/// An app whose database is that of the shop.
struct Site<'a> {
    shop: &'a Shop,
    id: String,
}

impl<'a> Site<'a> {
    async fn new(shop: &'a Shop) -> Self {
        let database = services::Entity::find_by_id(&shop.service).one(shop.cx.db.read()).await;
        let environment = database.unwrap().unwrap().environment_id;
        let mut app = CreateService::new(&environment, ServiceKind::App, "Site");
        let repo = Some("https://git.example/site.git".into());
        app.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Git) });
        let id = shop.run(app).await.0.id;
        Self { shop, id }
    }

    /// A version that is ready. It found and left the database with these structures.
    async fn version(&self, before: &str, after: &str, copy: Option<&str>) -> String {
        let mark = |structure: &str| Some(format!("{}:{structure}", self.shop.service));
        let id = self.shop.run(CreateDeploy::new(&self.id, None)).await.0.id;
        self.shop.finish_jobs().await;
        let tx = self.shop.cx.db.begin_write().await.unwrap();
        let now = created_at_ms(&new_id("now")).unwrap();
        deploys::ActiveModel {
            id: Set(id.clone()),
            state: Set(DeployState::Ready),
            image: Set(Some("image".into())),
            schema_before: Set(mark(before)),
            schema_after: Set(mark(after)),
            database_backup_id: Set(copy.map(str::to_owned)),
            started_at: Set(Some(now)),
            ready_at: Set(Some(now)),
            live_at: Set(Some(now)),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        services::ActiveModel {
            id: Set(self.id.clone()),
            live_deploy_id: Set(Some(id.clone())),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// Makes an earlier version live again, as engine does.
    async fn live_again(&self, deploy: &str) {
        let tx = self.shop.cx.db.begin_write().await.unwrap();
        services::ActiveModel {
            id: Set(self.id.clone()),
            live_deploy_id: Set(Some(deploy.to_owned())),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        let live_at = Set(created_at_ms(&new_id("now")));
        deploys::ActiveModel { id: Set(deploy.to_owned()), live_at, ..Default::default() }
            .update(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    }

    /// A finished backup, some time after everything before it.
    async fn copy(&self) -> String {
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        let id = self.shop.backup().await;
        self.shop.state(&id, BackupState::Done).await;
        self.shop.finish_jobs().await;
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        id
    }

    /// The copy that would go back with this version.
    async fn chosen(&self, deploy: &str) -> Result<String> {
        let back = GoBackWithDatabase::new(deploy);
        let change = preview(&self.shop.cx, &self.shop.team.admin, back).await?;
        Ok(change.after["backup_id"].as_str().unwrap().to_owned())
    }
}

#[tokio::test]
async fn a_version_gets_the_copy_from_before_the_structure_changed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let site = Site::new(&shop).await;
        let one = site.version("a", "a", None).await;
        let early = site.copy().await;
        let two = site.version("a", "a", Some(&early)).await;
        let late = site.copy().await;
        let three = site.version("a", "b", Some(&late)).await;
        let after = site.copy().await;
        let four = site.version("b", "b", Some(&after)).await;
        // The newest data that both of the old versions can still read.
        assert_eq!(site.chosen(&one).await.unwrap(), late);
        assert_eq!(site.chosen(&two).await.unwrap(), late);
        assert_eq!(site.chosen(&three).await.unwrap(), after);
        assert_eq!(site.chosen(&four).await.unwrap_err().code(), "conflict", "it is live");

        // A copy that failed its check is not used, so the last good one is.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let bad = Set(Some("It is damaged".to_owned()));
        backups::ActiveModel { id: Set(late), verify_result: bad, ..Default::default() }
            .update(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(site.chosen(&one).await.unwrap(), early);
        // This one has none left from its own time.
        let error = site.chosen(&two).await.unwrap_err();
        assert!(error.public_message().contains("no copy"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn going_back_with_the_database_says_what_is_lost_and_can_be_undone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let site = Site::new(&shop).await;
        let one = site.version("a", "a", None).await;
        let copy = site.copy().await;
        let two = site.version("a", "b", Some(&copy)).await;

        let code = preview(&shop.cx, &shop.team.admin, Rollback { deploy_id: one.clone() }).await;
        assert!(code.unwrap().warnings.join(" ").contains("another structure"));
        let back = || GoBackWithDatabase::new(&one);
        assert!(matches!(GoBackWithDatabase::RISK, crate::Risk::Risky));
        let change = preview(&shop.cx, &shop.team.admin, back()).await.unwrap();
        assert!(change.warnings[0].starts_with("Everything that was saved in Shop DB after 20"));
        assert_eq!(change.after["data_from"], json!(created_at_ms(&copy)));

        let member = run(&shop.cx, &shop.team.member, back()).await;
        assert_eq!(member.expect_err("an error").code(), "forbidden");

        let (_, event) = shop.run(back()).await;
        let job = shop.job().await;
        let saved = shop.rows().await.pop().unwrap();
        assert_eq!(saved.reason, BackupReason::BeforeRestore);
        assert_eq!(job.group_key, Some(shop.service.clone()), "in line with other changes");
        assert_eq!(
            job.payload.0,
            json!({
                "handler": GO_BACK, "service_id": site.id, "deploy_id": one,
                "backup_id": copy, "before_id": saved.id, "paused_at": job.payload.0["paused_at"],
            })
        );
        assert!(is_going_back(shop.cx.db.read(), &site.id).await.unwrap());
        assert_eq!(shop.fails(back()).await.code(), "conflict", "once at a time");
        let refused = shop.fails(CreateDeploy::new(&site.id, None)).await;
        assert!(refused.public_message().contains("being taken back"), "{refused}");
        assert_eq!(shop.fails(Rollback { deploy_id: one.clone() }).await.code(), "conflict");
        let resume = ResumeDeploys { service_id: site.id.clone(), publish_newest: true };
        assert_eq!(shop.fails(resume).await.code(), "conflict");
        let moved = shop.fails(MoveService::new(&site.id, "srv_2")).await;
        assert!(moved.public_message().contains("being taken back"), "{moved}");
        // Nobody would repeat a push, so engine lets it wait.
        let mut push = CreateDeploy::new(&site.id, None);
        push.trigger = DeployTrigger::Push;
        preview(&shop.cx, &shop.team.admin, push).await.unwrap();

        // Engine does it.
        shop.finish_jobs().await;
        shop.state(&saved.id, BackupState::Done).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let live = Set(Some(one.clone()));
        services::ActiveModel {
            id: Set(site.id.clone()),
            live_deploy_id: live,
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        shop.undo(&event).await;
        let job = shop.job().await.payload.0;
        assert_eq!((&job["deploy_id"], &job["backup_id"]), (&json!(two), &json!(saved.id)));
    })
    .await;
}

#[tokio::test]
async fn it_waits_for_a_running_deploy_and_needs_the_right_database() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let site = Site::new(&shop).await;
        let one = site.version("a", "a", None).await;
        let copy = site.copy().await;
        site.version("a", "a", Some(&copy)).await;
        assert_eq!(site.chosen(&one).await.unwrap(), copy);

        // The version on a server that the app left would go on writing to the database.
        let old = Left {
            server_id: "srv_2".into(),
            deploy_id: one.clone(),
            until_ms: i64::MAX,
            ..Left::default()
        };
        // Nothing runs there if it only has a copy of the data.
        let copy = Left { data: true, ..old.clone() };
        for (left, may) in [(vec![old], false), (vec![copy], true), (Vec::new(), true)] {
            let tx = shop.cx.db.begin_write().await.unwrap();
            save_left(&tx, &site.id, &left).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(site.chosen(&one).await.is_ok(), may);
        }

        let running = shop.run(CreateDeploy::new(&site.id, None)).await.0.id;
        let error = site.chosen(&one).await.unwrap_err();
        assert!(error.public_message().contains("is running"), "{error}");

        let tx = shop.cx.db.begin_write().await.unwrap();
        deploys::Entity::delete_by_id(&running).exec(&*tx).await.unwrap();
        let none = Set(None);
        deploys::ActiveModel {
            id: Set(one.clone()),
            schema_before: none.clone(),
            schema_after: none,
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let error = site.chosen(&one).await.unwrap_err();
        assert!(error.public_message().contains("does not know which database"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn an_app_with_copies_on_other_servers_does_not_go_back_with_its_database() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let site = Site::new(&shop).await;
        let one = site.version("a", "a", None).await;
        let copy = site.copy().await;
        site.version("a", "a", Some(&copy)).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("srv_b".into()),
            name: Set("Server b".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("b.example.com".into())),
            status: Set(ONLINE.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        // Each copy would go on writing to the database.
        shop.run(Spread::new(&site.id, ["srv_b"])).await;
        shop.finish_jobs().await;
        let error = site.chosen(&one).await.unwrap_err();
        assert!(error.public_message().contains("one server first"), "{error}");
        // The one that leaves still runs for a moment.
        shop.run(Spread::new(&site.id, Vec::<String>::new())).await;
        assert!(site.chosen(&one).await.is_err());
        shop.finish_jobs().await;
        assert_eq!(site.chosen(&one).await.unwrap(), copy);

        shop.run(GoBackWithDatabase::new(&one)).await;
        let error = shop.fails(Spread::new(&site.id, ["srv_b"])).await;
        assert!(error.public_message().contains("being taken back"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_copy_before_a_deploy_goes_where_the_backups_go() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let save = async || {
            let tx = shop.cx.db.begin_write().await.unwrap();
            let id = save_before_deploy(&shop.cx, &tx, &shop.service).await.unwrap();
            tx.commit().await.unwrap();
            id
        };
        assert_eq!(save().await, None, "there is no place yet");
        shop.plan().await;
        let id = save().await.unwrap();
        let row = shop.rows().await.pop().unwrap();
        assert_eq!((row.id, row.store_id), (id, shop.store.clone()));
        assert_eq!(row.reason, BackupReason::BeforeDeploy);
        assert!(row.expires_at.is_some());
    })
    .await;
}

#[tokio::test]
async fn the_copy_is_from_the_last_time_the_version_was_live() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let site = Site::new(&shop).await;
        let one = site.version("a", "a", None).await;
        let first = site.copy().await;
        let two = site.version("a", "b", Some(&first)).await;
        shop.run(GoBackWithDatabase::new(&one)).await;
        let saved = shop.rows().await.pop().unwrap().id;
        shop.finish_jobs().await;
        shop.state(&saved, BackupState::Done).await;
        site.live_again(&one).await;
        // Version one runs for weeks, with its own backups.
        let weeks_later = site.copy().await;
        assert_eq!(site.chosen(&two).await.unwrap(), saved, "not one with the older structure");
        site.version("a", "b", Some(&weeks_later)).await;
        assert_eq!(site.chosen(&one).await.unwrap(), weeks_later);
        assert_eq!(site.chosen(&two).await.unwrap(), saved);

        // Without that copy there is none for version two, although there are later ones.
        let tx = shop.cx.db.begin_write().await.unwrap();
        backups::Entity::delete_by_id(&saved).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let error = site.chosen(&two).await.unwrap_err();
        assert!(error.public_message().contains("no copy"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn it_names_other_apps_that_use_the_database() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let site = Site::new(&shop).await;
        let one = site.version("a", "a", None).await;
        let copy = site.copy().await;
        site.version("a", "b", Some(&copy)).await;
        let warnings = async || {
            let back = GoBackWithDatabase::new(&one);
            preview(&shop.cx, &shop.team.admin, back).await.unwrap().warnings.join(" ")
        };
        assert!(!warnings().await.contains("also used by"));
        let other = Site::new(&shop).await;
        other.version("b", "b", None).await;
        assert!(warnings().await.contains("Shop DB is also used by Site"));
    })
    .await;
}

#[tokio::test]
async fn a_database_that_is_a_file_follows_the_folders_of_the_apps() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let postgres = shop.service.clone();
        let row = services::Entity::find_by_id(&postgres).one(shop.cx.db.read()).await;
        let new = NewDatabase {
            environment_id: row.unwrap().unwrap().environment_id,
            server_id: LOCAL_SERVER.into(),
            name: "Orders".into(),
            engine: "sqlite".into(),
            ..Default::default()
        };
        let file = shop.run(CreateDatabase::new(new).unwrap()).await.0.id;
        // The live version of this one was noted with the other database.
        let other = Site::new(&shop).await;
        other.version("a", "a", None).await;
        let other = other.id;
        shop.service = file.clone();

        let site = Site::new(&shop).await;
        let folder = shop.run(ConnectApp::new(&file, &site.id, None)).await.0.id;
        let one = site.version("a", "a", None).await;
        let copy = site.copy().await;
        site.version("a", "b", Some(&copy)).await;
        let warnings = async || {
            let back = GoBackWithDatabase::new(&one);
            preview(&shop.cx, &shop.team.admin, back).await.unwrap().warnings.join(" ")
        };
        assert!(!warnings().await.contains("also used by"));
        // It got the folder after its last deploy.
        shop.run(ConnectApp::new(&file, &other, None)).await;
        assert!(warnings().await.contains("Orders is also used by Site"));

        // The earlier version would start without the file, and the others would lose their data.
        shop.run(DeleteVolume { service_id: site.id.clone(), id: folder }).await;
        let error = shop.fails(GoBackWithDatabase::new(&one)).await;
        assert!(error.public_message().contains("no longer has the folder"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_failed_build_does_not_count_as_the_next_version() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let site = Site::new(&shop).await;
        let one = site.version("a", "a", None).await;
        site.copy().await;
        let broken = shop.run(CreateDeploy::new(&site.id, None)).await.0.id;
        shop.finish_jobs().await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        deploys::ActiveModel {
            id: Set(broken),
            state: Set(DeployState::Failed),
            started_at: Set(created_at_ms(&new_id("now"))),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let weeks_later = site.copy().await;
        site.version("a", "a", Some(&weeks_later)).await;
        assert_eq!(site.chosen(&one).await.unwrap(), weeks_later);
    })
    .await;
}

#[tokio::test]
async fn a_larger_version_needs_room_in_the_limits() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let site = Site::new(&shop).await;
        let one = site.version("a", "a", None).await;
        let copy = site.copy().await;
        let two = site.version("a", "a", Some(&copy)).await;
        let set = async |small: bool, memory_mb: Option<i64>| {
            let tx = shop.cx.db.begin_write().await.unwrap();
            if small {
                let settings = Set(Json(json!({ "memory_mb": 16 })));
                deploys::ActiveModel {
                    id: Set(two.clone()),
                    settings: settings.clone(),
                    ..Default::default()
                }
                .update(&*tx)
                .await
                .unwrap();
                services::ActiveModel { id: Set(site.id.clone()), settings, ..Default::default() }
                    .update(&*tx)
                    .await
                    .unwrap();
            }
            limits::Entity::delete_many().exec(&*tx).await.unwrap();
            limits::Entity::insert(limits::ActiveModel {
                id: Set(new_id("lim")),
                scope_type: Set(ScopeType::Team),
                scope_id: Set(shop.team.id.clone()),
                memory_mb: Set(memory_mb),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        };
        // The database may use its 1024 MB as well.
        set(true, Some(1124)).await;
        let error = shop.fails(GoBackWithDatabase::new(&one)).await;
        assert!(error.public_message().contains("MB"), "{error}");
        assert!(!is_going_back(shop.cx.db.read(), &site.id).await.unwrap());
        set(false, Some(2000)).await;
        shop.run(GoBackWithDatabase::new(&one)).await;

        // Until it is over, the larger version counts for everything else.
        set(false, Some(1600)).await;
        let app = services::Entity::find_by_id(&site.id).one(shop.cx.db.read()).await;
        let environment = app.unwrap().unwrap().environment_id;
        let another = || CreateService::new(&environment, ServiceKind::App, "Another");
        assert_eq!(shop.fails(another()).await.code(), "conflict");
        let end = async |ended: bool| {
            let job = shop.job().await;
            let mut payload = job.payload.clone();
            payload.0["ended"] = json!(ended);
            let mut job = job.into_active_model();
            (job.state, job.payload) = (Set(JobState::Failed), Set(payload));
            let tx = shop.cx.db.begin_write().await.unwrap();
            job.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        // engine has not decided yet which version runs.
        end(false).await;
        assert_eq!(shop.fails(another()).await.code(), "conflict");
        end(true).await;
        shop.run(another()).await;
    })
    .await;
}
