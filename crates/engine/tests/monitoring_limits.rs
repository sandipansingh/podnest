//! Servers and apps that run out of memory or processor time, from the numbers to the message.

mod monitoring_common;

use std::{collections::BTreeMap, time::Duration};

use monitoring_common::{GB, Install};
use podnest_actions::areas::{
    autoscale::{Choice, choose},
    deploys::set_stopped,
    services::Found,
};
use podnest_core::Clock;
use podnest_db::{
    entities::{alerts, deploys, servers, services},
    kinds::{AlertState, ServiceKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, sea_query::Expr},
    testing::both,
    values::Json,
};
use podnest_engine::host::{ContainerUsage, ServerUsage};
use serde_json::{Value, json};

const MB: u64 = 1024 * 1024;
const SECOND: u64 = 1_000_000_000;
const MINUTE: u64 = 60 * SECOND;

/// The server has 10 GB and four cores.
fn server_uses(install: &Install, memory_gb: u64) {
    install.host.server_usage.lock().unwrap().memory_total_bytes = 10 * GB;
    install.host.server_usage.lock().unwrap().memory_used_bytes = memory_gb * GB;
}

async fn minutes(install: &Install, count: usize) {
    for _ in 0..count {
        install.minute().await;
    }
    install.work().await;
}

/// The same, while so many of the server's 40 tenths of a core are busy.
async fn busy_minutes(install: &Install, count: usize, tenths: u64) {
    for _ in 0..count {
        let usage = *install.host.server_usage.lock().unwrap();
        *install.host.server_usage.lock().unwrap() = ServerUsage {
            cpu_busy_ns: usage.cpu_busy_ns + tenths * MINUTE / 10,
            cpu_idle_ns: usage.cpu_idle_ns + (40 - tenths) * MINUTE / 10,
            ..usage
        };
        install.minute().await;
    }
    install.work().await;
}

async fn live_deploy(install: &Install) -> Option<String> {
    let row = services::Entity::find_by_id(&install.service_id).one(install.db.read()).await;
    row.unwrap().unwrap().live_deploy_id
}

/// The labels of a container of the app. A database has no deploy.
fn labels(install: &Install, deploy_id: Option<String>) -> BTreeMap<String, String> {
    let deploy = deploy_id.map(|id| ("dev.podnest.deploy".to_owned(), id));
    let service = ("dev.podnest.service".to_owned(), install.service_id.clone());
    [service].into_iter().chain(deploy).collect()
}

/// The app uses so much for so many minutes, in one container.
async fn app_minutes(install: &Install, count: usize, memory_mb: u64, cpu_milli: u64) {
    let labels = labels(install, live_deploy(install).await);
    for _ in 0..count {
        let before = install.host.usage.lock().unwrap().clone().unwrap_or_default();
        let before = before.first().map_or(0, |usage| usage.cpu_total_ns);
        *install.host.usage.lock().unwrap() = Some(vec![ContainerUsage {
            id: "a".into(),
            name: "podnest-a".into(),
            labels: labels.clone().into_iter().collect(),
            cpu_total_ns: before + cpu_milli * MINUTE / 1000,
            memory_bytes: memory_mb * MB,
            ..Default::default()
        }]);
        install.minute().await;
    }
    install.work().await;
}

/// What the running version was deployed with.
async fn set_live(install: &Install, settings: Value) {
    let tx = install.db.begin_write().await.unwrap();
    deploys::Entity::update_many()
        .col_expr(deploys::Column::Settings, Expr::value(Json(settings)))
        .col_expr(deploys::Column::LiveAt, Expr::value(install.clock.now_ms()))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn services_project(install: &Install) -> String {
    let found = Found::find(install.db.read(), &install.service_id).await;
    found.unwrap().place.project.id
}

async fn open_alerts(install: &Install) -> Vec<String> {
    let all = alerts::Entity::find().all(install.db.read()).await.unwrap();
    all.into_iter().filter(|a| a.state == AlertState::Open).map(|a| a.rule).collect()
}

#[tokio::test]
async fn a_server_without_free_memory_sends_one_message_and_one_when_it_is_over() {
    both(async |db| {
        let install = Install::new(db).await;
        server_uses(&install, 5);
        minutes(&install, 12).await;
        assert!(install.events().await.is_empty());

        server_uses(&install, 10);
        minutes(&install, 5).await;
        assert!(install.events().await.is_empty(), "a short peak stays quiet");
        minutes(&install, 20).await;
        let sent = install.sent().await;
        let [(event, title)] = &sent[..] else { panic!("{sent:?}") };
        assert_eq!(event, "server.memory_high");
        assert!(title.ends_with("% of its memory"), "{title}");
        let page = format!("https://deploy.test/servers/{}", install.server_id);
        assert_eq!(install.bodies().await[0]["url"], page);
        assert_eq!(open_alerts(&install).await, ["server.memory_high"]);

        server_uses(&install, 5);
        minutes(&install, 3).await;
        assert_eq!(install.events().await.len(), 1);
        minutes(&install, 12).await;
        assert_eq!(install.events().await, ["server.memory_high", "server.memory_ok"]);
        assert!(open_alerts(&install).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn numbers_around_the_border_are_not_a_flood() {
    both(async |db| {
        let install = Install::new(db).await;
        server_uses(&install, 10);
        minutes(&install, 12).await;
        // Below the upper border, above the lower one.
        install.host.server_usage.lock().unwrap().memory_used_bytes = 17 * GB / 2;
        minutes(&install, 25).await;
        assert_eq!(install.events().await, ["server.memory_high"]);

        // It goes up and down all the time. That is one message and its end in an hour.
        server_uses(&install, 1);
        minutes(&install, 12).await;
        assert_eq!(install.events().await, ["server.memory_high", "server.memory_ok"]);
        server_uses(&install, 10);
        minutes(&install, 30).await;
        assert_eq!(install.events().await.len(), 2);
        minutes(&install, 35).await;
        let events = install.events().await;
        assert_eq!(events, ["server.memory_high", "server.memory_ok", "server.memory_high"]);
    })
    .await;
}

#[tokio::test]
async fn a_busy_server_may_build_for_a_while() {
    both(async |db| {
        let install = Install::new(db).await;
        busy_minutes(&install, 32, 4).await;
        busy_minutes(&install, 20, 40).await;
        assert!(install.events().await.is_empty(), "a long build");
        busy_minutes(&install, 15, 40).await;
        let sent = install.sent().await;
        let [(event, title)] = &sent[..] else { panic!("{sent:?}") };
        assert_eq!(event, "server.cpu_high");
        assert!(title.ends_with("% of its processor time"), "{title}");
        busy_minutes(&install, 20, 4).await;
        assert_eq!(install.events().await, ["server.cpu_high", "server.cpu_ok"]);
    })
    .await;
}

#[tokio::test]
async fn a_gap_says_nothing() {
    both(async |db| {
        let install = Install::new(db).await;
        server_uses(&install, 10);
        minutes(&install, 7).await;
        // Podnest was off.
        install.clock.advance(Duration::from_secs(5 * 60));
        minutes(&install, 6).await;
        assert!(install.events().await.is_empty(), "nobody knows what was in between");
        minutes(&install, 6).await;
        assert_eq!(install.events().await, ["server.memory_high"]);

        // The server is away. Nobody knows whether it is over.
        install.set_server("offline").await;
        minutes(&install, 40).await;
        assert_eq!(install.events().await, ["server.memory_high", "server.lost"]);
        assert!(open_alerts(&install).await.contains(&"server.memory_high".to_owned()));
    })
    .await;
}

#[tokio::test]
async fn an_app_near_its_own_limit_is_reported() {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 500, "cpu_milli": 500 })).await;
        // One more place, which hears only about this app.
        install.add_target_for(&install.webhook.uri(), &install.service_id).await;
        app_minutes(&install, 14, 480, 100).await;
        let sent = install.sent().await;
        let title = "my-shop uses 96% of its memory".to_owned();
        assert_eq!(
            sent,
            [("app.memory_high".into(), title.clone()), ("app.memory_high".into(), title)]
        );
        let open = alerts::Entity::find().one(install.db.read()).await.unwrap().unwrap();
        assert_eq!(open.service_id.as_ref(), Some(&install.service_id));
        assert_eq!(open.team_id, install.team_id);
        // The version is new, so nobody knows about 10 minutes yet.
        let first = install.bodies().await[0]["text"].as_str().unwrap().to_owned();
        assert!(first.contains("in the last 8 minutes."), "{first}");

        app_minutes(&install, 12, 100, 100).await;
        assert_eq!(install.events().await[2..], ["app.memory_ok", "app.memory_ok"]);
        app_minutes(&install, 35, 100, 495).await;
        assert_eq!(install.events().await[4..], ["app.cpu_high", "app.cpu_high"]);

        let bodies = install.bodies().await;
        assert!(bodies[2]["text"].as_str().unwrap().contains("in the last 10 minutes."));
        // There may be more apps with this name.
        let project = services_project(&install).await;
        let page = format!("https://deploy.test/projects/{project}/apps/{}", install.service_id);
        for body in bodies {
            assert_eq!(body["url"], format!("{page}/usage"), "{body}");
            let place = json!([
                { "name": "Project", "value": "Shop" },
                { "name": "Environment", "value": "production" },
            ]);
            assert_eq!(body["facts"], place);
        }
    })
    .await;
}

#[tokio::test]
async fn each_copy_may_use_the_whole_limit_and_no_limit_means_no_message() {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 500, "copies": 2 })).await;
        app_minutes(&install, 40, 550, 5000).await;
        assert!(install.events().await.is_empty());
        app_minutes(&install, 12, 990, 5000).await;
        assert_eq!(install.events().await, ["app.memory_high"]);
    })
    .await;
}

#[tokio::test]
async fn an_app_with_more_copies_when_busy_has_the_limits_of_those_that_run() {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 500, "copies": 1, "most_copies": 4 })).await;
        let run_copies = async |copies| {
            let choice = Choice { copies, at_ms: install.clock.now_ms(), problem: None };
            let tx = install.db.begin_write().await.unwrap();
            choose(&tx, &install.service_id, &choice).await.unwrap();
            tx.commit().await.unwrap();
        };
        run_copies(3).await;
        app_minutes(&install, 15, 1000, 0).await;
        // Two went, and the numbers of all three say nothing about the one that is left.
        run_copies(1).await;
        app_minutes(&install, 15, 330, 0).await;
        assert!(install.events().await.is_empty());
        app_minutes(&install, 15, 490, 0).await;
        assert_eq!(install.events().await, ["app.memory_high"]);
    })
    .await;
}

#[tokio::test]
async fn numbers_of_the_version_before_do_not_count() {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 1000 })).await;
        app_minutes(&install, 15, 600, 0).await;
        // The new one needs less, and gets less.
        set_live(&install, json!({ "memory_mb": 500 })).await;
        app_minutes(&install, 15, 300, 0).await;
        assert!(install.events().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_database_has_a_limit_too() {
    both(async |db| {
        let install = Install::new(db).await;
        let tx = install.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::Kind, Expr::value(ServiceKind::Database))
            .col_expr(services::Column::LiveDeployId, Expr::value(None::<String>))
            .col_expr(services::Column::Settings, Expr::value(Json(json!({ "memory_mb": 256 }))))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        app_minutes(&install, 14, 250, 0).await;
        assert_eq!(install.events().await, ["app.memory_high"]);
    })
    .await;
}

/// Changes the app after its memory ran out. Nobody hears more about it, and the alert is closed.
async fn ends_quietly(change: impl AsyncFn(&Install)) {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 500 })).await;
        app_minutes(&install, 14, 480, 0).await;
        change(&install).await;
        minutes(&install, 1).await;
        assert_eq!(install.events().await, ["app.memory_high"]);
        assert!(open_alerts(&install).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_deleted_app_is_not_in_trouble_any_more() {
    ends_quietly(async |install| {
        let tx = install.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::DeletedAt, Expr::value(1))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_stopped_app_is_not_in_trouble_any_more() {
    ends_quietly(async |install| {
        let tx = install.db.begin_write().await.unwrap();
        set_stopped(&tx, &install.service_id, true).await.unwrap();
        tx.commit().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn switched_off_it_looks_at_nothing() {
    both(async |db| {
        let install = Install::new(db).await;
        server_uses(&install, 10);
        minutes(&install, 14).await;
        install.switch(false).await;
        minutes(&install, 1).await;
        assert_eq!(install.events().await, ["server.memory_high"]);
        assert!(open_alerts(&install).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_old_version_and_a_command_beside_the_app_do_not_count() {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 500, "cpu_milli": 1000 })).await;
        let live = live_deploy(&install).await;
        let minutes = async |count: u64, live_mb: u64| {
            for _ in 0..count {
                let minute = install.clock.now_ms() as u64 / 60_000;
                let one = |id: &str, deploy_id, memory_mb| ContainerUsage {
                    id: id.into(),
                    name: id.into(),
                    labels: labels(&install, deploy_id).into_iter().collect(),
                    cpu_total_ns: minute * MINUTE / 2,
                    memory_bytes: memory_mb * MB,
                    ..Default::default()
                };
                *install.host.usage.lock().unwrap() = Some(vec![
                    one("live", live.clone(), live_mb),
                    // Somebody opened it at its own address.
                    one("old", Some("dpl_old".into()), 250),
                    one("command", None, 250),
                ]);
                install.minute().await;
            }
            install.work().await;
        };
        minutes(40, 250).await;
        assert_eq!(install.sent().await, []);
        // And they do not hide that the live version is near its limit.
        minutes(14, 480).await;
        assert_eq!(install.events().await, ["app.memory_high"]);
    })
    .await;
}

#[tokio::test]
async fn an_app_whose_limit_was_taken_away_is_fine_again() {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 500, "cpu_milli": 500 })).await;
        app_minutes(&install, 35, 100, 495).await;
        set_live(&install, json!({ "memory_mb": 500 })).await;
        app_minutes(&install, 3, 100, 495).await;
        assert_eq!(install.events().await, ["app.cpu_high", "app.cpu_ok"]);
        assert!(open_alerts(&install).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_server_says_nothing_about_an_app_that_runs_elsewhere() {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 500 })).await;
        let tx = install.db.begin_write().await.unwrap();
        let here = servers::Entity::find_by_id(&install.server_id).one(&*tx).await.unwrap();
        let mut other = here.unwrap().into_active_model().reset_all();
        other.id = Set("srv_other".into());
        other.name = Set("Other".into());
        other.status = Set("waiting".into());
        servers::Entity::insert(other).exec_without_returning(&*tx).await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::ServerId, Expr::value("srv_other"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        app_minutes(&install, 14, 480, 0).await;
        assert!(install.events().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn every_app_is_looked_at_however_many_there_are() {
    both(async |db| {
        let install = Install::new(db).await;
        set_live(&install, json!({ "memory_mb": 500 })).await;
        let app = services::Entity::find_by_id(&install.service_id).one(install.db.read()).await;
        let app = app.unwrap().unwrap();
        let tx = install.db.begin_write().await.unwrap();
        // All of them come before the app.
        for number in 0..120 {
            let mut row = app.clone().into_active_model().reset_all();
            row.id = Set(format!("svc_00{number:03}"));
            row.name = Set(format!("other-{number}"));
            row.slug = Set(format!("other-{number}"));
            row.live_deploy_id = Set(None);
            row.insert(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        app_minutes(&install, 14, 480, 100).await;
        assert_eq!(install.events().await, ["app.memory_high"]);
    })
    .await;
}
