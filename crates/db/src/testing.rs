//! Helpers for tests in every crate. Each test gets a new, empty database of each kind.

use podnest_core::new_id;
use sea_orm::{ConnectionTrait, Database};

use crate::Db;

/// Runs a test on SQLite and then on PostgreSQL. If it fails, the output names the database.
pub async fn both<F, Fut>(test: F)
where
    F: Fn(Db) -> Fut,
    Fut: Future<Output = ()>,
{
    both_urls(async |url| test(Db::connect(&url).await.expect("connect")).await).await;
}

/// Like `both`, for tests that connect by themselves, such as two programs on one database.
pub async fn both_urls(test: impl AsyncFn(String)) {
    eprintln!("database: sqlite");
    let folder = tempfile::tempdir().expect("temporary folder");
    test(format!("sqlite://{}/podnest.db", folder.path().display())).await;

    eprintln!("database: postgresql");
    let server = std::env::var("PODNEST_TEST_POSTGRES_URL").expect(
        "PODNEST_TEST_POSTGRES_URL is not set. Run the tests with `make test`, or a part of them \
         with `scripts/test.sh -p <crate>`",
    );
    let admin = Database::connect(&server).await.expect("connect to the test PostgreSQL");
    let name = new_id("test");
    admin.execute_unprepared(&format!("CREATE DATABASE {name}")).await.expect("create database");
    let (server, _) = server.rsplit_once('/').expect("a database name in the URL");
    test(format!("{server}/{name}")).await;
    // After a failure it stays, and goes away with the whole test server.
    admin.execute_unprepared(&format!("DROP DATABASE {name} WITH (FORCE)")).await.ok();
    admin.close().await.ok();
}
