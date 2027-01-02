//! Checking backups by restoring a copy.

use std::fs;

use podnest_actions::areas::{
    backups::{VERIFY, VerifyBackup},
    databases::StopDatabase,
    notifications::only,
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

use super::{PASSWORD, POSTGRES, SAMPLES, Sample, Shop, docker};

impl Shop {
    /// Checks it through the action and the job, and returns why the check could not be done.
    async fn check(&self, id: &str) -> Option<String> {
        self.run(VerifyBackup { id: id.to_owned() }).await;
        self.work().await
    }

    /// A team chat that wants to hear about backups.
    pub(super) async fn add_chat(&self) {
        let cx = &self.engine.cx;
        let id = new_id("ntt");
        let settings = serde_json::to_vec(&json!({ "url": "https://chat.example.com/" })).unwrap();
        let sealed = cx.secrets.seal(&settings, &format!("notification_targets:{id}")).unwrap();
        let tx = cx.db.begin_write().await.unwrap();
        notification_targets::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(self.team.id.clone()),
            provider: Set("webhook".into()),
            name: Set("Team chat".into()),
            settings_sealed: Set(sealed.into()),
            events: Set(Json(json!(["backup.*"]))),
        }
        .insert(&*tx)
        .await
        .unwrap();
        only::save(&tx, &id, std::slice::from_ref(&self.service)).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn jobs(&self, kind: JobKind) -> Vec<jobs::Model> {
        let jobs = jobs::Entity::find().filter(jobs::Column::Kind.eq(kind));
        jobs.all(self.engine.cx.db.read()).await.unwrap()
    }

    /// What the team was told, as text.
    pub(super) async fn alerts(&self) -> Vec<String> {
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

/// Podnest's older cloud machines block the places these come from.
const ELSEWHERE: &[&str] = &["dragonfly", "libsql"];

#[tokio::test]
async fn every_engine_can_check_its_backups() {
    can_check_backups(SAMPLES.iter().filter(|one| !ELSEWHERE.contains(&one.engine))).await;
}

#[tokio::test]
#[ignore = "needs ghcr.io and docker.dragonflydb.io, which Podnest's older cloud machines block"]
async fn engines_from_elsewhere_can_check_their_backups() {
    can_check_backups(SAMPLES.iter().filter(|one| ELSEWHERE.contains(&one.engine))).await;
}

async fn can_check_backups(samples: impl Iterator<Item = &'static Sample>) {
    for sample in samples {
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
        let runs = async || {
            let ask = ["inspect", "--format", "{{.State.Running}}", &name];
            while docker(&ask).as_deref() != Ok("true") {
                sleep(Duration::from_millis(20)).await;
            }
        };
        {
            // engine dies while the copy runs.
            let (backups, stop) = (shop.backups(), CancellationToken::new());
            tokio::select! {
                done = backups.verify(&made.id, &stop) => panic!("it was too fast: {done:?}"),
                () = runs() => {}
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
            runs().await;
            stop.cancel();
        };
        let (done, ()) = tokio::join!(backups.verify(&made.id, &stop), stopped);
        done.unwrap_err();
        shop.is_tidy();
    })
    .await;
}

#[tokio::test]
async fn a_check_cannot_reach_the_real_database() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.add_chat().await;
        shop.write("first");
        // A view that is filled by asking another database, as people do for reports.
        let script = r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 -c "
            CREATE EXTENSION dblink; CREATE TABLE hits (n int)" -c "
            CREATE MATERIALIZED VIEW report AS SELECT * FROM dblink(
                'host=$4 dbname=$3 user=$1 password=SECRET',
                'INSERT INTO hits VALUES (1) RETURNING n') AS t (n int) WITH NO DATA""#;
        let script = script.replace("SECRET", "''p%41s\\''s\\\"\\$w/@:#?''");
        shop.client(&script, &shop.name).unwrap();
        let sql = |sql: &str| {
            shop.client(&format!(r#"psql -XqAtU "$1" -d "$3" -c '{sql}'"#), "").unwrap()
        };
        sql("REFRESH MATERIALIZED VIEW report");
        assert_eq!(sql("SELECT count(*) FROM hits"), "1", "the view works");
        let made = shop.backup().await;
        let error = shop.check(&made.id).await.expect("an error");
        assert!(error.contains("only be restored with a network"), "{error}");
        assert_eq!(sql("SELECT count(*) FROM hits"), "1", "the check changed the real database");
        // Nobody knows whether the backup is good, so nobody is told that it is broken.
        assert_eq!(checked(&shop.row(&made.id).await), (false, None));
        assert_eq!(shop.alerts().await, [""; 0]);
        shop.is_tidy();
    })
    .await;
}

/// Starts a check and drops it a second after its container runs, as if engine ended.
async fn cut_off(shop: &Shop, id: &str) -> String {
    let (backups, stop) = (shop.backups(), CancellationToken::new());
    let name = format!("check-{id}");
    let runs = async {
        while docker(&["inspect", "--format", "{{.State.Running}}", &name]).as_deref() != Ok("true")
        {
            sleep(Duration::from_millis(20)).await;
        }
        sleep(Duration::from_secs(1)).await;
    };
    tokio::select! {
        done = backups.verify(id, &stop) => panic!("it was too fast: {done:?}"),
        () = runs => {}
    }
    name
}

#[tokio::test]
async fn a_volume_without_its_container_is_removed_too() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let made = shop.backup().await;
        let name = cut_off(&shop, &made.id).await;
        // engine died between removing the container and removing its volume.
        docker(&["rm", "-f", &name]).unwrap();
        // Someone's own volume has a similar name.
        let own = format!("check-{}x", made.id);
        let environment = format!("dev.podnest.environment={}", shop.environment);
        let labels = ["--label", "dev.podnest.managed=true", "--label", &environment];
        docker(&[&["volume", "create"], &labels[..], &[&own]].concat()).unwrap();
        let tx = shop.engine.cx.db.begin_write().await.unwrap();
        let mut row: backups::ActiveModel = shop.row(&made.id).await.into();
        row.verified_at = Set(Some(1));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.backups().start_checks().await.unwrap();
        docker(&["volume", "rm", &own]).expect("it is still there");
        shop.is_tidy();
    })
    .await;
}

#[tokio::test]
async fn trouble_with_the_server_does_not_make_a_backup_broken() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.add_chat().await;
        shop.write("first");
        let made = shop.backup().await;
        let (backups, stop) = (shop.backups(), CancellationToken::new());
        let name = format!("check-{}", made.id);
        let end = async {
            while docker(&["rm", "-f", &name]).as_deref() != Ok(&*name) {
                sleep(Duration::from_millis(20)).await;
            }
        };
        let (checked_it, ()) = tokio::join!(backups.verify(&made.id, &stop), end);
        checked_it.unwrap_err();
        assert_eq!(checked(&shop.row(&made.id).await), (false, None));
        assert_eq!(shop.alerts().await, [""; 0]);
        shop.is_tidy();
    })
    .await;
}

/// The server can have an image that only another team may download.
#[tokio::test]
async fn a_check_never_uses_an_image_that_is_only_on_the_server() {
    let private = "podnest-test-private-check:17";
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let made = shop.backup().await;
        let real = docker(&["inspect", "--format", "{{.Image}}", &shop.name]).unwrap();
        docker(&["tag", &real, private]).unwrap();
        shop.settings(json!({ "memory_mb": 512, "image": private })).await;
        let (backups, stop) = (shop.backups(), CancellationToken::new());
        let error = backups.verify(&made.id, &stop).await.unwrap_err().to_string();
        docker(&["rmi", private]).unwrap();
        assert!(error.contains("was not found"), "{error}");
        assert_eq!(checked(&shop.row(&made.id).await), (false, None));

        shop.settings(json!({ "memory_mb": 512, "image": "postgres:17-alpine" })).await;
        backups.verify(&made.id, &stop).await.unwrap();
        assert_eq!(checked(&shop.row(&made.id).await), (true, None));
        shop.is_tidy();
    })
    .await;
}
