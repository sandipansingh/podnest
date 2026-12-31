//! Checking backups by restoring a copy.

use std::fs;

use podnest_actions::areas::{
    backups::{VERIFY, VerifyBackup},
    databases::StopDatabase,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{backups, jobs, notification_targets},
    kinds::{JobKind, JobState},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
    values::Json,
};
use serde_json::json;
use tokio::time::{Duration, sleep};
use tokio_util::sync::CancellationToken;

use super::{PASSWORD, POSTGRES, SAMPLES, Shop, docker};

impl Shop {
    /// Checks it through the action and the job, and returns why the check could not be done.
    async fn check(&self, id: &str) -> Option<String> {
        self.run(VerifyBackup { id: id.to_owned() }).await;
        self.work().await
    }

    /// A team chat that wants to hear about backups.
    async fn add_chat(&self) {
        let cx = &self.engine.cx;
        let id = new_id("ntt");
        let settings = serde_json::to_vec(&json!({ "url": "https://chat.example.com/" })).unwrap();
        let sealed = cx.secrets.seal(&settings, &format!("notification_targets:{id}")).unwrap();
        let tx = cx.db.begin_write().await.unwrap();
        notification_targets::ActiveModel {
            id: Set(id),
            team_id: Set(self.team.id.clone()),
            provider: Set("webhook".into()),
            name: Set("Team chat".into()),
            settings_sealed: Set(sealed.into()),
            events: Set(Json(json!(["backup.*"]))),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn jobs(&self, kind: JobKind) -> Vec<jobs::Model> {
        let jobs = jobs::Entity::find().filter(jobs::Column::Kind.eq(kind));
        jobs.all(self.engine.cx.db.read()).await.unwrap()
    }

    /// What the team was told, as text.
    async fn alerts(&self) -> Vec<String> {
        let jobs = self.jobs(JobKind::Check).await;
        jobs.into_iter().map(|job| job.payload.0["notice"].to_string()).collect()
    }

    /// Nothing of a check is left.
    fn is_tidy(&self) {
        let label = format!("label=dev.podnest.environment={}", self.environment);
        let names = docker(&["ps", "-a", "--filter", &label, "--format", "{{.Names}}"]).unwrap();
        assert_eq!(names, self.name);
        let volumes = docker(&["volume", "ls", "-q", "--filter", &label]).unwrap();
        assert_eq!(volumes.lines().count(), 1, "{volumes}");
    }
}

fn checked(row: &backups::Model) -> (bool, Option<&str>) {
    (row.verified_at.is_some(), row.verify_result.as_deref())
}

#[tokio::test]
async fn every_engine_can_check_its_backups() {
    for sample in SAMPLES {
        both(|db| async move {
            println!("engine: {}", sample.engine);
            let shop = Shop::new(db, sample).await;
            shop.add_chat().await;
            shop.write("first");
            let made = shop.backup().await;
            shop.write("second");
            assert_eq!(checked(&made), (false, None));
            assert_eq!(shop.check(&made.id).await, None);
            assert_eq!(checked(&shop.row(&made.id).await), (true, None));
            shop.holds("second");
            shop.is_tidy();
            assert_eq!(shop.alerts().await, [""; 0]);
        })
        .await;
    }
}

#[tokio::test]
async fn a_broken_backup_is_found_and_reported() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.add_chat().await;
        shop.write("first");
        let made = shop.backup().await;
        let file = shop.file(&made);
        let good = fs::read(&file).unwrap();

        let mut changed = good.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        for wrong in [&changed[..], &good[..good.len() - 20], b""] {
            fs::write(&file, wrong).unwrap();
            assert_eq!(shop.check(&made.id).await, None);
            let row = shop.row(&made.id).await;
            let (at, reason) = checked(&row);
            assert!(at && reason.unwrap().contains("damaged"), "{reason:?}");
        }
        fs::remove_file(&file).unwrap();
        assert_eq!(shop.check(&made.id).await, None);
        let row = shop.row(&made.id).await;
        assert!(checked(&row).1.unwrap().contains("no longer in the place"));
        let alerts = shop.alerts().await;
        assert_eq!(alerts.len(), 4);
        assert!(alerts[0].contains("backup.check_failed"), "{}", alerts[0]);
        assert!(alerts[0].contains("is broken") && alerts[0].contains(&made.id), "{}", alerts[0]);

        // A good result replaces a bad one.
        fs::write(&file, good).unwrap();
        assert_eq!(shop.check(&made.id).await, None);
        assert_eq!(checked(&shop.row(&made.id).await), (true, None));
        shop.is_tidy();
    })
    .await;
}

#[tokio::test]
async fn a_complete_file_with_useless_data_is_broken_too() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.add_chat().await;
        shop.write("first");
        // The program for copies ends well, but what it writes is not a copy.
        let path = shop.folder.path().join("pg_dump");
        fs::write(&path, "#!/bin/sh\necho 'not a copy'\n").unwrap();
        let place = docker(&["exec", &shop.name, "sh", "-c", "command -v pg_dump"]).unwrap();
        // On its own, because it can be a link to a program that others use too.
        docker(&["exec", &shop.name, "rm", &place]).unwrap();
        docker(&["cp", path.to_str().unwrap(), &format!("{}:{place}", shop.name)]).unwrap();
        docker(&["exec", &shop.name, "chmod", "755", &place]).unwrap();
        let made = shop.backup().await;

        assert_eq!(shop.check(&made.id).await, None);
        let row = shop.row(&made.id).await;
        let reason = checked(&row).1.unwrap();
        assert!(reason.contains("could not be restored"), "{reason}");
        assert!(!reason.contains(PASSWORD), "{reason}");
        let alerts = shop.alerts().await;
        assert_eq!(alerts.len(), 1);
        assert!(!alerts[0].contains("pg_restore"), "it could repeat data: {}", alerts[0]);
        shop.holds("first");
        shop.is_tidy();
    })
    .await;
}

#[tokio::test]
async fn a_store_that_does_not_answer_says_nothing_about_the_backup() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.add_chat().await;
        shop.write("first");
        let made = shop.backup().await;
        let (place, away) = (shop.folder.path().join("places"), shop.folder.path().join("away"));
        fs::rename(&place, &away).unwrap();
        shop.check(&made.id).await.expect("an error");
        assert_eq!(checked(&shop.row(&made.id).await), (false, None));
        assert_eq!(shop.alerts().await, [""; 0]);

        // It waits a day before it tries again by itself.
        fs::rename(&away, &place).unwrap();
        shop.backups().start_checks().await.unwrap();
        assert_eq!(shop.jobs(JobKind::Verify).await.len(), 1);
        shop.team.clock.advance(Duration::from_secs(25 * 60 * 60));
        shop.backups().start_checks().await.unwrap();
        assert_eq!(shop.work().await, None);
        assert_eq!(checked(&shop.row(&made.id).await), (true, None));
    })
    .await;
}

#[tokio::test]
async fn each_backup_is_checked_once_by_itself() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let [old, new] = [shop.backup().await, shop.backup().await];
        // Checking does not need the real database.
        shop.run(StopDatabase { id: shop.service.clone() }).await;
        docker(&["stop", &shop.name]).unwrap();

        shop.backups().start_checks().await.unwrap();
        shop.backups().start_checks().await.unwrap();
        let jobs = shop.jobs(JobKind::Verify).await;
        assert_eq!(jobs.len(), 1, "one at a time");
        assert_eq!(jobs[0].payload.0["backup_id"], new.id, "the newest first");
        assert_eq!(shop.work().await, None);
        assert_eq!(checked(&shop.row(&new.id).await), (true, None));

        shop.backups().start_checks().await.unwrap();
        assert_eq!(shop.work().await, None);
        assert_eq!(checked(&shop.row(&old.id).await), (true, None));
        shop.backups().start_checks().await.unwrap();
        let jobs = shop.jobs(JobKind::Verify).await;
        assert_eq!(jobs.len(), 2);
        assert!(jobs.iter().all(|job| job.state == JobState::Done));
        shop.is_tidy();
    })
    .await;
}

#[tokio::test]
async fn a_check_that_was_cut_off_leaves_nothing_behind() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let made = shop.backup().await;
        shop.run(VerifyBackup { id: made.id.clone() }).await;
        let name = format!("check-{}", made.id);
        {
            // engine dies while the copy runs.
            let (backups, stop) = (shop.backups(), CancellationToken::new());
            let half = async {
                while docker(&["inspect", &name]).is_err() {
                    sleep(Duration::from_millis(20)).await;
                }
            };
            tokio::select! {
                done = backups.verify(&made.id, &stop) => panic!("it was too fast: {done:?}"),
                () = half => {}
            }
        }
        // The job is still there, so it is left alone.
        shop.backups().start_checks().await.unwrap();
        docker(&["inspect", &name]).unwrap();
        // The queue gave up.
        let tx = shop.engine.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.backups().start_checks().await.unwrap();
        shop.is_tidy();
        assert_eq!(shop.jobs(JobKind::Verify).await[0].payload.0["handler"], VERIFY);
        assert_eq!(shop.work().await, None);
        assert_eq!(checked(&shop.row(&made.id).await), (true, None));

        // Stopped by a person.
        let stop = CancellationToken::new();
        let backups = shop.backups();
        let stopped = async {
            while docker(&["inspect", &name]).is_err() {
                sleep(Duration::from_millis(20)).await;
            }
            stop.cancel();
        };
        let (done, ()) = tokio::join!(backups.verify(&made.id, &stop), stopped);
        done.unwrap_err();
        shop.is_tidy();
    })
    .await;
}
