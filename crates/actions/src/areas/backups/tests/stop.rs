use super::*;

#[tokio::test]
async fn a_backup_that_waits_or_runs_can_be_stopped() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for state in [BackupState::Queued, BackupState::Running] {
            shop.finish_jobs().await;
            let id = shop.backup().await;
            shop.state(&id, state).await;
            let (_, event) = shop.run(StopBackup { id: id.clone() }).await;
            let job = shop.job().await;
            let why = Some("It was stopped by a person.".to_owned());
            assert_eq!((job.state, job.error), (JobState::Canceled, why));
            let row = shop.rows().await.pop().unwrap();
            assert_eq!((row.id, row.state), (id.clone(), BackupState::Failed));
            assert!(is_stopped(shop.cx.db.read(), &id).await.unwrap());

            // Once is enough, and nobody can take it back.
            assert_eq!(shop.fails(StopBackup { id }).await.code(), "conflict");
            undo(&shop.cx, &shop.team.admin, &event).await.unwrap_err();
        }
    })
    .await;
}

#[tokio::test]
async fn only_a_backup_that_is_not_over_can_be_stopped() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        let member = &shop.team.member;
        let project = shop.project(&shop.service).await;
        shop.may(member, &[(&project, &["backups.read"])]).await;
        shop.refuses(member, StopBackup { id: id.clone() }, "backups.create").await;
        assert!(!is_stopped(shop.cx.db.read(), &id).await.unwrap());

        shop.finish_jobs().await;
        shop.state(&id, BackupState::Done).await;
        assert_eq!(shop.fails(StopBackup { id: id.clone() }).await.code(), "conflict");

        // The copy from before a restore is made by the restore itself.
        shop.run(RestoreData::new(&id, false)).await;
        let before = shop.rows().await.pop().unwrap();
        assert_eq!(before.reason, BackupReason::BeforeRestore);
        assert_eq!(shop.fails(StopBackup { id: before.id }).await.code(), "conflict");
        assert_eq!(shop.job().await.state, JobState::Waiting);
    })
    .await;
}
