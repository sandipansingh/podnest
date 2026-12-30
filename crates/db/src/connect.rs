use std::{fs::File, ops::Deref, path::Path, time::Duration};

use podnest_core::{Error, OrInternal, Result};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DatabaseTransaction, DbBackend,
    SqliteTransactionMode, TransactionOptions, TransactionTrait,
};

use crate::migrations;

/// Any number does, as long as every Podnest program uses the same one.
const WRITE_LOCK: i64 = 0x706f_646e_6573;

/// Podnest's own database: one SQLite file, or PostgreSQL. Cloning it is cheap.
#[derive(Clone, Debug)]
pub struct Db {
    read: DatabaseConnection,
    write: DatabaseConnection,
    usage: DatabaseConnection,
}

impl Db {
    /// Opens the database and brings its tables up to date. Several programs may do this at once.
    ///
    /// The address is `sqlite://<file>` or `postgres://…`.
    pub async fn connect(url: &str) -> Result<Db> {
        let db = if let Some(file) = url.strip_prefix("sqlite://") {
            let file = file.split_once('?').map_or(file, |(file, _)| file);
            Self::open_sqlite(file).await?
        } else if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            Self::open_postgres(url).await?
        } else {
            return Err(Error::invalid(
                "PODNEST_DATABASE_URL",
                "The database address must start with sqlite:// or postgres://.",
            ));
        };
        Ok(db)
    }

    async fn open_sqlite(file: &str) -> Result<Db> {
        if let Some(folder) = Path::new(file).parent() {
            std::fs::create_dir_all(folder)?;
        }
        let _alone = one_at_a_time(format!("{file}-start")).await?;
        // Writers take turns inside the program, so they only wait for the other program's lock.
        let write = Database::connect(sqlite(file, 1, "FULL", false)).await?;
        let usage_file = match file.strip_suffix(".db") {
            Some(name) => format!("{name}-usage.db"),
            None => format!("{file}-usage"),
        };
        // Losing the last seconds of usage numbers in a power cut is accepted, so this one is
        // allowed to be faster.
        let usage = Database::connect(sqlite(&usage_file, 2, "NORMAL", false)).await?;

        migrations::run(begin(&write).await?, &[migrations::MAIN]).await?.commit().await?;
        migrations::run(begin(&usage).await?, &[migrations::USAGE]).await?.commit().await?;
        // Opened last, because it can neither create the file nor switch it to WAL.
        let read = Database::connect(sqlite(file, 4, "FULL", true)).await?;
        Ok(Db { read, write, usage })
    }

    async fn open_postgres(url: &str) -> Result<Db> {
        let write = Database::connect(postgres(url, false)).await?;
        let stores = [migrations::MAIN, migrations::USAGE];
        migrations::run(begin(&write).await?, &stores).await?.commit().await?;
        let read = Database::connect(postgres(url, true)).await?;
        Ok(Db { read, usage: write.clone(), write })
    }

    /// For reading only. Both databases refuse a change made through it.
    pub fn read(&self) -> &DatabaseConnection {
        &self.read
    }

    /// Usage numbers and request logs, which are written all the time. They are kept apart, so
    /// that they never slow down a deploy or a sign-in. Save them in batches.
    pub fn usage(&self) -> &DatabaseConnection {
        &self.usage
    }

    /// Starts a change. Only one runs at a time, across all programs and on both databases, so
    /// what it reads cannot change before it commits.
    ///
    /// Keep it short: never wait for Docker, the network or a person while holding one. Starting a
    /// second one inside the first waits for itself and fails.
    pub async fn begin_write(&self) -> Result<WriteTx> {
        begin(&self.write).await
    }
}

/// A change to the database. Dropping it without `commit` undoes everything in it.
pub struct WriteTx(DatabaseTransaction);

impl WriteTx {
    pub async fn commit(self) -> Result<()> {
        Ok(self.0.commit().await?)
    }
}

impl Deref for WriteTx {
    type Target = DatabaseTransaction;

    fn deref(&self) -> &DatabaseTransaction {
        &self.0
    }
}

/// Waits until no other program is opening the database. Dropping the file lets the next one in.
///
/// Switching a new file to WAL fails at once with "database is locked" if two programs do it
/// together, because SQLite does not use its own waiting time for that step. The lock is on a file
/// next to the database, since closing the database file itself would drop SQLite's own locks.
async fn one_at_a_time(file: String) -> Result<File> {
    let lock = move || {
        let file = File::options().create(true).append(true).open(file)?;
        file.lock()?;
        std::io::Result::Ok(file)
    };
    Ok(tokio::task::spawn_blocking(lock).await.internal()??)
}

async fn begin(connection: &DatabaseConnection) -> Result<WriteTx> {
    // SQLite takes its write lock right away. Taking it at the first write instead fails with
    // "database is locked" if another program has written in between.
    let tx = connection
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    if tx.get_database_backend() == DbBackend::Postgres {
        tx.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({WRITE_LOCK})")).await?;
    }
    Ok(WriteTx(tx))
}

fn sqlite(file: &str, connections: u32, synchronous: &'static str, read: bool) -> ConnectOptions {
    let mut options = ConnectOptions::new(format!("sqlite://{file}"));
    options.max_connections(connections).sqlx_logging(false).map_sqlx_sqlite_opts(move |sqlite| {
        let sqlite = sqlite
            .create_if_missing(!read)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true)
            .pragma("synchronous", synchronous);
        if read { sqlite.pragma("query_only", "ON") } else { sqlite.pragma("journal_mode", "WAL") }
    });
    options
}

fn postgres(url: &str, read: bool) -> ConnectOptions {
    let mut options = ConnectOptions::new(url);
    options.max_connections(10).sqlx_logging(false).map_sqlx_postgres_opts(move |postgres| {
        let postgres = postgres.application_name("podnest");
        if read {
            postgres.options([("default_transaction_read_only", "on")])
        } else {
            postgres.options([("lock_timeout", "30s")])
        }
    });
    options
}
