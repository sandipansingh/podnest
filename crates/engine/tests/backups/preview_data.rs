//! The data of previews, from a backup to a database of their own.

use std::time::{Duration, Instant};

use podnest_actions::{
    Actor,
    areas::{
        env_vars::CreateEnvVar,
        previews::{
            ClosePreview, Copied, DataState, HiddenData, Pull, RetryPreviewData, SetPreviewData,
            SetPreviews, UpdatePreview, all_details, copied,
        },
        services::{CreateService, SourceSpec},
    },
    run,
};
use podnest_core::Secret;
use podnest_db::{
    entities::{deploys, environments, previews, services},
    kinds::{EnvironmentKind, ScopeType, ServiceKind, SourceKind},
    queue::{self, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use podnest_engine::{databases::Databases, previews::data::fill};
use tokio_util::sync::CancellationToken;

use super::{LOCAL_SERVER, MARIADB, MYSQL, POSTGRES, Sample, Shop, docker};

impl Shop {
    /// An app that uses the database, with previews that get its data.
    async fn app(&self, keep: &[&str]) -> String {
        let mut new = CreateService::new(&self.environment, ServiceKind::App, "Web");
        let repo = Some("https://git.example.com/shop.git".into());
        new.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Git) });
        let app = self.run(new).await.id;
        let url = Secret::from(&*self.url);
        self.run(CreateEnvVar::new(ScopeType::Service, &app, "DATABASE_URL", url)).await;
        self.run(SetPreviews::of_pulls(&app, true)).await;
        let keep = keep.iter().map(|one| (*one).to_owned()).collect();
        let data = HiddenData { database_id: self.service.clone(), keep, hide: Vec::new() };
        self.run(SetPreviewData { service_id: app.clone(), data: Some(data) }).await;
        app
    }

    async fn push(&self, app: &str) -> (previews::Model, Copied) {
        let pull = Pull {
            repo: "shop".into(),
            number: 7,
            title: "Search".into(),
            branch: "search".into(),
            commit: "1".repeat(40),
            into: "main".into(),
            from_fork: false,
            open: true,
            author: None,
            from_repo: None,
            changed_at: None,
            labels: None,
            relabeled: false,
            main: None,
        };
        let new = UpdatePreview::new(app, "git", pull);
        run(&self.engine.cx, &Actor::system("git"), new).await.unwrap();
        self.preview().await
    }

    async fn preview(&self) -> (previews::Model, Copied) {
        let db = self.engine.cx.db.read();
        let row = previews::Entity::find().one(db).await.unwrap().unwrap();
        let of_it = services::Entity::find()
            .filter(services::Column::EnvironmentId.eq(&row.environment_id))
            .filter(services::Column::Kind.eq(ServiceKind::App));
        let copy = of_it.one(db).await.unwrap().unwrap();
        let copied = copied(db, &copy.id).await.unwrap().unwrap();
        (row, copied)
    }

    async fn deploys(&self) -> usize {
        deploys::Entity::find().all(self.engine.cx.db.read()).await.unwrap().len()
    }

    /// Asks the database of the preview with its own login.
    async fn ask_copy(&self, id: &str, script: &str) -> Result<String, String> {
        let cx = &self.engine.cx;
        let host = self.engine.host(LOCAL_SERVER).await.unwrap();
        let databases = Databases::new(cx.db.clone(), cx.secrets.clone(), host);
        let spec = databases.open(id).await.unwrap().spec;
        let password = spec.password.expose();
        let start = ["exec", &*spec.name, "sh", "-c", script, "client"];
        docker(&[&start[..], &[&spec.username, password, &spec.database, "", ""]].concat())
    }

    /// Removes what previews made in Docker. `Shop` only knows its own environment.
    async fn clean(&self) {
        let places = environments::Entity::find()
            .filter(environments::Column::Kind.eq(EnvironmentKind::Preview))
            .order_by_asc(environments::Column::Id);
        for place in places.all(self.engine.cx.db.read()).await.unwrap() {
            let label = format!("label=dev.podnest.environment={}", place.id);
            for (list, remove) in [
                (vec!["ps", "-aq"], vec!["rm", "-fv"]),
                (vec!["volume", "ls", "-q"], vec!["volume", "rm"]),
                (vec!["network", "ls", "-q"], vec!["network", "rm"]),
            ] {
                let found = docker(&[list, vec!["--filter", &label]].concat()).unwrap();
                for id in found.lines() {
                    docker(&[remove.clone(), vec![id]].concat()).ok();
                }
            }
        }
    }
}

async fn a_preview_gets_hidden_data(shop: Shop) {
    shop.write("zebra@shop.dev");
    let app = shop.app(&[]).await;
    let (row, first) = shop.push(&app).await;

    // Nothing to copy yet.
    assert_eq!(shop.work().await, None);
    let (_, failed) = shop.preview().await;
    assert_eq!((failed.state, failed.database_id), (DataState::Failed, None));
    assert!(failed.reason.unwrap().contains("no finished backup"));
    assert_eq!(shop.deploys().await, 0);

    shop.backup().await;
    // Newer than the backup, so it is not in the copy.
    shop.write("lion@shop.dev");
    shop.run(RetryPreviewData { id: row.id.clone() }).await;
    assert_eq!(shop.work().await, None);
    let (_, done) = shop.preview().await;
    assert_eq!((done.state, done.reason), (DataState::Ready, None));
    let own = done.database_id.unwrap();
    assert_ne!(Some(&own), first.database_id.as_ref());
    let value = shop.ask_copy(&own, shop.sample.read).await.unwrap();
    assert!(value.starts_with('x') && value.ends_with("@example.com"), "{value}");
    assert_eq!(shop.deploys().await, 1);
    shop.holds("lion@shop.dev");
    // The container in which it was hidden is gone.
    let copies = all_details(shop.engine.cx.db.read(), [&*row.id]).await.unwrap();
    let name = format!("name=check-{}-data", copies[&row.id].copy_id);
    for list in [&["ps", "-aq"][..], &["volume", "ls", "-q"]] {
        assert_eq!(docker(&[list, &["--filter", &name]].concat()).unwrap(), "");
    }

    shop.run(ClosePreview { id: row.id, changed_at: None }).await;
    shop.clean().await;
}

async fn with(sample: &'static Sample) {
    let file = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/podnest.db", file.path().display());
    let db = podnest_db::Db::connect(&url).await.unwrap();
    a_preview_gets_hidden_data(Shop::new(db, sample).await).await;
}

#[tokio::test]
async fn a_preview_gets_hidden_data_from_postgres() {
    both(|db| async move { a_preview_gets_hidden_data(Shop::new(db, &POSTGRES).await).await })
        .await;
}

#[tokio::test]
async fn a_preview_gets_hidden_data_from_mysql() {
    with(&MYSQL).await;
}

#[tokio::test]
async fn a_preview_gets_hidden_data_from_mariadb() {
    with(&MARIADB).await;
}

/// The check of the table does not take the hidden values, so there is no data at all.
#[tokio::test]
async fn what_cannot_be_hidden_never_arrives() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("zebra");
        let rule = r#"psql -XqU "$1" -d "$3" -c "ALTER TABLE t ADD CHECK (v = 'zebra')""#;
        shop.client(rule, "").unwrap();
        shop.backup().await;
        let app = shop.app(&[]).await;
        let (row, first) = shop.push(&app).await;
        assert_eq!(shop.work().await, None);
        let (_, failed) = shop.preview().await;
        let reason = failed.reason.unwrap();
        assert!(reason.contains("The table t ") && !reason.contains("zebra"), "{reason}");
        assert_eq!((failed.state, failed.database_id), (DataState::Failed, None));
        assert_eq!(shop.deploys().await, 0);
        // Nor was anything of it in the database of the preview, which is gone now.
        let table =
            r#"psql -XqAtU "$1" -d "$3" -c "SELECT count(*) FROM pg_tables WHERE tablename = 't'""#;
        assert_eq!(shop.ask_copy(&first.database_id.unwrap(), table).await.unwrap(), "0");

        // A person says that the column may stay.
        let keep = vec!["t.v".to_owned()];
        let data = HiddenData { database_id: shop.service.clone(), keep, hide: Vec::new() };
        shop.run(SetPreviewData { service_id: app, data: Some(data) }).await;
        shop.run(RetryPreviewData { id: row.id }).await;
        assert_eq!(shop.work().await, None);
        let own = shop.preview().await.1.database_id.unwrap();
        assert_eq!(shop.ask_copy(&own, shop.sample.read).await.unwrap(), "zebra");
        shop.clean().await;
    })
    .await;
}

/// All checks of a server stand in one line, for all teams.
#[tokio::test]
async fn a_database_that_never_ends_is_stopped() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("zebra");
        let slow = r#"psql -XqU "$1" -d "$3" -c "CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql
            AS 'BEGIN PERFORM pg_sleep(3600); RETURN NEW; END'" -c "CREATE TRIGGER slow BEFORE UPDATE ON t
            FOR EACH ROW EXECUTE FUNCTION slow()" -c "ALTER TABLE t ENABLE ALWAYS TRIGGER slow""#;
        shop.client(slow, "").unwrap();
        shop.backup().await;
        let app = shop.app(&[]).await;
        let (_, first) = shop.push(&app).await;
        let cx = &shop.engine.cx;
        let worker = &shop.engine.worker;
        let job = queue::claim(&cx.db, &*cx.clock, worker, LOCAL_SERVER, JobKind::Verify, 9);
        let job = job.await.unwrap().unwrap();
        let start = Instant::now();
        fill(&shop.engine, &job, &CancellationToken::new(), Duration::from_secs(25)).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(60), "{:?}", start.elapsed());
        let (_, failed) = shop.preview().await;
        assert!(failed.reason.unwrap().contains("too long"));
        assert_eq!((failed.state, failed.database_id), (DataState::Failed, None));
        assert_eq!(shop.deploys().await, 0);
        let table =
            r#"psql -XqAtU "$1" -d "$3" -c "SELECT count(*) FROM pg_tables WHERE tablename = 't'""#;
        assert_eq!(shop.ask_copy(&first.database_id.unwrap(), table).await.unwrap(), "0");
        let trial = job.payload["trial"].as_str().unwrap();
        let name = format!("name=check-{trial}");
        assert_eq!(docker(&["ps", "-aq", "--filter", &name]).unwrap(), "");
        shop.clean().await;
    })
    .await;
}
