use podnest_db::{
    entities::{environments, services},
    sea_orm::sea_query::Expr,
    testing::both,
};

use super::*;
use crate::{
    Outcome,
    areas::{projects::CreateProject, services::CreateService},
    run,
    testing::Team,
};

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
    app: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await).0.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let mut shop = Self { cx, team, environment, app: String::new() };
        shop.app = shop.service(ServiceKind::App, "Web").await;
        shop
    }

    async fn service(&self, kind: ServiceKind, name: &str) -> String {
        let new = CreateService::new(&self.environment, kind, name);
        done(run(&self.cx, &self.team.owner, new).await).0.id
    }

    fn watch(&self, alert_mb: Option<i64>, stop_app: bool) -> WatchDisk {
        self.set(Some(Watched { alert_mb, stop_app }))
    }

    fn set(&self, watched: Option<Watched>) -> WatchDisk {
        WatchDisk { service_id: self.app.clone(), watched }
    }

    async fn go(&self, action: WatchDisk) -> String {
        done(run(&self.cx, &self.team.owner, action).await).1
    }

    async fn refused(&self, action: WatchDisk) -> String {
        run(&self.cx, &self.team.owner, action).await.err().unwrap().public_message()
    }

    async fn now(&self) -> Option<Watched> {
        of(self.cx.db.read(), &self.app).await.unwrap()
    }
}

fn done(result: Result<Outcome<Ref>>) -> (Ref, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        _ => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn it_is_off_until_somebody_switches_it_on_and_can_be_undone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        assert_eq!(shop.now().await, None);
        assert!(all(shop.cx.db.read()).await.unwrap().is_empty());

        shop.go(shop.watch(None, false)).await;
        assert_eq!(shop.now().await, Some(Watched { alert_mb: None, stop_app: false }));
        let event = shop.go(shop.watch(Some(500), true)).await;
        assert_eq!(shop.now().await, Some(Watched { alert_mb: Some(500), stop_app: true }));
        crate::undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(shop.now().await, Some(Watched { alert_mb: None, stop_app: false }));

        shop.go(shop.set(None)).await;
        assert_eq!(shop.now().await, None);
        assert!(all(shop.cx.db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn sizes_that_make_no_sense_and_other_services_are_refused() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        for size in [0, -5, i64::MAX] {
            let why = shop.refused(shop.watch(Some(size), false)).await;
            assert!(why.contains("between"), "{why}");
        }
        let why = shop.refused(shop.watch(None, true)).await;
        assert!(why.contains("size"), "{why}");
        shop.app = shop.service(ServiceKind::App, "Stack").await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::Kind, Expr::value(ServiceKind::Compose))
            .filter(services::Column::Id.eq(&shop.app))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let why = shop.refused(shop.watch(None, false)).await;
        assert!(why.contains("apps"), "{why}");
    })
    .await;
}

#[tokio::test]
async fn whoever_lets_podnest_stop_the_app_reads_what_that_means() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let warnings = async |action: WatchDisk| {
            let tx = shop.cx.db.begin_write().await.unwrap();
            action.preview(&tx).await.unwrap().warnings.join("\n")
        };
        assert_eq!(warnings(shop.watch(Some(500), false)).await, "");
        let text = warnings(shop.watch(Some(500), true)).await;
        assert!(text.contains("can write more"), "{text}");
        assert!(!text.contains("already uses"), "{text}");

        let tx = shop.cx.db.begin_write().await.unwrap();
        let used = Measured { container_bytes: 600 * MB, ..Measured::default() };
        save_measured(&tx, &shop.app, &used).await.unwrap();
        tx.commit().await.unwrap();
        let text = warnings(shop.watch(Some(500), true)).await;
        assert!(text.contains("already uses"), "{text}");
    })
    .await;
}

#[tokio::test]
async fn an_ai_cannot_change_it_without_a_person() {
    assert_eq!(WatchDisk::RISK, Risk::Risky);
    const { assert!(!WatchDisk::AI_MAY_BE_ALLOWED) };
}
