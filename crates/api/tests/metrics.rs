mod common;

use axum::{body::Body, http::Request};
use common::{Reply, Web};
use podnest_actions::testing::Team;
use podnest_api::guard;
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{
        alerts, api_keys, environments, servers, services, settings, uptime_checks, usage_samples,
    },
    kinds::{AlertState, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
    values::Json,
};
use serde_json::json;

struct Install {
    web: Web,
    team: Team,
    other: Team,
    server: String,
}

impl Install {
    /// Two teams with one app each, on the server that everybody shares.
    async fn new(db: Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let server = servers::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap().id;
        let install = Self { web, team, other, server };
        install.switch(true).await;
        install
    }

    async fn switch(&self, on: bool) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        settings::Entity::delete_many()
            .filter(settings::Column::Key.eq("metrics.enabled"))
            .exec(&*tx)
            .await
            .unwrap();
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set("metrics.enabled".into()),
            value: Set(Some(Json(json!(on)))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn app(&self, team: &Team, name: &str, slug: &str) -> String {
        let owner = self.web.session(&team.owner).await;
        let project = self.web.new_project(&owner, team, slug).await;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&project))
            .one(self.web.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let id = new_id("svc");
        let tx = self.web.cx.db.begin_write().await.unwrap();
        services::Entity::insert(services::ActiveModel {
            id: Set(id.clone()),
            environment_id: Set(environment.id),
            server_id: Set(self.server.clone()),
            kind: Set(ServiceKind::App),
            name: Set(name.into()),
            slug: Set(slug.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// `ago` is in seconds.
    async fn sample(&self, service: Option<&str>, ago: i64, cpu_milli: i64) {
        usage_samples::Entity::insert(usage_samples::ActiveModel {
            id: Set(new_id("usg")),
            service_id: Set(service.map(str::to_owned)),
            server_id: Set(service.is_none().then(|| self.server.clone())),
            at: Set(self.web.cx.clock.now_ms() - ago * 1000),
            cpu_milli: Set(cpu_milli),
            memory_bytes: Set(1000),
            disk_bytes: Set(2000),
            net_in: Set(3000),
            net_out: Set(4000),
            ..Default::default()
        })
        .exec_without_returning(self.web.cx.db.usage())
        .await
        .unwrap();
    }

    async fn key(&self, team: &Team, permissions: serde_json::Value) -> String {
        let token = guard::new_token("pn_").unwrap();
        let tx = self.web.cx.db.begin_write().await.unwrap();
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(new_id("key")),
            team_id: Set(team.id.clone()),
            user_id: Set(Some(team.owner.id.clone())),
            name: Set("prometheus".into()),
            token_hash: Set(guard::hash_token(&token)),
            permissions: Set(Json(permissions)),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        token
    }

    async fn metrics(&self, token: &str) -> Reply {
        let request = Request::get("/api/v1/metrics").header("host", "deploy.example.com");
        let request = match token {
            "" => request,
            token => request.header("authorization", format!("Bearer {token}")),
        };
        self.web.send(request.body(Body::empty()).unwrap()).await
    }
}

#[tokio::test]
async fn a_team_reads_the_newest_numbers_of_its_own_apps() {
    both(|db| async move {
        let install = Install::new(db).await;
        let mine = install.app(&install.team, "My \"best\"\\shop", "shop").await;
        let theirs = install.app(&install.other, "Secret", "secret").await;
        install.sample(Some(&mine), 90, 100).await;
        install.sample(Some(&mine), 30, 250).await;
        install.sample(Some(&theirs), 30, 777).await;
        uptime_checks::Entity::insert(uptime_checks::ActiveModel {
            id: Set(new_id("upt")),
            service_id: Set(mine.clone()),
            at: Set(install.web.cx.clock.now_ms() - 30_000),
            ok: Set(true),
            duration_ms: Set(125),
        })
        .exec_without_returning(install.web.cx.db.usage())
        .await
        .unwrap();
        let key = install.key(&install.team, json!(["usage.read"])).await;
        let reply = install.metrics(&key).await;
        assert_eq!(reply.status, 200, "{}", reply.text);
        let labels = format!(
            r#"{{service_id="{mine}",service="My \"best\"\\shop",project="shop",environment="production"}}"#
        );
        for line in [
            "# TYPE podnest_service_cpu_cores gauge".to_owned(),
            format!("podnest_service_cpu_cores{labels} 0.25"),
            format!("podnest_service_memory_bytes{labels} 1000"),
            "# TYPE podnest_service_network_receive_bytes_total counter".to_owned(),
            format!("podnest_service_network_receive_bytes_total{labels} 3000"),
            format!("podnest_service_network_transmit_bytes_total{labels} 4000"),
            format!("podnest_service_up{labels} 1"),
            format!("podnest_service_response_seconds{labels} 0.125"),
        ] {
            assert!(reply.text.lines().any(|there| there == line), "{line}\n\n{}", reply.text);
        }
        assert!(!reply.text.contains(&theirs), "{}", reply.text);
    })
    .await;
}

#[tokio::test]
async fn only_the_first_team_sees_the_shared_server() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.sample(None, 30, 1500).await;
        let mine = install.key(&install.team, json!(["*"])).await;
        let text = install.metrics(&mine).await.text;
        assert!(
            text.contains(&format!("podnest_server_cpu_cores{{server_id=\"{}\"", install.server))
        );
        assert!(text.contains("podnest_server_disk_bytes{"));
        // Not measured, and a 0 would look like a real number.
        assert!(!text.contains("podnest_server_network") && !text.contains("service_disk"));
        let theirs = install.key(&install.other, json!(["*"])).await;
        let reply = install.metrics(&theirs).await;
        assert_eq!((reply.status, reply.text.contains("podnest_server")), (200, false));
    })
    .await;
}

#[tokio::test]
async fn it_is_off_until_switched_on_and_needs_a_key() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.metrics("").await.fails(401, "signed_out");
        install.metrics("pn_wrong").await.fails(401, "signed_out");
        let key = install.key(&install.team, json!(["deploys.read"])).await;
        let app = install.app(&install.team, "Shop", "shop").await;
        install.sample(Some(&app), 30, 1).await;
        assert!(!install.metrics(&key).await.text.contains(&app), "the key lacks usage.read");
        let key = install.key(&install.team, json!(["*"])).await;
        install.switch(false).await;
        assert!(install.metrics(&key).await.fails(409, "conflict").contains("switched off"));
    })
    .await;
}

#[tokio::test]
async fn old_numbers_and_deleted_apps_are_left_out() {
    both(|db| async move {
        let install = Install::new(db).await;
        let stopped = install.app(&install.team, "Stopped", "stopped").await;
        let deleted = install.app(&install.team, "Deleted", "deleted").await;
        install.sample(Some(&stopped), 10 * 60, 1).await;
        install.sample(Some(&deleted), 30, 1).await;
        let tx = install.web.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::DeletedAt, Expr::value(1_i64))
            .filter(services::Column::Id.eq(&deleted))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let key = install.key(&install.team, json!(["*"])).await;
        let text = install.metrics(&key).await.text;
        assert!(!text.contains(&stopped) && !text.contains(&deleted), "{text}");
    })
    .await;
}

#[tokio::test]
async fn open_alerts_are_a_number_too() {
    both(|db| async move {
        let install = Install::new(db).await;
        let app = install.app(&install.team, "Shop", "shop").await;
        let tx = install.web.cx.db.begin_write().await.unwrap();
        for (service, state) in
            [(true, AlertState::Open), (false, AlertState::Open), (true, AlertState::Closed)]
        {
            alerts::Entity::insert(alerts::ActiveModel {
                id: Set(new_id("alr")),
                team_id: Set(install.team.id.clone()),
                service_id: Set(service.then(|| app.clone())),
                server_id: Set((!service).then(|| install.server.clone())),
                rule: Set(if service { "site.down" } else { "disk.full" }.into()),
                state: Set(state),
                opened_at: Set(5),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        let key = install.key(&install.team, json!(["*"])).await;
        let text = install.metrics(&key).await.text;
        let site = format!(
            "podnest_alert_open{{rule=\"site.down\",service_id=\"{app}\",server_id=\"\"}} 1"
        );
        let disk = format!(
            "podnest_alert_open{{rule=\"disk.full\",service_id=\"\",server_id=\"{}\"}} 1",
            install.server
        );
        assert_eq!(
            text.lines().filter(|line| **line == site || **line == disk).count(),
            2,
            "{text}"
        );
    })
    .await;
}
