//! Backups in S3 storage that takes its time, or whose answer is lost.

use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

use super::*;

impl Shop {
    /// S3 storage that takes files in the smallest parts there are.
    async fn add_s3(&self, url: &str) -> String {
        podnest_integrations::network::allow_this_machine();
        let settings = [
            ("url", url),
            ("bucket", "backups"),
            ("access_key", "podnest"),
            ("secret_key", "secret-of-the-storage"),
            ("part_size_mb", "5"),
        ];
        let settings = settings.map(|(name, value)| (name.into(), Some(Secret::from(value))));
        let (team, name) = (self.team.id.clone(), new_id("storage"));
        self.run(CreateStore::new(team, StoreKind::S3, name, settings.into())).await.id
    }
}

/// The Versity gateway, a real S3 server.
struct Storage(String);

impl Storage {
    /// Also returns its address.
    async fn start() -> (Self, String) {
        let id = docker(&[
            "run",
            "-d",
            "-p",
            "127.0.0.1::7070",
            "-e",
            "ROOT_ACCESS_KEY=podnest",
            "-e",
            "ROOT_SECRET_KEY=secret-of-the-storage",
            "versity/versitygw:v1.12.0",
            "posix",
            "/tmp",
        ]);
        let storage = Self(id.unwrap().trim().to_owned());
        docker(&["exec", &storage.0, "mkdir", "/tmp/backups"]).unwrap();
        let address = docker(&["port", &storage.0, "7070/tcp"]).unwrap().trim().to_owned();
        while reqwest::get(format!("http://{address}")).await.is_err() {
            sleep(Duration::from_millis(100)).await;
        }
        (storage, address)
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        docker(&["rm", "-f", "-v", &self.0]).ok();
    }
}

/// What many kinds of storage say when a large file is finished a second time. This one would say
/// that all is well.
const GONE: &[u8] = b"HTTP/1.1 404 Not Found\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";

/// Stands between Podnest and the storage. It loses the answer when a large file was put together.
/// Returns its address, and how often that was asked.
async fn losing_answers(storage: String) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let (storage, count) = (storage.clone(), count.clone());
            tokio::spawn(async move {
                let mut server = TcpStream::connect(storage).await.unwrap();
                let (mut up, mut down) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
                let mut lose = false;
                loop {
                    tokio::select! {
                        read = client.read(&mut up) => {
                            let Ok(read @ 1..) = read else { return };
                            let start = String::from_utf8_lossy(&up[..read.min(500)]);
                            let line = start.lines().next().unwrap_or_default();
                            if line.starts_with("POST ") && line.contains("uploadId=") {
                                if count.fetch_add(1, Ordering::SeqCst) > 0 {
                                    client.write_all(GONE).await.ok();
                                    return;
                                }
                                lose = true;
                            }
                            if server.write_all(&up[..read]).await.is_err() { return }
                        }
                        read = server.read(&mut down) => {
                            let Ok(read @ 1..) = read else { return };
                            // It was done, and nobody hears of it.
                            if lose { return }
                            if client.write_all(&down[..read]).await.is_err() { return }
                        }
                    }
                }
            });
        }
    });
    (url, asked)
}

/// Otherwise a good backup would be called failed and deleted.
#[tokio::test]
async fn a_large_backup_is_kept_and_restored_when_the_storage_loses_its_answer() {
    both(|db| async move {
        let (_storage, address) = Storage::start().await;
        let (url, asked) = losing_answers(address).await;
        let mut shop = Shop::new(db, &POSTGRES).await;
        shop.store = shop.add_s3(&url).await;
        shop.write("first");
        let fill = r#"psql -XqU "$1" -d "$3" -v ON_ERROR_STOP=1 -c "
            CREATE TABLE large AS SELECT n, md5(random()::text) AS t
            FROM generate_series(1, 600000) n""#;
        shop.client(fill, "").unwrap();
        let sum = r#"psql -XAtU "$1" -d "$3" -c "
            SELECT count(*), md5(string_agg(t, '' ORDER BY n)) FROM large""#;
        let before = shop.client(sum, "").unwrap();

        let made = shop.backup().await;
        assert_eq!(made.state, BackupState::Done);
        assert!(made.size_bytes.unwrap() > 10 * 1024 * 1024, "{:?}", made.size_bytes);
        assert!(asked.load(Ordering::SeqCst) > 0, "no answer was lost");

        shop.write("second");
        shop.client(r#"psql -XqU "$1" -d "$3" -c "DELETE FROM large WHERE n > 5""#, "").unwrap();
        assert_eq!(shop.restore(&made.id).await, None);
        shop.holds("first");
        assert_eq!(shop.client(sum, "").unwrap(), before);
    })
    .await;
}

/// Storage may put a large file together for half an hour after the last byte, and the database has
/// nothing to do meanwhile.
#[tokio::test]
async fn a_backup_waits_longer_for_storage_that_has_everything() {
    both(|db| async move {
        podnest_integrations::network::allow_this_machine();
        let shop = Shop::new(db, &POSTGRES).await;
        shop.write("first");
        let backups = shop.backups().still_at_most(Duration::from_secs(3));
        let stop = CancellationToken::new();
        for (seconds, works) in [(7, true), (50, false)] {
            let server = MockServer::start().await;
            let slow = ResponseTemplate::new(200).set_delay(Duration::from_secs(seconds));
            Mock::given(method("PUT")).respond_with(slow).mount(&server).await;
            Mock::given(method("DELETE"))
                .respond_with(ResponseTemplate::new(204))
                .mount(&server)
                .await;
            let store = shop.add_s3(&server.uri()).await;
            let id = shop.run(CreateBackup::new(&shop.service, &store)).await.id;
            let made = timeout(Duration::from_secs(40), backups.make(&id, &stop)).await.unwrap();
            if works {
                made.unwrap();
                continue;
            }
            let error = made.unwrap_err().public_message();
            assert!(error.contains("The place for backups may be too slow"), "{error}");
        }
    })
    .await;
}
