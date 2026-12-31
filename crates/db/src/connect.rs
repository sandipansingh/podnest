use std::{
    fs::{File, Permissions},
    io::ErrorKind,
    ops::Deref,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use podnest_core::{Error, OrInternal, Result};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DatabaseTransaction, DbBackend,
    DbErr, SqliteTransactionMode, Statement, TransactionOptions, TransactionTrait,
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
    /// Only with SQLite.
    file: Option<String>,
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
        // A copy means that Podnest was set up here, so it must not start as if it was new.
        if !copies(file)?.is_empty() {
            look_at_used(file).await?.close().await?;
        }
        // Writers take turns inside the program, so they only wait for the other program's lock.
        let write = open_checked(file, "FULL", 1).await?;
        let usage_file = match file.strip_suffix(".db") {
            Some(name) => format!("{name}-usage.db"),
            None => format!("{file}-usage"),
        };
        // Losing the last seconds of usage numbers in a power cut is accepted, so this one is
        // allowed to be faster.
        let usage = match open_checked(&usage_file, "NORMAL", 2).await {
            // Podnest works without the old numbers. The file is kept for a person to look at.
            Err(Error::Conflict { .. }) => {
                let aside = format!("{usage_file}.damaged");
                tracing::error!("the usage numbers are damaged. They are in {aside} now");
                for part in ["-wal", "-shm", ""] {
                    let (from, to) = (format!("{usage_file}{part}"), format!("{aside}{part}"));
                    std::fs::rename(from, to).or_else(ignore_missing)?;
                }
                open_checked(&usage_file, "NORMAL", 2).await?
            }
            opened => opened?,
        };

        migrations::run(begin(&write).await?, &[migrations::MAIN]).await?.commit().await?;
        migrations::run(begin(&usage).await?, &[migrations::USAGE]).await?.commit().await?;
        // Opened last, because it can neither create the file nor switch it to WAL.
        let read = Database::connect(sqlite(file, 4, "FULL", true)).await?;
        Ok(Db { read, write, usage, file: Some(file.to_owned()) })
    }

    async fn open_postgres(url: &str) -> Result<Db> {
        let write = Database::connect(postgres(url, false)).await?;
        let stores = [migrations::MAIN, migrations::USAGE];
        migrations::run(begin(&write).await?, &stores).await?.commit().await?;
        let read = Database::connect(postgres(url, true)).await?;
        Ok(Db { read, usage: write.clone(), write, file: None })
    }

    /// Saves a whole copy of a SQLite database next to it, and removes all but the newest `keep`.
    /// Returns where it is, or nothing with PostgreSQL, which has its own tools for this.
    ///
    /// A damaged database cannot be copied, so every copy is a good one. `name` sorts by time.
    pub async fn copy(&self, name: &str, keep: usize) -> Result<Option<PathBuf>> {
        let Some(file) = &self.file else { return Ok(None) };
        let folder = copies_of(file);
        std::fs::create_dir_all(&folder)?;
        std::fs::set_permissions(&folder, Permissions::from_mode(0o700))?;
        // Written under another name first, so that half a copy is never taken for a whole one.
        let (half, whole) = (folder.join("half"), folder.join(format!("{name}.db")));
        std::fs::remove_file(&half).or_else(ignore_missing)?;
        if let Err(error) = write_copy(file, &half, &whole).await {
            // The disk may be full, so it must not stay.
            std::fs::remove_file(&half).or_else(ignore_missing)?;
            return Err(error);
        }
        File::open(&folder)?.sync_all()?;
        // Later ones than this one come from a time when the clock was wrong. They go first.
        let (mut all, now): (Vec<_>, Vec<_>) =
            copies(file)?.into_iter().partition(|copy| *copy > whole);
        all.extend(now);
        for old in &all[..all.len().saturating_sub(keep)] {
            std::fs::remove_file(old)?;
        }
        Ok(Some(whole))
    }

    /// The file of a SQLite database. Nothing with PostgreSQL.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref().map(Path::new)
    }

    /// Ends all connections.
    pub async fn close(self) -> Result<()> {
        self.read.close().await?;
        self.usage.close().await?;
        // With PostgreSQL this is the same one again, which is fine.
        Ok(self.write.close().await?)
    }

    /// The copies that `copy` made, oldest first.
    pub fn copies(&self) -> Result<Vec<PathBuf>> {
        self.file.as_deref().map_or(Ok(Vec::new()), copies)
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

async fn write_copy(file: &str, half: &Path, whole: &Path) -> Result<()> {
    // A connection of its own, so that nobody waits for it.
    let from = look_at_used(file).await?;
    let made = from
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "VACUUM INTO ?",
            [half.to_string_lossy().into_owned().into()],
        ))
        .await;
    from.close().await?;
    made?;
    File::open(half)?.sync_all()?;
    Ok(std::fs::rename(half, whole)?)
}

/// Opens a SQLite file for changes, and creates it if there is none. A damaged one is left as it
/// is: opening it like this would already move changes from its `-wal` file into it.
async fn open_checked(
    file: &str,
    synchronous: &'static str,
    connections: u32,
) -> Result<DatabaseConnection> {
    if std::fs::metadata(file).map_or(0, |file| file.len()) > 0 {
        look_at(file).await?.close().await?;
    }
    Ok(Database::connect(sqlite(file, connections, synchronous, false)).await?)
}

/// Like `look_at`, for a database that must have something in it. SQLite calls an empty one healthy.
async fn look_at_used(file: &str) -> Result<DatabaseConnection> {
    if std::fs::metadata(file).map_or(0, |file| file.len()) > 0 {
        let db = look_at(file).await?;
        let table =
            Statement::from_string(DbBackend::Sqlite, "SELECT 1 FROM sqlite_master LIMIT 1");
        if db.query_one_raw(table).await?.is_some() {
            return Ok(db);
        }
        db.close().await?;
    }
    tracing::error!("{file} is gone or has nothing in it");
    Err(damaged())
}

/// Looks through a SQLite file for damage, such as after a broken disk, and can change nothing.
async fn look_at(file: &str) -> Result<DatabaseConnection> {
    let open = async {
        let mut options = ConnectOptions::new(format!("sqlite://{file}"));
        options.max_connections(1).sqlx_logging(false).map_sqlx_sqlite_opts(|sqlite| {
            sqlite.create_if_missing(false).read_only(true).busy_timeout(Duration::from_secs(5))
        });
        let db = Database::connect(options).await?;
        let check = Statement::from_string(DbBackend::Sqlite, "PRAGMA quick_check(1)");
        let found = db.query_one_raw(check).await?;
        let found: String = found.map_or(Ok(String::new()), |row| row.try_get_by_index(0))?;
        Ok::<_, DbErr>((db, found))
    };
    match open.await {
        Ok((db, found)) if found == "ok" => Ok(db),
        Ok((_, found)) => {
            tracing::error!("{file} is damaged: {found}");
            Err(damaged())
        }
        // The two ways in which SQLite says that it cannot even read the file.
        Err(error)
            if ["malformed", "not a database"].iter().any(|t| error.to_string().contains(t)) =>
        {
            tracing::error!("{file} is damaged: {error}");
            Err(damaged())
        }
        Err(error) => Err(error.into()),
    }
}

fn damaged() -> Error {
    Error::conflict(
        "Podnest's database is damaged. Your sites keep running. To put the newest good copy back, \
         run this on the server: podnest-admin restore-database",
    )
}

fn copies_of(file: &str) -> PathBuf {
    Path::new(file).with_file_name("copies")
}

fn copies(file: &str) -> Result<Vec<PathBuf>> {
    let list = match std::fs::read_dir(copies_of(file)) {
        Ok(list) => list,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut all: Vec<PathBuf> =
        list.map(|entry| Ok(entry?.path())).collect::<std::io::Result<_>>()?;
    all.retain(|path| path.extension().is_some_and(|end| end == "db"));
    all.sort();
    Ok(all)
}

fn ignore_missing(error: std::io::Error) -> std::io::Result<()> {
    if error.kind() == ErrorKind::NotFound { Ok(()) } else { Err(error) }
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
