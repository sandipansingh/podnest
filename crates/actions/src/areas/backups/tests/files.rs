use crate::Risk;

use super::*;

#[tokio::test]
async fn a_download_needs_the_rights_to_the_data_and_is_written_down() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        let action = DownloadBackup { id: id.clone() };
        let error = shop.fails(action.clone()).await.public_message();
        assert!(error.contains("not complete"), "{error}");
        shop.state(&id, BackupState::Done).await;

        let project = shop.project(&shop.service).await;
        let member = &shop.team.member;
        shop.may(member, &[(&project, &["backups.read", "databases.update"])]).await;
        shop.refuses(member, action.clone(), "backups.restore").await;
        shop.may(member, &[(&project, &["backups.*", "databases.read"])]).await;
        shop.refuses(member, action.clone(), "databases.update").await;
        shop.may(member, &[(&project, &["backups.restore", "databases.update"])]).await;
        let change = crate::preview(&shop.cx, member, action.clone()).await.unwrap();
        assert!(change.after["file"].as_str().unwrap().ends_with(".dump"), "{change:?}");

        let (_, event) = shop.run(action.clone()).await;
        let row = audit_events::Entity::find_by_id(event).one(shop.cx.db.read()).await;
        let row = row.unwrap().unwrap();
        assert_eq!((&*row.action, row.target_id), ("backups.download", Some(id.clone())));

        // Of a service that is gone, nobody knows what it was. So it takes both, in the whole team.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let mut row = find_backup(&tx, &id).await.unwrap().into_active_model();
        row.service_id = Set(None);
        row.location = Set(Some("shop-db/2027-01-01T03-00Z-bak_1.backup".into()));
        row.update(&*tx).await.unwrap();
        let needs = action.needs(&tx).await.unwrap();
        let needs: Vec<_> = needs.into_iter().map(|(name, at)| (name, at.project_id)).collect();
        assert_eq!(needs, [("databases.update".into(), None), ("volumes.update".into(), None)]);
        let change = action.preview(&tx).await.unwrap();
        assert_eq!(change.after["file"], "shop-db-2027-01-01T03-00Z.backup");
        drop(tx);

        // Podnest's own data is that of all teams.
        let own = shop.run(CreateBackup::new(PODNEST, &shop.store)).await.0.id;
        shop.state(&own, BackupState::Done).await;
        let error = shop.fails(DownloadBackup { id: own }).await.public_message();
        assert!(error.contains("all teams"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_file_becomes_a_backup_and_the_database_stays_as_it_is() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.finish_jobs().await;
        let new = || BackupFromFile::new(&shop.service, &shop.store);
        let project = shop.project(&shop.service).await;
        let member = &shop.team.member;
        shop.may(member, &[(&project, &["databases.update"])]).await;
        shop.refuses(member, new(), "backups.create").await;
        shop.may(member, &[(&project, &["backups.*"])]).await;
        shop.refuses(member, new(), "databases.update").await;

        let action = new();
        assert_eq!(action.risk(), Risk::Risky);
        let id = action.id().to_owned();
        shop.run(action).await;
        let row = shop.rows().await.remove(0);
        assert_eq!((&row.id, row.reason), (&id, BackupReason::Upload));
        let days = (row.expires_at.unwrap() - shop.cx.clock.now_ms()) / DAY_MS;
        assert!((6..=7).contains(&days));
        let job = shop.job().await;
        assert_eq!(job.payload.0["handler"], FROM_FILE);
        // Its container is not taken for one that was left behind, and nothing else waits for it.
        let trial = job.payload.0["trial"].as_str().unwrap().to_owned();
        assert!(is_tried(&[job.payload.0], &trial));
        assert_ne!(job.group_key, Some(shop.service.clone()));

        let error = shop.fails(new()).await.public_message();
        assert!(error.contains("still being read"), "{error}");
        shop.state(&id, BackupState::Done).await;
        crate::preview(&shop.cx, &shop.team.admin, new()).await.unwrap();

        // A place of another team is not known here.
        let elsewhere = BackupFromFile::new(&shop.service, "bst_other");
        assert_eq!(field(shop.fails(elsewhere).await), "store_id");
    })
    .await;
}

/// One database inside a project is a file of its own tools. Only `engine` knows which.
#[tokio::test]
async fn a_database_inside_a_project_is_downloaded_too() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&shop.service).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.kind = Set(ServiceKind::Compose);
        row.update(&*tx).await.unwrap();
        let row = backups::Entity::find_by_id(&id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.state = Set(BackupState::Done);
        row.part = Set(Some("my db".into()));
        row.location = Set(Some(format!("blog.my-db.db/2027-01-01T03-00Z-{id}.backup")));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let project = shop.project(&shop.service).await;
        let member = &shop.team.member;
        let action = DownloadBackup { id };
        shop.may(member, &[(&project, &["backups.restore", "databases.update"])]).await;
        shop.refuses(member, action.clone(), "volumes.update").await;
        shop.may(member, &[(&project, &["backups.restore", "volumes.update"])]).await;
        let change = crate::preview(&shop.cx, member, action).await.unwrap();
        let name = change.after["file"].as_str().unwrap();
        assert_eq!(name, "blog-my-db-2027-01-01T03-00Z.backup");
        assert_eq!(with_ending(name, Some("sql.gz")), "blog-my-db-2027-01-01T03-00Z.sql.gz");
        for odd in [None, Some("a\"b"), Some("../x")] {
            assert_eq!(with_ending(name, odd), name);
        }
        assert_eq!(with_ending("shop.dump", Some("zip")), "shop.dump");
    })
    .await;
}

#[tokio::test]
async fn a_file_for_a_project_needs_one_of_its_databases() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.finish_jobs().await;
        let new = |part: Option<&str>, database: Option<&str>| {
            let action = BackupFromFile::new(&shop.service, &shop.store);
            action.only(part.map(Into::into), database.map(Into::into))
        };
        // A database of its own has nothing inside.
        assert_eq!(shop.fails(new(Some("db"), None)).await.code(), "invalid");
        assert_eq!(shop.fails(new(None, Some("blog"))).await.code(), "invalid");
        let tx = shop.cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&shop.service).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.kind = Set(ServiceKind::Compose);
        row.settings = Set(Json(json!({})));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let error = shop.fails(new(None, None)).await.public_message();
        assert!(error.contains("Say which one"), "{error}");
        for name in ["", "mysql", "admin", "podnest_restore_new_1", "a/b", "a\nb", &"a".repeat(65)]
        {
            assert_eq!(shop.fails(new(Some("db"), Some(name))).await.code(), "invalid", "{name}");
        }
        // It is asked what it holds, so it must run.
        let error = shop.fails(new(Some("db"), Some("blog"))).await.public_message();
        assert!(error.contains("does not run yet"), "{error}");
        let project = shop.project(&shop.service).await;
        let member = &shop.team.member;
        shop.may(member, &[(&project, &["backups.create", "databases.update"])]).await;
        shop.refuses(member, new(Some("db"), None), "services.update").await;
    })
    .await;
}

/// A file that looks broken in an editor makes people think that their backup is lost.
#[test]
fn every_kind_of_database_says_how_its_file_is_read() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
    let window = read("dashboard/src/areas/backups/file.ts");
    let (_, window) = window.split_once("const reads:").unwrap();
    let (window, _) = window.split_once("\n}\n").unwrap();
    let docs = read("site/src/content/docs/databases/restore.md");
    let (_, docs) = docs.split_once("## Download a backup").unwrap();
    let (docs, _) = docs.split_once("\n## ").unwrap();
    let engines = podnest_integrations::all().into_iter();
    let engines = engines.filter(|one| one.kind == podnest_integrations::Kind::Databases);
    let mut count = 0;
    for engine in engines {
        let ending =
            format!("`.{}`", crate::areas::databases::engine(engine.id).unwrap().dump_ending());
        assert!(window.contains(&format!("\n  {}: ", engine.id)), "{}: file.ts", engine.id);
        let row = docs
            .lines()
            .find(|line| line.split('|').nth(1).is_some_and(|kinds| kinds.contains(engine.name)));
        assert!(
            row.is_some_and(|row| row.contains(&ending)),
            "{}: restore.md, {ending}",
            engine.id
        );
        count += 1;
    }
    assert!(count > 9);
}

/// Otherwise a green backup hides that most files of an app are in none.
#[tokio::test]
async fn folders_of_the_server_are_named_because_they_are_not_copied() {
    for of in [ServiceKind::App, ServiceKind::Compose] {
        both(|db| async move {
            let shop = Shop::new(db).await;
            let warnings = async || {
                let (admin, plan) = (&shop.team.admin, shop.new_plan("0 3 * * *", None));
                let made = CreateBackup::new(&shop.service, &shop.store).offline(true);
                let made = crate::preview(&shop.cx, admin, made).await.unwrap().warnings.join(" ");
                let plan = crate::preview(&shop.cx, admin, plan.offline(true)).await.unwrap();
                assert_eq!(made, plan.warnings.join(" "));
                made
            };
            let tx = shop.cx.db.begin_write().await.unwrap();
            let row = services::Entity::find_by_id(&shop.service).one(&*tx).await.unwrap().unwrap();
            let mut row = row.into_active_model();
            row.kind = Set(of);
            row.settings = Set(Json(json!({})));
            row.update(&*tx).await.unwrap();
            let volume = |kind, folder: Option<&str>, deleted_at| {
                let id = new_id("vol");
                volumes::ActiveModel {
                    id: Set(id.clone()),
                    service_id: Set(shop.service.clone()),
                    name: Set(id.clone()),
                    mount_path: Set(format!("/{id}")),
                    kind: Set(kind),
                    marker_id: Set(folder.map(str::to_owned)),
                    deleted_at: Set(deleted_at),
                }
            };
            volume(VolumeKind::Volume, None, None).insert(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            assert!(!warnings().await.contains("folders of the server"));

            let tx = shop.cx.db.begin_write().await.unwrap();
            if of == ServiceKind::App {
                let folder = |path, deleted_at| volume(VolumeKind::Folder, Some(path), deleted_at);
                folder("/mnt/films:ro", None).insert(&*tx).await.unwrap();
                folder("/mnt/data", None).insert(&*tx).await.unwrap();
                folder("/mnt/gone", Some(1)).insert(&*tx).await.unwrap();
            } else {
                let row = services::Entity::find_by_id(&shop.service).one(&*tx).await.unwrap();
                let mut row = row.unwrap().into_active_model();
                row.settings =
                    Set(Json(json!({ "server_folders": ["/mnt/films:ro", "/mnt/data"] })));
                row.update(&*tx).await.unwrap();
            }
            tx.commit().await.unwrap();
            let warnings = warnings().await;
            assert!(warnings.ends_with("copy them yourself: /mnt/data, /mnt/films"), "{warnings}");
        })
        .await;
    }
}
