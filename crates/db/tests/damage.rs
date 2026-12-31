//! A damaged SQLite file is noticed on start, and copies help to come back from it.

use std::{
    fs,
    io::{Seek, SeekFrom, Write},
    path::Path,
    time::Duration,
};

use podnest_core::{Error, Result};
use podnest_db::{
    Db,
    entities::settings,
    sea_orm::{ActiveValue::Set, ConnectionTrait, EntityTrait, PaginatorTrait},
    testing::both,
    values::Json,
};
use serde_json::json;

async fn connect(folder: &Path) -> Result<Db> {
    Db::connect(&format!("sqlite://{}/podnest.db", folder.display())).await
}

async fn add(db: &Db, from: i32, to: i32) {
    let tx = db.begin_write().await.unwrap();
    let rows = (from..to).map(|n| settings::ActiveModel {
        id: Set(format!("set_{n}")),
        key: Set(format!("key {n}")),
        value: Set(Some(Json(json!("x".repeat(200))))),
        value_sealed: Set(None),
    });
    settings::Entity::insert_many(rows).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// As after the program ended: everything is in the one file.
async fn close(db: Db) {
    let sql = "PRAGMA wal_checkpoint(TRUNCATE)";
    db.usage().execute_unprepared(sql).await.unwrap();
    db.close().await.unwrap();
}

fn overwrite(file: &Path, from: u64, bytes: usize) {
    let mut file = fs::File::options().write(true).open(file).unwrap();
    file.seek(SeekFrom::Start(from)).unwrap();
    file.write_all(&vec![0xAA; bytes]).unwrap();
}

fn is_damaged(result: Result<Db>) -> bool {
    match result {
        Err(Error::Conflict { message }) => {
            assert!(message.contains("podnest-admin restore-database"), "{message}");
            true
        }
        Err(error) => panic!("{error}"),
        Ok(_) => false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn damage_is_noticed_on_start_and_a_copy_helps() {
    for (what, from, bytes) in [("its start", 0, 200), ("its middle", 3 * 4096, 20 * 4096)] {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("podnest.db");
        let db = connect(folder.path()).await.unwrap();
        add(&db, 0, 300).await;
        let copy = db.copy("podnest-1", 4).await.unwrap().unwrap();
        add(&db, 300, 600).await;
        close(db).await;
        assert!(!is_damaged(connect(folder.path()).await), "{what} was fine");

        overwrite(&file, from, bytes);
        let broken = fs::read(&file).unwrap();
        assert!(is_damaged(connect(folder.path()).await), "{what}");
        assert!(fs::read(&file).unwrap() == broken, "{what}: the damaged file was changed");

        for end in ["", "-wal", "-shm"] {
            fs::remove_file(folder.path().join(format!("podnest.db{end}"))).ok();
        }
        // Without its file, Podnest must not start as if it was new.
        assert!(is_damaged(connect(folder.path()).await), "{what}");
        assert!(!file.exists());
        fs::copy(&copy, &file).unwrap();
        let db = connect(folder.path()).await.unwrap();
        assert_eq!(settings::Entity::find().count(db.read()).await.unwrap(), 300);
        add(&db, 300, 301).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn damaged_usage_numbers_are_moved_aside() {
    let folder = tempfile::tempdir().unwrap();
    let db = connect(folder.path()).await.unwrap();
    add(&db, 0, 5).await;
    close(db).await;
    overwrite(&folder.path().join("podnest-usage.db"), 0, 4096);
    let db = connect(folder.path()).await.unwrap();
    assert_eq!(settings::Entity::find().count(db.read()).await.unwrap(), 5);
    db.usage().execute_unprepared("DELETE FROM uptime_checks").await.unwrap();
    let aside = fs::read(folder.path().join("podnest-usage.db.damaged")).unwrap();
    assert_eq!(aside[..4], [0xAA; 4]);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_newest_copies_stay() {
    both(async |db| {
        for n in 1..=4 {
            db.copy(&format!("podnest-{n}"), 2).await.unwrap();
        }
        let copies = db.copies().unwrap();
        let names: Vec<_> =
            copies.iter().map(|copy| copy.file_name().unwrap().to_str().unwrap()).collect();
        // PostgreSQL has none.
        assert!(names.is_empty() || names == ["podnest-3.db", "podnest-4.db"], "{names:?}");
        assert_eq!(db.file().is_none(), names.is_empty());
    })
    .await;
}

/// A new empty file must not take the place of the good copies.
#[tokio::test(flavor = "multi_thread")]
async fn no_copy_is_made_of_a_file_that_is_gone() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("podnest.db");
    let db = connect(folder.path()).await.unwrap();
    add(&db, 0, 300).await;
    let good = db.copy("podnest-1", 1).await.unwrap().unwrap();
    for end in ["", "-wal", "-shm"] {
        fs::remove_file(folder.path().join(format!("podnest.db{end}"))).ok();
    }
    db.copy("podnest-2", 1).await.unwrap_err();
    assert!(!file.exists());
    // An empty file is no database either.
    fs::write(&file, "").unwrap();
    db.copy("podnest-3", 1).await.unwrap_err();
    assert_eq!(db.copies().unwrap(), [good]);
}

/// After a kill, the last changes are still in a second file. SQLite would move them into the
/// first one.
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_file_stays_as_it_is_after_a_kill() {
    let (running, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let db = connect(running.path()).await.unwrap();
    add(&db, 0, 300).await;
    let whole = db.copy("podnest-1", 1).await.unwrap().unwrap();
    close(db).await;
    let db = connect(running.path()).await.unwrap();
    add(&db, 300, 310).await;
    for end in ["", "-wal"] {
        let name = format!("podnest.db{end}");
        fs::copy(running.path().join(&name), folder.path().join(&name)).unwrap();
    }
    fs::create_dir(folder.path().join("copies")).unwrap();
    fs::copy(whole, folder.path().join("copies/podnest-1.db")).unwrap();
    let files = ["podnest.db", "podnest.db-wal"].map(|name| folder.path().join(name));
    overwrite(&files[0], 3 * 4096, 4 * 4096);
    let before = files.each_ref().map(|file| fs::read(file).unwrap());
    assert!(!before[1].is_empty());

    assert!(is_damaged(connect(folder.path()).await));
    // Connections that were dropped close in the background.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(files.each_ref().map(|file| fs::read(file).unwrap()) == before);
}

/// On a new server all data is still in the second file. Without it, the first one is a healthy
/// database without tables.
#[tokio::test(flavor = "multi_thread")]
async fn a_database_that_lost_its_tables_is_not_a_new_one() {
    let (running, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let db = connect(running.path()).await.unwrap();
    add(&db, 0, 5).await;
    let whole = db.copy("podnest-1", 1).await.unwrap().unwrap();
    for end in ["", "-wal"] {
        let name = format!("podnest.db{end}");
        fs::copy(running.path().join(&name), folder.path().join(&name)).unwrap();
    }
    let len = fs::metadata(folder.path().join("podnest.db")).unwrap().len();
    assert!(len > 0 && len <= 4096, "{len}");
    overwrite(&folder.path().join("podnest.db-wal"), 0, 9000);
    fs::create_dir(folder.path().join("copies")).unwrap();
    fs::copy(whole, folder.path().join("copies/podnest-1.db")).unwrap();
    assert!(is_damaged(connect(folder.path()).await));

    // Without a copy, it is a first start that was cut off.
    fs::remove_dir_all(folder.path().join("copies")).unwrap();
    assert!(!is_damaged(connect(folder.path()).await));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_failed_takes_no_space() {
    let folder = tempfile::tempdir().unwrap();
    let db = connect(folder.path()).await.unwrap();
    // The last step fails, because a folder is in its place.
    fs::create_dir_all(folder.path().join("copies/podnest-1.db/full")).unwrap();
    db.copy("podnest-1", 1).await.unwrap_err();
    assert!(!folder.path().join("copies/half").exists());
}

/// Such as after the clock of the server was wrong for a while.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_copy_stays_beside_copies_from_the_future() {
    let folder = tempfile::tempdir().unwrap();
    let db = connect(folder.path()).await.unwrap();
    for name in ["podnest-1", "podnest-8", "podnest-9", "podnest-2", "podnest-3"] {
        let copy = db.copy(name, 2).await.unwrap().unwrap();
        assert!(copy.exists(), "{name}");
    }
    let copies = db.copies().unwrap();
    let names: Vec<_> = copies.iter().map(|copy| copy.file_name().unwrap()).collect();
    assert_eq!(names, ["podnest-2.db", "podnest-3.db"]);
}
