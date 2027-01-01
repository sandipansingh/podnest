//! A small install with one site, whose address and webhook are stand-ins.

// Each test program uses only a part of it.
#![allow(dead_code)]

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use futures_util::stream::BoxStream;
use podnest_core::{
    ContainerSpec, Error, LogLine, Result, SecretBox, SystemClock, TestClock, new_id,
};
use podnest_db::{
    Db,
    entities::{
        domains, environments, notification_targets, projects, servers, service_servers, services,
        settings, teams,
    },
    kinds::{EnvironmentKind, ServerKind, ServiceKind},
    queue::{self, JobKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr,
    },
    values::Json,
};
use podnest_engine::{
    host::{
        BoxRead, ContainerState, ContainerUsage, DiskSpace, ExecOutput, Host, ServerUsage, SpaceOf,
        SpaceUsed,
    },
    monitoring::{self, Hosts, Meter, Watch},
    routes::Tls,
};
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

pub const GB: u64 = 1024 * 1024 * 1024;

/// Docker with nothing but a disk and usage numbers.
pub struct FakeHost {
    pub free_bytes: Mutex<u64>,
    /// `None` when Docker does not answer.
    pub usage: Mutex<Option<Vec<ContainerUsage>>>,
    pub server_usage: Mutex<ServerUsage>,
    pub measured: AtomicUsize,
    /// `None` when the files cannot be counted.
    pub space: Mutex<Option<SpaceUsed>>,
    /// The services whose files were counted.
    pub counted: Mutex<Vec<String>>,
    /// Whoever holds this keeps a count from ending.
    pub counting: tokio::sync::Mutex<()>,
    pub asked: AtomicUsize,
}

impl FakeHost {
    /// The disk has room, and nothing runs.
    fn new() -> Arc<Self> {
        Arc::new(Self {
            free_bytes: Mutex::new(60 * GB),
            usage: Mutex::new(Some(Vec::new())),
            server_usage: Mutex::default(),
            measured: 0.into(),
            space: Mutex::default(),
            counted: Mutex::default(),
            counting: Default::default(),
            asked: 0.into(),
        })
    }
}

#[async_trait]
impl Host for FakeHost {
    async fn ensure_network(&self, _: &str, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn start(&self, _: &ContainerSpec) -> Result<String> {
        unimplemented!()
    }
    async fn stop(&self, _: &str, _: Duration) -> Result<()> {
        unimplemented!()
    }
    async fn remove(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn state(&self, _: &str) -> Result<Option<ContainerState>> {
        unimplemented!()
    }
    async fn list(&self) -> Result<Vec<ContainerState>> {
        Ok(Vec::new())
    }
    async fn logs(&self, _: &str, _: i64, _: bool) -> Result<BoxStream<'static, Result<LogLine>>> {
        unimplemented!()
    }
    async fn exec(&self, _: &str, _: &[String]) -> Result<ExecOutput> {
        unimplemented!()
    }
    async fn exec_stream(&self, _: &str, _: &[String], _: Option<BoxRead>) -> Result<BoxRead> {
        unimplemented!()
    }
    async fn load_image(&self, _: BoxRead) -> Result<String> {
        unimplemented!()
    }
    async fn pull_image(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn remove_image(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn remove_volume(&self, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn usage(&self) -> Result<Vec<ContainerUsage>> {
        self.measured.fetch_add(1, Ordering::SeqCst);
        let usage = self.usage.lock().unwrap().clone();
        usage.ok_or_else(|| Error::conflict("Docker does not answer."))
    }
    async fn space(&self, of: SpaceOf<'_>) -> Result<SpaceUsed> {
        self.counted.lock().unwrap().push(of.service_id.to_owned());
        let _ends = self.counting.lock().await;
        let used = self.space.lock().unwrap().clone();
        used.ok_or_else(|| Error::conflict("Too many files."))
    }
    async fn server_usage(&self) -> Result<ServerUsage> {
        self.measured.fetch_add(1, Ordering::SeqCst);
        Ok(*self.server_usage.lock().unwrap())
    }
    async fn disk(&self) -> Result<DiskSpace> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(DiskSpace { total_bytes: 100 * GB, free_bytes: *self.free_bytes.lock().unwrap() })
    }
}

pub struct Install {
    pub db: Db,
    pub secrets: SecretBox,
    pub clock: TestClock,
    pub host: Arc<FakeHost>,
    /// The other servers, by ID.
    pub others: Mutex<HashMap<String, Arc<FakeHost>>>,
    pub meter: tokio::sync::Mutex<Meter>,
    pub site: MockServer,
    pub webhook: MockServer,
    pub team_id: String,
    pub server_id: String,
    pub service_id: String,
}

#[async_trait]
impl Hosts for Install {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        if let Some(other) = self.others.lock().unwrap().get(server_id) {
            return Ok(other.clone());
        }
        assert_eq!(server_id, self.server_id);
        Ok(self.host.clone())
    }
}

impl Install {
    /// Monitoring is switched on, the site answers and the disk has room.
    pub async fn new(db: Db) -> Self {
        use podnest_core::Clock;

        podnest_integrations::network::allow_this_machine();
        let folder = tempfile::tempdir().unwrap();
        let install = Self {
            db,
            secrets: SecretBox::load_or_create(&folder.path().join("key")).unwrap(),
            clock: TestClock::new(SystemClock.now_ms()),
            host: FakeHost::new(),
            others: Mutex::default(),
            meter: Meter::default().into(),
            // Not `MockServer::start`, which keeps its servers for the next test.
            site: MockServer::builder().start().await,
            webhook: MockServer::builder().start().await,
            team_id: new_id("team"),
            server_id: new_id("srv"),
            service_id: new_id("svc"),
        };
        answer(&install.site, 200).await;
        answer(&install.webhook, 204).await;
        let tx = install.db.begin_write().await.unwrap();
        teams::ActiveModel {
            id: Set(install.team_id.clone()),
            name: Set("Team".into()),
            slug: Set("team".into()),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        podnest_actions::set_instance_team(&tx, &install.team_id).await.unwrap();
        servers::ActiveModel {
            id: Set(install.server_id.clone()),
            name: Set("main".into()),
            kind: Set(ServerKind::Local),
            status: Set("online".into()),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        let (project, environment) = (new_id("prj"), new_id("env"));
        projects::ActiveModel {
            id: Set(project.clone()),
            team_id: Set(install.team_id.clone()),
            name: Set("Shop".into()),
            slug: Set("shop".into()),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        environments::ActiveModel {
            id: Set(environment.clone()),
            project_id: Set(project),
            name: Set("production".into()),
            kind: Set(EnvironmentKind::Production),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        services::ActiveModel {
            id: Set(install.service_id.clone()),
            environment_id: Set(environment),
            server_id: Set(install.server_id.clone()),
            kind: Set(ServiceKind::App),
            name: Set("my-shop".into()),
            slug: Set("my-shop".into()),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        let deploy = new_id("dpl");
        podnest_db::entities::deploys::ActiveModel {
            id: Set(deploy.clone()),
            service_id: Set(install.service_id.clone()),
            number: Set(1),
            state: Set(podnest_db::kinds::DeployState::Ready),
            url_id: Set("k3x9q2mf7a".into()),
            trigger: Set(podnest_db::kinds::DeployTrigger::Manual),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        services::ActiveModel {
            id: Set(install.service_id.clone()),
            live_deploy_id: Set(Some(deploy)),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        domains::ActiveModel {
            id: Set(new_id("dom")),
            service_id: Set(install.service_id.clone()),
            host: Set(install.site.address().to_string()),
            status: Set("active".into()),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        install.switch(true).await;
        install.add_target(&install.webhook.uri(), json!(["*"])).await;
        install
    }

    /// Another server, which runs a copy of the app.
    pub async fn add_copy(&self) -> Arc<FakeHost> {
        let (id, host) = (new_id("srv"), FakeHost::new());
        let tx = self.db.begin_write().await.unwrap();
        servers::ActiveModel {
            id: Set(id.clone()),
            name: Set("second".into()),
            kind: Set(ServerKind::Ssh),
            status: Set("online".into()),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        service_servers::ActiveModel {
            id: Set(new_id("ssv")),
            replicas: Set(1),
            service_id: Set(self.service_id.clone()),
            server_id: Set(id.clone()),
        }
        .insert(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        self.others.lock().unwrap().insert(id, host.clone());
        host
    }

    pub async fn switch(&self, enabled: bool) {
        let tx = self.db.begin_write().await.unwrap();
        settings::Entity::delete_many()
            .filter(settings::Column::Key.eq("monitoring.enabled"))
            .exec(&*tx)
            .await
            .unwrap();
        settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set("monitoring.enabled".into()),
            value: Set(Some(Json(json!(enabled)))),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    pub async fn add_target(&self, url: &str, events: Value) -> String {
        let id = new_id("ntt");
        let place = format!("notification_targets:{id}");
        let sealed = self.secrets.seal(json!({ "url": url }).to_string().as_bytes(), &place);
        let tx = self.db.begin_write().await.unwrap();
        notification_targets::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(self.team_id.clone()),
            provider: Set("webhook".into()),
            name: Set("Hook".into()),
            settings_sealed: Set(sealed.unwrap().into()),
            events: Set(Json(events)),
        }
        .insert(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// A place that hears only about one app or project.
    pub async fn add_target_for(&self, url: &str, only: &str) {
        let id = self.add_target(url, json!(["*"])).await;
        let tx = self.db.begin_write().await.unwrap();
        podnest_actions::areas::notifications::only::save(&tx, &id, &[only.to_owned()])
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    pub async fn pause_targets(&self) {
        let tx = self.db.begin_write().await.unwrap();
        notification_targets::Entity::update_many()
            .col_expr(notification_targets::Column::Events, Expr::value("[]"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    pub async fn set_host(&self, host: &str) {
        let tx = self.db.begin_write().await.unwrap();
        domains::Entity::update_many()
            .col_expr(domains::Column::Host, Expr::value(host))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    pub async fn set_first_team(&self, id: &str) {
        let tx = self.db.begin_write().await.unwrap();
        settings::Entity::delete_many()
            .filter(settings::Column::Key.eq("install.team_id"))
            .exec(&*tx)
            .await
            .unwrap();
        podnest_actions::set_instance_team(&tx, id).await.unwrap();
        tx.commit().await.unwrap();
    }

    pub async fn set_server(&self, status: &str) {
        let tx = self.db.begin_write().await.unwrap();
        servers::ActiveModel {
            id: Set(self.server_id.clone()),
            status: Set(status.into()),
            ..Default::default()
        }
        .update(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// What engine does every minute.
    pub async fn minute(&self) {
        self.minute_below(None).await;
    }

    /// The same, where apps have addresses below a domain.
    pub async fn minute_below(&self, apps_domain: Option<&str>) {
        self.clock.advance(Duration::from_secs(60));
        let watch = Watch {
            db: &self.db,
            clock: &self.clock,
            hosts: self,
            tls: Tls::Off,
            apps_domain: apps_domain.map(str::to_owned),
            dashboard_domain: Some("deploy.test".into()),
        };
        monitoring::check(&watch).await.unwrap();
        self.meter.lock().await.measure(&watch).await.unwrap();
    }

    /// Runs the waiting jobs that are due, and returns how many there were.
    pub async fn work(&self) -> usize {
        self.work_with_errors().await.len()
    }

    /// The same, with the error of each message that did not arrive.
    pub async fn work_with_errors(&self) -> Vec<Option<String>> {
        let mut errors = Vec::new();
        while let Some(job) =
            queue::claim(&self.db, &self.clock, "test", &self.server_id, JobKind::Check, 9)
                .await
                .unwrap()
        {
            assert_eq!(job.payload["handler"], monitoring::notify::HANDLER);
            let result =
                monitoring::notify::deliver(&self.db, &self.secrets, &self.clock, &job).await;
            let error = result.err().map(|error| error.to_string());
            queue::finish(&self.db, &self.clock, &job.id, "test", job.tries, error.clone())
                .await
                .unwrap();
            errors.push(error);
        }
        errors
    }

    /// The events that reached the webhook, with their titles.
    pub async fn sent(&self) -> Vec<(String, String)> {
        let requests = self.webhook.received_requests().await.unwrap();
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let read = |request: &wiremock::Request| {
            let body: Value = request.body_json().unwrap();
            (text(&body["event"]), text(&body["title"]))
        };
        requests.iter().map(read).collect()
    }

    /// All that the webhook got.
    #[allow(dead_code)]
    pub async fn bodies(&self) -> Vec<Value> {
        let requests = self.webhook.received_requests().await.unwrap();
        requests.iter().map(|request| request.body_json().unwrap()).collect()
    }

    pub async fn events(&self) -> Vec<String> {
        self.sent().await.into_iter().map(|(event, _)| event).collect()
    }
}

/// From now on, a stand-in answers everything with this status.
pub async fn answer(server: &MockServer, status: u16) {
    server.reset().await;
    Mock::given(any()).respond_with(ResponseTemplate::new(status)).mount(server).await;
}
