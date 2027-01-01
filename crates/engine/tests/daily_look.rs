//! The daily look at a server, and the messages about updates and restarts that wait.

use std::{sync::Arc, time::Duration};

use podnest_actions::{
    Cx, LOCAL_SERVER,
    areas::server_safety::{
        self, LookAtServer, RESTART_WAITS, Report, SetDailyLook, UPDATES_WAIT, Update, Updates,
    },
    run,
    testing::Team,
};
use podnest_core::{Config, new_id};
use podnest_db::{
    entities::{alerts, jobs, notification_targets, servers},
    kinds::{AlertState, JobState},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
    values::Json,
};
use podnest_engine::{
    Engine,
    build::{Builder, IDLE},
    host::LocalHost,
    routes::Caddy,
    server_safety::{order_due, tell},
};
use serde_json::{Value, json};

const HOUR: Duration = Duration::from_secs(60 * 60);

struct Install {
    cx: Cx,
    team: Team,
    engine: Engine,
}

impl Install {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let config =
            Config { dashboard_domain: Some("podnest.test".into()), ..Config::from_env().unwrap() };
        let host = LocalHost::new("/var/run/docker.sock".into(), &config);
        let caddy = Caddy::new("/nowhere/admin.sock".into());
        // Nothing is built here, so its container is never started.
        let builder = Arc::new(Builder::new(&new_id("podnest-test-none"), IDLE).unwrap());
        let engine = Engine::new(cx.clone(), config, Arc::new(host), caddy, builder);
        let tx = cx.db.begin_write().await.unwrap();
        let place = notification_targets::ActiveModel {
            id: Set(new_id("ntf")),
            team_id: Set(team.id.clone()),
            provider: Set("webhook".into()),
            name: Set("Hook".into()),
            settings_sealed: Set(String::new().into()),
            events: Set(Json(json!(["server.*"]))),
        };
        notification_targets::Entity::insert(place).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let install = Self { cx, team, engine };
        install.save(&report(&install.cx, &[])).await;
        install
    }

    async fn save(&self, report: &Report) {
        let tx = self.cx.db.begin_write().await.unwrap();
        server_safety::save(&tx, LOCAL_SERVER, report).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn switch(&self, on: bool) {
        let set = SetDailyLook { server_id: LOCAL_SERVER.into(), on };
        run(&self.cx, &self.team.owner, set).await.unwrap();
    }

    /// The looks that were ordered until now. All of them are over then.
    async fn looks(&self) -> usize {
        let tx = self.cx.db.begin_write().await.unwrap();
        let rows = jobs::Entity::find().all(&*tx).await.unwrap();
        let done = Expr::value(JobState::Done);
        let all = jobs::Entity::update_many().col_expr(jobs::Column::State, done);
        all.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let name = <LookAtServer as podnest_actions::Action>::NAME;
        rows.iter().filter(|job| job.payload.0["handler"] == name).count()
    }

    /// As after a look that found this.
    async fn found(&self, report: Report) {
        let tx = self.cx.db.begin_write().await.unwrap();
        if let Some(mut daily) = server_safety::daily(&*tx, LOCAL_SERVER).await.unwrap() {
            daily.take(&report);
            server_safety::save_daily(&tx, LOCAL_SERVER, &daily).await.unwrap();
        }
        tx.commit().await.unwrap();
        tell(&self.engine, LOCAL_SERVER, &report).await.unwrap();
    }

    /// The messages that were sent, and forgets them.
    async fn messages(&self) -> Vec<Value> {
        let tx = self.cx.db.begin_write().await.unwrap();
        let rows = jobs::Entity::find().all(&*tx).await.unwrap();
        let mut notices = Vec::new();
        for job in rows.into_iter().filter(|job| job.payload.0["handler"] == "notify") {
            jobs::Entity::delete_by_id(job.id).exec(&*tx).await.unwrap();
            notices.push(job.payload.0["notice"].clone());
        }
        tx.commit().await.unwrap();
        notices
    }

    async fn open(&self) -> Vec<String> {
        let open = alerts::Entity::find().filter(alerts::Column::State.eq(AlertState::Open));
        let rows = open.all(self.cx.db.read()).await.unwrap();
        rows.into_iter().map(|alert| alert.rule).collect()
    }
}

/// `waiting` are programs with a security update.
fn report(cx: &Cx, waiting: &[&str]) -> Report {
    let update = |name: &&str| Update {
        name: (*name).into(),
        from: "1".into(),
        to: "2".into(),
        security: true,
        docker: false,
    };
    let waiting = waiting.iter().map(update).collect();
    let updates = Updates { known: true, waiting, ..Default::default() };
    Report {
        at: cx.clock.now_ms(),
        can_change: true,
        can_update: true,
        updates,
        ..Default::default()
    }
}

fn titles(sent: &[Value]) -> Vec<&str> {
    sent.iter().map(|notice| notice["title"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_look_is_ordered_once_a_day_and_only_while_it_is_on() {
    both(|db| async move {
        let install = Install::new(db).await;
        let day_later = async |expected| {
            install.team.clock.advance(HOUR * 24);
            for _ in 0..3 {
                order_due(&install.engine).await.unwrap();
            }
            assert_eq!(install.looks().await, expected);
        };
        day_later(0).await;
        install.switch(true).await;
        order_due(&install.engine).await.unwrap();
        assert_eq!(install.looks().await, 1, "the first one runs at once");
        day_later(2).await;

        // A server that is away is not looked at, until it is back.
        let status = async |status: &str| {
            let tx = install.cx.db.begin_write().await.unwrap();
            let all = servers::Entity::update_many();
            let all = all.col_expr(servers::Column::Status, Expr::value(status));
            all.exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        status("offline").await;
        day_later(2).await;
        status("online").await;
        order_due(&install.engine).await.unwrap();
        assert_eq!(install.looks().await, 3);

        install.switch(false).await;
        day_later(3).await;
    })
    .await;
}

#[tokio::test]
async fn updates_that_wait_for_days_are_told_once_and_also_when_they_are_done() {
    both(|db| async move {
        let install = Install::new(db).await;
        let cx = &install.cx;
        let days = |days: u32| install.team.clock.advance(HOUR * 24 * days);
        // It is off.
        install.found(report(cx, &["libc6"])).await;
        days(4);
        install.found(report(cx, &["libc6"])).await;
        assert!(install.messages().await.is_empty());

        install.switch(true).await;
        install.found(report(cx, &["libc6"])).await;
        days(2);
        install.found(report(cx, &["libc6", "openssl"])).await;
        assert!(install.messages().await.is_empty(), "automatic updates need a day or two");
        days(1);
        install.found(report(cx, &["libc6", "openssl"])).await;
        let sent = install.messages().await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        let title = sent[0]["title"].as_str().unwrap();
        assert!(title.starts_with("A security update for"), "{title}");
        let text = sent[0]["text"].as_str().unwrap();
        assert!(text.contains("libc6") && !text.contains("openssl"), "{text}");
        assert_eq!(sent[0]["event"], UPDATES_WAIT);
        assert_eq!(sent[0]["url"], format!("https://podnest.test/servers/{LOCAL_SERVER}"));

        days(1);
        install.found(report(cx, &["libc6", "openssl"])).await;
        // The server could not say what waits.
        install.found(Report { updates: Updates::default(), ..report(cx, &[]) }).await;
        assert!(install.messages().await.is_empty());
        assert_eq!(install.open().await, [UPDATES_WAIT]);
        install.found(report(cx, &[])).await;
        let sent = install.messages().await;
        assert!(titles(&sent)[0].starts_with("No security update"), "{sent:?}");
        assert!(install.open().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_restart_that_waits_is_told_at_once_and_switching_off_ends_the_alert() {
    both(|db| async move {
        let install = Install::new(db).await;
        let needs = |needed| {
            let mut report = report(&install.cx, &[]);
            report.updates.restart_needed = needed;
            report
        };
        install.switch(true).await;
        install.found(needs(true)).await;
        install.found(needs(true)).await;
        let sent = install.messages().await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(titles(&sent)[0].ends_with("needs a restart"), "{sent:?}");
        install.found(needs(false)).await;
        assert_eq!(install.messages().await[0]["event"], "server.restart_done");

        install.found(needs(true)).await;
        assert_eq!(install.open().await, [RESTART_WAITS]);
        install.messages().await;
        install.switch(false).await;
        assert!(install.open().await.is_empty() && install.messages().await.is_empty());
    })
    .await;
}
