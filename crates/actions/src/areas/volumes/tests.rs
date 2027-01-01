use podnest_db::{
    Db,
    entities::{deploys, environments, jobs, services},
    kinds::{DeployState, DeployTrigger, JobState, ServiceKind},
    sea_orm::sea_query::Expr,
    testing::both,
    values::Json,
};

use super::*;
use crate::{
    LOCAL_SERVER, Outcome,
    areas::{
        backups::GoBackWithDatabase,
        databases::{ConnectApp, CreateDatabase, NewDatabase},
        deploys::{ResumeDeploys, Rollback, switch_group},
        projects::CreateProject,
        services::CreateService,
    },
    run,
    testing::Team,
};

#[test]
fn only_a_place_for_the_apps_own_files_is_taken() {
    for (path, clean) in [
        ("/app/uploads", "/app/uploads"),
        (" /app//uploads/ ", "/app/uploads"),
        ("/./data", "/data"),
        ("/etc/shop", "/etc/shop"),
        ("/usr/share/nginx/html", "/usr/share/nginx/html"),
    ] {
        assert_eq!(clean_path(path).unwrap(), clean);
    }
    for path in [
        "",
        "uploads",
        "/",
        "//",
        "/.",
        "/app/../etc",
        "/..",
        "/etc",
        "/etc/",
        "//usr/./bin",
        "/proc",
        "/proc/1",
        "/sys/fs",
        "/dev/shm",
        "/app/\0",
        "/app\n/x",
    ] {
        let error = clean_path(path).unwrap_err();
        assert!(matches!(error, Error::Invalid { .. }), "{path:?}: {error}");
    }
    assert!(clean_path(&format!("/{}", "a".repeat(LONGEST_PATH))).is_err());
}

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
    app: String,
}

impl Shop {
    /// An app with a folder of the server, which only the owner of the install may give.
    async fn new(db: Db) -> (Self, String) {
        let (cx, team) = Team::new(db).await;
        let project = done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await);
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let mut shop = Self { cx, team, environment, app: String::new() };
        shop.app = shop.new_app("Web").await;
        let folder = shop.go(shop.folder()).await;
        (shop, folder)
    }

    fn folder(&self) -> AddServerFolder {
        AddServerFolder::new(&self.app, "Films", "/mnt/films", true, "/films")
    }

    async fn new_app(&self, name: &str) -> String {
        self.go(CreateService::new(&self.environment, ServiceKind::App, name)).await
    }

    async fn go<A: Action<Output = Ref>>(&self, action: A) -> String {
        done(run(&self.cx, &self.team.owner, action).await)
    }

    /// An admin may do it to other apps, but not beside a folder of the server.
    async fn needs_the_owner<A: Action>(&self, action: A) {
        let result = run(&self.cx, &self.team.admin, action).await.map(drop);
        match result {
            Err(Error::Forbidden { permission }) => assert_eq!(permission, "servers.mount"),
            other => panic!("{}: {other:?}", A::NAME),
        }
    }

    /// A version whose ID says when it was made: "0" is long ago, "7" is far in the future.
    async fn deploy(&self, app: &str, time: char, number: i64, state: DeployState) -> String {
        let id = format!("dep_{time}{number:025}");
        let tx = self.cx.db.begin_write().await.unwrap();
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set(id.clone()),
            service_id: Set(app.to_owned()),
            url_id: Set(format!("u{number}")),
            number: Set(number),
            state: Set(state),
            trigger: Set(DeployTrigger::Manual),
            settings: Set(Json(json!({}))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn restarts(&self) -> usize {
        let mine = jobs::Column::GroupKey.eq(switch_group(&self.app));
        jobs::Entity::find().filter(mine).all(self.cx.db.read()).await.unwrap().len()
    }
}

fn done(result: Result<Outcome<Ref>>) -> String {
    match result.unwrap() {
        Outcome::Done { value, .. } => value.id,
        _ => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn whatever_brings_files_beside_a_server_folder_needs_the_owner() {
    both(|db| async move {
        let (shop, folder) = Shop::new(db).await;
        let new = NewDatabase {
            environment_id: shop.environment.clone(),
            server_id: LOCAL_SERVER.into(),
            name: "Data".into(),
            engine: "sqlite".into(),
            ..Default::default()
        };
        let database = shop.go(CreateDatabase::new(new).unwrap()).await;
        shop.needs_the_owner(CreateVolume::new(&shop.app, "Code", "/app")).await;
        shop.needs_the_owner(ConnectApp::new(&database, &shop.app, Some("/app".into()))).await;
        shop.go(ConnectApp::new(&database, &shop.app, None)).await;
        // Another app that writes into the same folder reaches it too.
        let other = shop.new_app("Mail").await;
        let connect = || ConnectApp::new(&database, &other, None);
        shop.needs_the_owner(connect()).await;
        let row = shop.go(connect()).await;
        shop.go(DeleteVolume { service_id: other, id: row.clone() }).await;
        shop.needs_the_owner(RestoreVolume { id: row }).await;
        let delete = DeleteVolume { service_id: shop.app.clone(), id: folder.clone() };
        run(&shop.cx, &shop.team.admin, delete).await.unwrap();
        shop.needs_the_owner(RestoreVolume { id: folder }).await;
    })
    .await;
}

#[tokio::test]
async fn a_server_folder_is_taken_away_at_once() {
    both(|db| async move {
        let (shop, folder) = Shop::new(db).await;
        let live = shop.deploy(&shop.app, '0', 1, DeployState::Ready).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::LiveDeployId, Expr::value(live))
            .filter(services::Column::Id.eq(&*shop.app))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let before = shop.restarts().await;
        let volume = shop.go(CreateVolume::new(&shop.app, "Uploads", "/uploads")).await;
        shop.go(DeleteVolume { service_id: shop.app.clone(), id: volume }).await;
        assert_eq!(shop.restarts().await, before);
        shop.go(DeleteVolume { service_id: shop.app.clone(), id: folder }).await;
        assert_eq!(shop.restarts().await, before + 1);
    })
    .await;
}

#[tokio::test]
async fn a_version_from_before_a_server_folder_needs_the_owner_to_go_live() {
    both(|db| async move {
        let (shop, _) = Shop::new(db).await;
        let app = &shop.app;
        let old = shop.deploy(app, '0', 1, DeployState::Ready).await;
        let go = |deploy_id: &str| Rollback { deploy_id: deploy_id.into() };
        shop.needs_the_owner(go(&old)).await;
        shop.needs_the_owner(GoBackWithDatabase::new(&old)).await;
        let resume = || ResumeDeploys { service_id: app.clone(), publish_newest: true };
        shop.needs_the_owner(resume()).await;
        // One that came later was made by people who knew.
        let new = shop.deploy(app, '7', 2, DeployState::Ready).await;
        run(&shop.cx, &shop.team.admin, go(&new)).await.unwrap();
        run(&shop.cx, &shop.team.admin, resume()).await.unwrap();

        // It would go live with the folder, whoever sent it.
        let other = shop.new_app("Mail").await;
        shop.deploy(&other, '0', 3, DeployState::Building).await;
        let folder = AddServerFolder::new(&other, "Films", "/mnt/films", true, "/films");
        let error = run(&shop.cx, &shop.team.owner, folder).await.map(drop).unwrap_err();
        assert!(error.public_message().contains("on its way"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn no_server_folder_comes_while_an_app_goes_back() {
    both(|db| async move {
        let (shop, folder) = Shop::new(db).await;
        let other = shop.new_app("Mail").await;
        let old = shop.deploy(&other, '0', 1, DeployState::Ready).await;
        run(&shop.cx, &shop.team.admin, Rollback { deploy_id: old }).await.unwrap();
        let films = || AddServerFolder::new(&other, "Films", "/mnt/films", true, "/films");
        let error = run(&shop.cx, &shop.team.owner, films()).await.map(drop).unwrap_err();
        assert!(error.public_message().contains("on its way"), "{error}");

        // The same for one that comes back from the bin.
        shop.go(DeleteVolume { service_id: shop.app.clone(), id: folder.clone() }).await;
        let old = shop.deploy(&shop.app, '0', 2, DeployState::Ready).await;
        run(&shop.cx, &shop.team.admin, Rollback { deploy_id: old }).await.unwrap();
        let restore = || RestoreVolume { id: folder.clone() };
        let error = run(&shop.cx, &shop.team.owner, restore()).await.map(drop).unwrap_err();
        assert!(error.public_message().contains("on its way"), "{error}");

        let tx = shop.cx.db.begin_write().await.unwrap();
        jobs::Entity::update_many()
            .col_expr(jobs::Column::State, Expr::value(JobState::Done))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        shop.go(films()).await;
        shop.go(restore()).await;
    })
    .await;
}
