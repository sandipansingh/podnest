//! The live build log, against what `engine` saves.

mod common;

use std::time::Duration;

use axum::body::BodyDataStream;
use common::{Web, request};
use futures_util::StreamExt;
use podnest_actions::testing::Team;
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{build_logs, deploys, jobs, sessions},
    kinds::{DeployState, JobState},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use serde_json::{Value, json};
use tokio::time::timeout;
use tower::ServiceExt;

/// Signs the owner in and starts a deploy. Gives back the cookie and the deploy's ID.
async fn deploy(web: &Web, team: &Team) -> (String, String) {
    let owner = web.session(&team.owner).await;
    let project = web.new_project(&owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(&owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "app",
        "name": "Web",
        "source": { "kind": "github", "repo": "someone/shop" },
    });
    let service = web.call(&owner, "POST /services", new).await.is(200);
    let line = format!("POST /services/{}/deploys", service["id"].as_str().unwrap());
    let made = web.call(&owner, &line, json!({})).await.is(200);
    (owner, made["id"].as_str().unwrap().to_owned())
}

async fn write(db: &Db, deploy: &str, lines: impl IntoIterator<Item = (i64, &str, &str)>) {
    let rows = lines.into_iter().map(|(sequence, stream, line)| build_logs::ActiveModel {
        id: Set(new_id("log")),
        deploy_id: Set(deploy.to_owned()),
        sequence: Set(sequence),
        at: Set(1000 + sequence),
        stream: Set(stream.to_owned()),
        line: Set(line.to_owned()),
    });
    let tx = db.begin_write().await.unwrap();
    build_logs::Entity::insert_many(rows).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

async fn set_state(db: &Db, deploy: &str, state: DeployState) {
    let tx = db.begin_write().await.unwrap();
    deploys::Entity::update_many()
        .col_expr(deploys::Column::State, Expr::value(state))
        .filter(deploys::Column::Id.eq(deploy))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn end_jobs(db: &Db) {
    let tx = db.begin_write().await.unwrap();
    jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Done))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Reads events as a browser gets them.
struct Events {
    body: BodyDataStream,
    text: String,
}

impl Events {
    async fn open(web: &Web, cookie: &str, deploy: &str, last: Option<&str>) -> Self {
        let mut request = request(cookie, &format!("GET /deploys/{deploy}/logs"), Value::Null);
        if let Some(last) = last {
            request.headers_mut().insert("last-event-id", last.parse().unwrap());
        }
        let answer = web.router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), 200);
        assert_eq!(answer.headers()["content-type"], "text/event-stream");
        let mut events = Self { body: answer.into_body().into_data_stream(), text: String::new() };
        // Firefox says that it is connected only after the first byte, so one comes at once.
        assert!(events.next().await.unwrap().starts_with(':'));
        events
    }

    /// `None` when the connection closed.
    async fn next(&mut self) -> Option<String> {
        loop {
            if let Some((event, rest)) = self.text.split_once("\n\n") {
                let (event, rest) = (event.to_owned(), rest.to_owned());
                self.text = rest;
                return Some(event);
            }
            let part = timeout(Duration::from_secs(20), self.body.next()).await.expect("no event");
            self.text.push_str(std::str::from_utf8(&part?.ok()?).unwrap());
        }
    }

    async fn is_quiet(&mut self) -> bool {
        assert_eq!(self.text, "");
        timeout(Duration::from_millis(1500), self.body.next()).await.is_err()
    }
}

#[tokio::test]
async fn lines_come_as_they_are_written_until_the_log_is_complete() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, id) = deploy(&web, &team).await;
        set_state(&db, &id, DeployState::Building).await;
        write(&db, &id, [(1, "podnest", "Getting the source code"), (2, "err", "a\u{2028}\"b\"")])
            .await;
        let mut log = Events::open(&web, &owner, &id, None).await;
        let first = log.next().await.unwrap();
        let (number, data) = first.split_once('\n').unwrap();
        assert_eq!(number, "id: 1");
        let line: Value = serde_json::from_str(data.strip_prefix("data: ").unwrap()).unwrap();
        let wanted = json!({
            "at_ms": 1001, "source": "podnest", "stream": "podnest",
            "text": "Getting the source code",
        });
        assert_eq!(line, wanted);
        assert!(log.next().await.unwrap().contains(r#""stream":"err""#));

        write(&db, &id, [(3, "out", "later")]).await;
        assert!(log.next().await.unwrap().contains("later"));
        // The deploy is over, but engine still saves its last lines.
        set_state(&db, &id, DeployState::Failed).await;
        assert!(log.is_quiet().await);
        write(&db, &id, [(4, "podnest", "the reason")]).await;
        end_jobs(&db).await;
        assert!(log.next().await.unwrap().contains("the reason"));
        assert_eq!(log.next().await.unwrap(), "event: end\ndata: {}");
        assert_eq!(log.next().await, None);
    })
    .await;
}

#[tokio::test]
async fn a_lost_connection_goes_on_after_the_last_line() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, id) = deploy(&web, &team).await;
        // More than one read at once.
        write(&db, &id, (1..=1200).map(|n| (n, "out", "x"))).await;
        set_state(&db, &id, DeployState::Ready).await;
        end_jobs(&db).await;
        for (last, first) in [(None, 1), (Some("700"), 701), (Some("nonsense"), 1)] {
            let mut log = Events::open(&web, &owner, &id, last).await;
            for number in first..=1200 {
                let event = log.next().await.unwrap();
                assert!(event.starts_with(&format!("id: {number}\n")), "{event}");
            }
            assert!(log.next().await.unwrap().starts_with("event: end"));
        }
        let mut log = Events::open(&web, &owner, &id, Some("1200")).await;
        assert!(log.next().await.unwrap().starts_with("event: end"));
    })
    .await;
}

#[tokio::test]
async fn only_who_may_read_logs_reads_them() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (owner, id) = deploy(&web, &team).await;
        write(&db, &id, [(1, "out", "one")]).await;
        let line = format!("GET /deploys/{id}/logs");
        web.call("", &line, Value::Null).await.fails(401, "signed_out");
        web.call(&owner, "GET /deploys/dep_none/logs", Value::Null).await.fails(404, "not_found");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");

        // Signed out while the log is open: the next line does not arrive any more.
        let mut log = Events::open(&web, &owner, &id, None).await;
        assert!(log.next().await.unwrap().contains("one"));
        let tx = db.begin_write().await.unwrap();
        sessions::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let rest = async { while log.next().await.is_some_and(|event| event.starts_with(':')) {} };
        timeout(Duration::from_secs(25), rest).await.expect("it stays open");
        assert_eq!(log.next().await, None);
    })
    .await;
}
