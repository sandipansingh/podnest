//! Files with the data of a database: on their way to a person's computer, and back.

use std::io::Write;

use flate2::{Compression, write::GzEncoder};
use podnest_actions::areas::backups::{BackupFromFile, dump_file};
use podnest_db::kinds::JobState;

use super::*;

impl Shop {
    /// What a person gets who downloads it.
    async fn download(&self, id: &str) -> Vec<u8> {
        let (_, mut data) = self.backups().for_people(id).await.unwrap();
        let mut all = Vec::new();
        data.read_to_end(&mut all).await.unwrap();
        all
    }

    /// Sends a file as `web` does, without letting engine work.
    async fn send(&self, file: &[u8]) -> (String, PathBuf) {
        let action = BackupFromFile::new(&self.service, &self.store);
        let id = action.id().to_owned();
        let path = dump_file(&self.engine.config.data_dir, &self.service, &id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, file).unwrap();
        self.run(action).await;
        (id, path)
    }

    /// Sends a file, and returns the backup and why it could not be read.
    async fn load(&self, file: &[u8]) -> (backups::Model, Option<String>) {
        let (id, path) = self.send(file).await;
        self.work().await;
        assert!(!path.exists(), "the file is removed");
        self.nothing_is_left(&id);
        let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id);
        let jobs = jobs.all(self.engine.cx.db.read()).await.unwrap();
        let job = jobs.iter().find(|job| job.payload.0["backup_id"] == *id).unwrap();
        (self.row(&id).await, job.error.clone())
    }

    fn nothing_is_left(&self, id: &str) {
        let name = format!("name=check-{id}");
        for list in [&["ps", "-aq"][..], &["volume", "ls", "-q"]] {
            assert_eq!(docker(&[list, &["--filter", &name]].concat()).unwrap(), "");
        }
    }
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut zip = GzEncoder::new(Vec::new(), Compression::fast());
    zip.write_all(data).unwrap();
    zip.finish().unwrap()
}

/// A backup is downloaded, and put back from the file.
async fn goes_out_and_back(db: Db, sample: &'static Sample) {
    println!("engine: {}", sample.engine);
    let shop = Shop::new(db, sample).await;
    shop.write("first");
    let made = shop.backup().await;
    let file = shop.download(&made.id).await;
    shop.write("second");

    let zipped = file.starts_with(&[0x1f, 0x8b]);
    let file = if zipped { file } else { gzip(&file) };
    let (loaded, error) = shop.load(&file).await;
    assert_eq!((loaded.state, error), (BackupState::Done, None));
    assert_eq!(loaded.reason, BackupReason::Upload);
    assert!(loaded.expires_at.is_some());
    let folder = format!("{}.files/", shop.name);
    assert!(loaded.location.as_ref().unwrap().starts_with(&folder));
    assert!(loaded.verified_at.is_some() && loaded.verify_result.is_none(), "it was also checked");
    shop.holds("second");

    assert_eq!(shop.restore(&loaded.id).await, None);
    shop.holds("first");
    shop.write("third");
    shop.holds("third");
}

macro_rules! files {
    ($($(#[$note:meta])* $test:ident: $sample:expr,)*) => {$(
        $(#[$note])*
        #[tokio::test]
        async fn $test() {
            const SAMPLE: &Sample = &$sample;
            goes_out_and_back(sqlite().await.1, SAMPLE).await;
        }
    )*};
}

/// What differs here is the engine. The rows are tested on both databases in the actions.
async fn sqlite() -> (tempfile::TempDir, Db) {
    let folder = tempfile::tempdir().unwrap();
    let db = Db::connect(&format!("sqlite://{}/podnest.db", folder.path().display())).await;
    (folder, db.unwrap())
}

files! {
    postgres_goes_out_and_back: POSTGRES,
    mysql_goes_out_and_back: MYSQL,
    mariadb_goes_out_and_back: MARIADB,
    clickhouse_goes_out_and_back: CLICKHOUSE,
    redis_goes_out_and_back: REDIS,
    valkey_goes_out_and_back: Sample { engine: "valkey", ..REDIS },
    keydb_goes_out_and_back: Sample { engine: "keydb", ..REDIS },
    mongodb_goes_out_and_back: MONGODB,
    sqlite_goes_out_and_back: SQLITE,
    #[ignore = "needs ghcr.io, which Podnest's older cloud machines block"]
    libsql_goes_out_and_back: LIBSQL,
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    dragonfly_goes_out_and_back: Sample { engine: "dragonfly", ..REDIS },
}

#[tokio::test]
async fn a_file_that_cannot_be_read_changes_nothing_and_says_why() {
    let (_folder, db) = sqlite().await;
    let shop = Shop::new(db, &POSTGRES).await;
    shop.write("first");
    let made = shop.backup().await;
    let sealed = fs::read(shop.file(&made)).unwrap();
    let sql = b"CREATE TABLE t (v text); INSERT INTO t VALUES ('from a file');\n".to_vec();
    let half = gzip(&sql.repeat(1000));
    for (file, reason) in [
        (&half[..half.len() / 2], "damaged or not complete"),
        (&sealed, "encrypted file of Podnest itself"),
        (b"\x28\xb5\x2f\xfd and more", "zstd"),
        (b"CREATE TABLE t (v text); DROP TABLE missing CASCADE; SELECT nothing;", "nothing"),
        (b"CREATE TABLE t ();\n\\connect missing\n", "missing"),
    ] {
        let (row, error) = shop.load(file).await;
        let error = error.expect(reason);
        assert!(error.contains(reason), "{reason}: {error}");
        assert_eq!(row.state, BackupState::Failed);
    }
    let left = shop.folder.path().join("places").join(format!("{}.files", shop.name));
    assert_eq!(fs::read_dir(left).map_or(0, |files| files.count()), 0, "nothing stays there");
    shop.holds("first");

    let (row, error) = shop.load(&sql).await;
    assert_eq!((row.state, error), (BackupState::Done, None));
    // A backup that is made later is still the newest one of the real data.
    shop.holds("first");
}

#[tokio::test]
async fn a_link_never_leads_to_another_file() {
    let (_folder, db) = sqlite().await;
    let shop = Shop::new(db, &POSTGRES).await;
    let secret = shop.folder.path().join("secret");
    fs::write(&secret, "CREATE TABLE t (v text)").unwrap();
    let (id, path) = shop.send(b"").await;
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&secret, &path).unwrap();
    assert!(shop.work().await.unwrap().contains("send it again"));
    assert_eq!(shop.row(&id).await.state, BackupState::Failed);
    assert!(secret.exists());
}

#[tokio::test]
async fn a_file_is_read_again_after_a_crash() {
    let (_folder, db) = sqlite().await;
    let shop = Shop::new(db, &POSTGRES).await;
    let (id, path) = shop.send(b"CREATE TABLE t (v text); SELECT pg_sleep(20);").await;
    let engine = shop.engine.clone();
    let claimed = queue::claim(
        &engine.cx.db,
        &*engine.cx.clock,
        &engine.worker,
        LOCAL_SERVER,
        JobKind::Backup,
        9,
    );
    let job = claimed.await.unwrap().unwrap();
    let handler = inventory::iter::<Handler>
        .into_iter()
        .find(|one| job.payload["handler"] == one.name)
        .unwrap();
    let job_id = job.id.clone();
    // engine dies while the file is read.
    let work = tokio::spawn((handler.run)(engine.clone(), job, CancellationToken::new()));
    let trial = format!("name=check-{id}");
    let start = Instant::now();
    while shop.row(&id).await.state != BackupState::Running
        || docker(&["ps", "-q", "--filter", &trial]).unwrap().is_empty()
    {
        assert!(start.elapsed() < Duration::from_secs(60));
        sleep(Duration::from_millis(200)).await;
    }
    work.abort();
    work.await.ok();
    assert!(path.exists());
    // Nothing tidies it away while the job is open.
    shop.backups().tidy().await.unwrap();
    assert_eq!(shop.row(&id).await.state, BackupState::Running);

    fs::write(&path, "CREATE TABLE t (v text)").unwrap();
    let tx = engine.cx.db.begin_write().await.unwrap();
    let row = jobs::Entity::find_by_id(&job_id).one(&*tx).await.unwrap().unwrap();
    let mut row = row.into_active_model();
    row.state = Set(JobState::Waiting);
    row.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(shop.work().await, None);
    assert_eq!(shop.row(&id).await.state, BackupState::Done);
    shop.nothing_is_left(&id);
}

#[tokio::test]
async fn a_file_that_never_ends_or_grows_too_much_is_stopped() {
    let (_folder, db) = sqlite().await;
    let shop = Shop::new(db, &POSTGRES).await;
    let take = async |file: &[u8], still: u64, longest: u64| {
        let (id, path) = shop.send(file).await;
        let (longest, stop) = (Duration::from_secs(longest), CancellationToken::new());
        let backups = shop.backups().still_at_most(Duration::from_secs(still));
        let trial = format!("{id}-file");
        let taken = backups.take_file(&id, &trial, None, longest, &stop).await;
        assert!(!path.exists());
        shop.nothing_is_left(&id);
        assert_eq!(shop.row(&id).await.state, BackupState::Failed);
        taken.unwrap_err().public_message()
    };
    assert!(take(b"SELECT pg_sleep(1000);", 3, 300).await.contains("into a backup: Nothing moved"));
    // A program that runs beside the database.
    assert!(take(b"\\! sleep 1000\n", 3, 300).await.contains("Nothing moved"));
    // One that is always busy.
    let busy = b"DO $$ BEGIN LOOP PERFORM 1; END LOOP; END $$;";
    assert!(take(busy, 3, 20).await.contains("took more than"));
}

#[tokio::test]
async fn only_old_files_that_nobody_needs_are_removed() {
    let (_folder, db) = sqlite().await;
    let shop = Shop::new(db, &POSTGRES).await;
    let (_, waiting) = shop.send(b"SELECT 1;").await;
    let dumps = waiting.parent().unwrap().parent().unwrap();
    let elsewhere = shop.folder.path().join("elsewhere");
    let old = |path: &Path| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = fs::File::create(path).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(7200)).unwrap();
    };
    let (left, new) = (dumps.join("svc_gone/bak_1.dump"), dumps.join("svc_gone/bak_2.dump"));
    old(&left);
    old(&waiting);
    old(&elsewhere.join("bak_3.dump"));
    fs::write(&new, "").unwrap();
    std::os::unix::fs::symlink(&elsewhere, dumps.join("svc_link")).unwrap();
    let check = inventory::iter::<Every>.into_iter().find(|one| one.name == "backups.files");
    (check.unwrap().run)(shop.engine.clone()).await.unwrap();
    assert!(!left.exists() && new.exists() && waiting.exists());
    assert!(elsewhere.join("bak_3.dump").exists(), "a link leads nowhere");
    assert!(!dumps.join("svc_link").exists());
}
