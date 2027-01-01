//! Messages to the first team when Caddy does not renew the certificates of the dashboard and of the
//! apps below the apps domain. They need Docker.

mod world;

use std::time::Duration;

use podnest_actions::testing::Team;
use podnest_db::{
    entities::{alerts, services},
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use podnest_engine::domain_alerts::check_own;
use serde_json::json;
use tokio::time::sleep;
use world::{World, run};

const HALF_AN_HOUR: Duration = Duration::from_secs(30 * 60);

async fn looks(world: &World, count: usize) {
    for _ in 0..count {
        check_own(&world.engine).await.unwrap();
        world.team.clock.advance(HALF_AN_HOUR);
    }
}

async fn open(world: &World) -> Vec<String> {
    let all = alerts::Entity::find().filter(alerts::Column::State.eq(AlertState::Open));
    let all = all.all(world.cx.db.read()).await.unwrap();
    let mut rules: Vec<_> = all
        .into_iter()
        // The disk of this machine may be full.
        .filter(|alert| alert.rule.ends_with("_certificate"))
        .map(|alert| {
            assert_eq!(alert.team_id, world.team.id, "only the first team hears it");
            assert_eq!(alert.server_id.as_deref(), Some("srv_local"));
            alert.rule
        })
        .collect();
    rules.sort();
    rules
}

#[test]
fn the_first_team_hears_when_the_dashboard_and_the_apps_get_no_new_certificate() {
    run(async {
        let mut world = World::new().await;
        world.config.dashboard_domain = Some("deploy.test".into());
        world.restart_engine();
        world.wants(json!(["server.*"])).await;
        Team::add(&world.cx, "other").await;
        let app = world.app("shop").await;
        app.push_text("hello");
        app.deploy().await;
        world.engine.apply_routes("srv_local").await.unwrap();
        for host in ["deploy.test", "shop.apps.test"] {
            let mut tries = 0;
            while world.certificate(host).await.is_none() {
                tries += 1;
                assert!(tries < 60, "{host} has no certificate");
                sleep(Duration::from_millis(250)).await;
            }
        }
        looks(&world, 4).await;
        assert_eq!(open(&world).await, [""; 0]);

        // Caddy's own certificates are good for 12 hours. Its clock does not move.
        world.team.clock.advance(Duration::from_secs(8 * 60 * 60));
        looks(&world, 2).await;
        assert_eq!(open(&world).await, [""; 0], "Caddy may be about to renew them");
        looks(&world, 1).await;
        let both = ["server.apps_certificate", "server.dashboard_certificate"];
        assert_eq!(open(&world).await, both);
        // Also after they ended. Each is told once.
        looks(&world, 8).await;
        assert_eq!(open(&world).await, both);
        let told = world.told_of("server.dashboard_certificate").await;
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["title"], "The dashboard at deploy.test gets no new certificate");
        let told = world.told_of("server.apps_certificate").await;
        assert_eq!(told.len(), 1);
        assert!(told[0]["text"].as_str().unwrap().contains("1 address below"), "{told:?}");

        let tx = world.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::DeletedAt, Expr::value(1))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        looks(&world, 1).await;
        assert_eq!(open(&world).await, ["server.dashboard_certificate"]);
        assert_eq!(world.told_of("server.certificate_ok").await.len(), 1);
    });
}

#[test]
fn a_certificate_that_never_comes_is_told_too() {
    run(async {
        let mut world = World::new().await;
        // Caddy does not know this name yet, as if Let's Encrypt refused it.
        world.config.dashboard_domain = Some("deploy.test".into());
        world.restart_engine();
        world.wants(json!(["server.*"])).await;
        looks(&world, 2).await;
        assert_eq!(open(&world).await, [""; 0]);
        looks(&world, 1).await;
        assert_eq!(open(&world).await, ["server.dashboard_certificate"]);

        world.engine.apply_routes("srv_local").await.unwrap();
        for _ in 0..60 {
            if world.certificate("deploy.test").await.is_some() {
                break;
            }
            sleep(Duration::from_millis(250)).await;
        }
        looks(&world, 1).await;
        assert_eq!(open(&world).await, [""; 0]);
        assert_eq!(world.told_of("server.certificate_ok").await.len(), 1);
    });
}
