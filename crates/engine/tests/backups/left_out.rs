//! A backup says what else its server held.

use super::*;

const MAKE: &str = r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 -c "CREATE DATABASE reports""#;
const USER: &str = r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 -c "CREATE ROLE reader""#;

impl Shop {
    /// The newest backup after the next planned time, and what it leaves out.
    async fn planned(&self) -> serde_json::Value {
        self.team.clock.advance(Duration::from_secs(24 * 60 * 60));
        self.backups().start_due().await.unwrap();
        assert_eq!(self.work_on(&[JobKind::Backup]).await, None);
        let row = self.rows().await.pop().unwrap();
        assert_eq!((row.state, row.reason), (BackupState::Done, BackupReason::Schedule));
        row.left_out.unwrap().0
    }
}

#[tokio::test]
async fn a_backup_names_a_second_database_and_the_team_hears_it_once() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.add_chat().await;
        let (service, store) = (shop.service.clone(), shop.store.clone());
        shop.run(CreatePlan::new(service, store, "0 3 * * *".into(), None, None, None)).await;
        assert_eq!(shop.planned().await, json!([]));
        shop.client(MAKE, "").unwrap();
        // Whoever starts one by hand sees it in the list.
        assert_eq!(shop.backup().await.left_out.unwrap().0, json!(["the database reports"]));
        assert_eq!(shop.alerts().await, [""; 0]);

        assert_eq!(shop.planned().await, json!(["the database reports"]));
        shop.planned().await;
        let told = shop.alerts().await;
        assert_eq!(told.len(), 1);
        assert!(told[0].contains("backup.incomplete"), "{}", told[0]);
        assert!(told[0].contains("Not in the backup: the database reports."), "{}", told[0]);

        shop.client(USER, "").unwrap();
        assert_eq!(shop.planned().await, json!(["the database reports", "the user reader"]));
        assert_eq!(shop.alerts().await.len(), 2, "this is new");
    })
    .await;
}

/// The data is there, so the backup is good.
#[tokio::test]
async fn a_backup_is_good_if_nobody_can_say_what_it_leaves_out() {
    both(|db| async move {
        let shop = Shop::new(db, &POSTGRES).await;
        shop.add_chat().await;
        shop.write("first");
        // Only the program that lists it is gone, and not the one that copies the data.
        docker(&["exec", "-u", "root", &shop.name, "sh", "-c", "rm -f $(which -a psql)"]).unwrap();
        let made = shop.backup().await;
        assert_eq!((made.state, made.left_out), (BackupState::Done, None));
        assert_eq!(shop.alerts().await, [""; 0]);
    })
    .await;
}
