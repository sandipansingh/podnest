use std::{collections::HashSet, time::Duration};

use podnest_core::TestClock;
use podnest_db::{
    Db,
    entities::jobs,
    kinds::{JobKind, JobState},
    queue::{self, Beside, Job, NewJob},
    sea_orm::{ConnectionTrait, EntityTrait},
    testing::{both, both_urls},
};
use serde_json::json;

const SERVER: &str = "srv_1";

async fn add_server(db: &Db) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(
        "INSERT INTO servers (id, name, kind, status) VALUES \
         ('srv_1', 'here', 'local', 'ok'), ('srv_2', 'there', 'ssh', 'ok')",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

fn job(run_at_ms: i64) -> NewJob {
    NewJob {
        kind: JobKind::Deploy,
        payload: json!({ "deploy_id": "dep_1" }),
        server_id: SERVER.into(),
        group_key: None,
        run_at_ms,
    }
}

fn in_group(key: &str) -> NewJob {
    NewJob { group_key: Some(key.into()), ..job(0) }
}

async fn add(db: &Db, job: NewJob) -> String {
    let tx = db.begin_write().await.unwrap();
    let id = queue::enqueue(&tx, job).await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn claim(db: &Db, clock: &TestClock, worker: &str, at_once: u32) -> Option<Job> {
    queue::claim(db, clock, worker, SERVER, JobKind::Deploy, at_once).await.unwrap()
}

async fn saved(db: &Db, id: &str) -> jobs::Model {
    jobs::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn two_workers_never_get_the_same_job() {
    both(|db| async move {
        add_server(&db).await;
        for _ in 0..20 {
            add(&db, job(0)).await;
        }
        let workers = ["a", "b"].map(|worker| {
            let db = db.clone();
            tokio::spawn(async move {
                let clock = TestClock::new(1_000);
                let mut ids = Vec::new();
                while let Some(job) = claim(&db, &clock, worker, 100).await {
                    ids.push(job.id);
                }
                ids
            })
        });
        let mut ids = Vec::new();
        for worker in workers {
            ids.extend(worker.await.unwrap());
        }
        assert_eq!(ids.len(), 20);
        assert_eq!(ids.into_iter().collect::<HashSet<_>>().len(), 20);
    })
    .await;
}

#[tokio::test]
async fn the_oldest_job_comes_first_with_its_payload() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let late = add(&db, job(500)).await;
        let early = add(&db, job(100)).await;
        let first = claim(&db, &clock, "a", 5).await.unwrap();
        assert_eq!((first.id, first.tries), (early, 1));
        assert_eq!(first.payload, json!({ "deploy_id": "dep_1" }));
        assert_eq!(claim(&db, &clock, "a", 5).await.unwrap().id, late);
    })
    .await;
}

#[tokio::test]
async fn only_so_many_run_at_once() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        add(&db, job(0)).await;
        add(&db, job(0)).await;
        let first = claim(&db, &clock, "a", 1).await.unwrap();
        assert!(claim(&db, &clock, "a", 1).await.is_none());
        queue::finish(&db, &clock, &first.id, "a", 1, None).await.unwrap();
        assert!(claim(&db, &clock, "a", 1).await.is_some());
    })
    .await;
}

#[tokio::test]
async fn a_job_that_only_waits_gives_its_place_to_another() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let claim_beside = async |beside: &Beside| {
            queue::claim_beside(&db, &clock, "a", SERVER, JobKind::Deploy, 1, beside).await.unwrap()
        };
        let first = add(&db, in_group("svc_1")).await;
        let same = add(&db, in_group("svc_1")).await;
        let held = add(&db, in_group("svc_2")).await;
        let other = add(&db, in_group("svc_3")).await;
        let no_group = add(&db, job(0)).await;
        assert_eq!(claim(&db, &clock, "a", 1).await.unwrap().id, first);
        assert!(claim_beside(&Beside::default()).await.is_none());

        let beside =
            Beside { not_counted: vec![first.clone()], held_groups: vec!["svc_2".to_owned()] };
        // Not the next one of the same group, and not the one that is held back.
        assert_eq!(claim_beside(&beside).await.unwrap().id, other);
        // That one takes the place now.
        assert!(claim_beside(&beside).await.is_none());
        queue::finish(&db, &clock, &other, "a", 1, None).await.unwrap();
        // Holding back a group does not touch jobs without one.
        assert_eq!(claim_beside(&beside).await.unwrap().id, no_group);
        queue::finish(&db, &clock, &no_group, "a", 1, None).await.unwrap();
        assert!(claim_beside(&beside).await.is_none());

        queue::finish(&db, &clock, &first, "a", 1, None).await.unwrap();
        // One that has ended frees nothing any more.
        let again = claim_beside(&Beside { held_groups: vec![], ..beside.clone() }).await.unwrap();
        assert_eq!(again.id, same);
        assert!(claim_beside(&Beside { held_groups: vec![], ..beside }).await.is_none());
        assert_eq!(saved(&db, &held).await.state, JobState::Waiting);
    })
    .await;
}

#[tokio::test]
async fn servers_and_kinds_do_not_share_jobs_or_limits() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        add(&db, NewJob { server_id: "srv_2".into(), ..job(0) }).await;
        add(&db, NewJob { kind: JobKind::Backup, ..job(0) }).await;
        assert!(claim(&db, &clock, "a", 1).await.is_none());
        let backup = queue::claim(&db, &clock, "a", SERVER, JobKind::Backup, 1).await.unwrap();
        assert!(backup.is_some());
        add(&db, job(0)).await;
        assert!(claim(&db, &clock, "a", 1).await.is_some());
    })
    .await;
}

#[tokio::test]
async fn one_group_runs_one_job_at_a_time() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let first = add(&db, in_group("svc_1")).await;
        let second = add(&db, in_group("svc_1")).await;
        let other = add(&db, in_group("svc_2")).await;
        assert_eq!(claim(&db, &clock, "a", 5).await.unwrap().id, first);
        // The busy group does not hold up the others.
        assert_eq!(claim(&db, &clock, "a", 5).await.unwrap().id, other);
        assert!(claim(&db, &clock, "a", 5).await.is_none());
        queue::finish(&db, &clock, &first, "a", 1, None).await.unwrap();
        assert_eq!(claim(&db, &clock, "a", 5).await.unwrap().id, second);
    })
    .await;
}

#[tokio::test]
async fn waiting_jobs_survive_a_restart() {
    both_urls(async |url| {
        let db = Db::connect(&url).await.unwrap();
        add_server(&db).await;
        let id = add(&db, job(0)).await;
        drop(db);
        let db = Db::connect(&url).await.unwrap();
        assert_eq!(claim(&db, &TestClock::new(1_000), "a", 1).await.unwrap().id, id);
    })
    .await;
}

#[tokio::test]
async fn an_interrupted_job_runs_again_once() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let id = add(&db, job(0)).await;

        claim(&db, &clock, "a", 1).await.unwrap();
        clock.advance(Duration::from_secs(29));
        let nothing = queue::recover(&db, &clock, SERVER).await.unwrap();
        assert!(nothing.again.is_empty() && nothing.gave_up.is_empty());
        clock.advance(Duration::from_secs(2));
        let first = queue::recover(&db, &clock, SERVER).await.unwrap();
        assert_eq!((first.again, first.gave_up), (vec![id.clone()], vec![]));

        assert_eq!(claim(&db, &clock, "b", 1).await.unwrap().tries, 2);
        clock.advance(Duration::from_secs(31));
        let second = queue::recover(&db, &clock, SERVER).await.unwrap();
        assert_eq!((second.again, second.gave_up), (vec![], vec![id.clone()]));
        assert!(claim(&db, &clock, "b", 1).await.is_none());
        let saved = saved(&db, &id).await;
        assert_eq!(saved.state, JobState::Failed);
        assert!(saved.error.unwrap().contains("interrupted"));
    })
    .await;
}

#[tokio::test]
async fn a_heartbeat_keeps_a_long_job() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let id = add(&db, job(0)).await;
        claim(&db, &clock, "a", 1).await.unwrap();
        for _ in 0..6 {
            clock.advance(Duration::from_secs(10));
            assert!(queue::heartbeat(&db, &clock, &id, "a", 1).await.unwrap());
        }
        assert!(queue::recover(&db, &clock, SERVER).await.unwrap().again.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_job_that_cannot_run_yet_waits_again() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let id = add(&db, job(0)).await;
        let job = claim(&db, &clock, "a", 1).await.unwrap();
        assert!(!queue::postpone(&db, &job, "b", 6_000).await.unwrap());
        assert!(queue::postpone(&db, &job, "a", 6_000).await.unwrap());
        // Its worker says that the handler is done, and that changes nothing.
        assert!(!queue::finish(&db, &clock, &id, "a", 1, None).await.unwrap());
        assert!(claim(&db, &clock, "a", 1).await.is_none());
        clock.advance(Duration::from_secs(5));
        let again = claim(&db, &clock, "a", 1).await.unwrap();
        assert_eq!((&*again.id, again.tries), (&*id, 2));
        assert!(queue::finish(&db, &clock, &id, "a", 2, None).await.unwrap());
        assert_eq!(saved(&db, &id).await.state, JobState::Done);
    })
    .await;
}

#[tokio::test]
async fn a_slow_worker_learns_it_lost_the_job() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let id = add(&db, job(0)).await;
        claim(&db, &clock, "a", 1).await.unwrap();
        clock.advance(Duration::from_secs(31));
        queue::recover(&db, &clock, SERVER).await.unwrap();
        assert!(!queue::heartbeat(&db, &clock, &id, "a", 1).await.unwrap());
        claim(&db, &clock, "b", 1).await.unwrap();
        assert!(!queue::heartbeat(&db, &clock, &id, "a", 1).await.unwrap());
        assert!(queue::heartbeat(&db, &clock, &id, "b", 2).await.unwrap());
        // Nor can it end the job that another worker is doing.
        assert!(!queue::finish(&db, &clock, &id, "a", 1, None).await.unwrap());
        assert_eq!(saved(&db, &id).await.state, JobState::Running);
        assert!(queue::finish(&db, &clock, &id, "b", 2, None).await.unwrap());
        assert_eq!(saved(&db, &id).await.state, JobState::Done);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_try_cannot_end_the_next_one_of_the_same_worker() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let id = add(&db, job(0)).await;
        claim(&db, &clock, "a", 1).await.unwrap();
        // The database did not answer for a while, so no heartbeat was saved.
        clock.advance(Duration::from_secs(31));
        queue::recover(&db, &clock, SERVER).await.unwrap();
        claim(&db, &clock, "a", 1).await.unwrap();

        assert!(!queue::heartbeat(&db, &clock, &id, "a", 1).await.unwrap());
        assert!(!queue::finish(&db, &clock, &id, "a", 1, None).await.unwrap());
        assert!(queue::heartbeat(&db, &clock, &id, "a", 2).await.unwrap());
        assert!(queue::finish(&db, &clock, &id, "a", 2, None).await.unwrap());
        assert_eq!(saved(&db, &id).await.state, JobState::Done);
    })
    .await;
}

#[tokio::test]
async fn canceling_drops_only_what_is_still_waiting() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let running = add(&db, in_group("svc_1")).await;
        claim(&db, &clock, "a", 1).await.unwrap();
        let waiting = add(&db, in_group("svc_1")).await;
        let other = add(&db, in_group("svc_2")).await;

        let tx = db.begin_write().await.unwrap();
        assert_eq!(
            queue::cancel_waiting(&tx, "svc_1").await.unwrap(),
            std::slice::from_ref(&waiting)
        );
        tx.commit().await.unwrap();
        assert_eq!(saved(&db, &waiting).await.state, JobState::Canceled);
        assert_eq!(saved(&db, &running).await.state, JobState::Running);
        assert_eq!(saved(&db, &other).await.state, JobState::Waiting);
    })
    .await;
}

#[tokio::test]
async fn a_failed_job_keeps_its_reason_and_is_not_run_again() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        let id = add(&db, job(0)).await;
        claim(&db, &clock, "a", 1).await.unwrap();
        queue::finish(&db, &clock, &id, "a", 1, Some("the disk is full".into())).await.unwrap();
        let saved = saved(&db, &id).await;
        assert_eq!((saved.state, saved.finished_at), (JobState::Failed, Some(1_000)));
        assert_eq!(saved.error.as_deref(), Some("the disk is full"));
        assert!(claim(&db, &clock, "a", 1).await.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_job_for_later_waits() {
    both(|db| async move {
        add_server(&db).await;
        let clock = TestClock::new(1_000);
        add(&db, job(61_000)).await;
        assert!(claim(&db, &clock, "a", 1).await.is_none());
        clock.advance(Duration::from_secs(60));
        assert!(claim(&db, &clock, "a", 1).await.is_some());
    })
    .await;
}
