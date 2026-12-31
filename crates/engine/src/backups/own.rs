//! A copy of Podnest's own data: always one SQLite file, whichever database Podnest uses. Usage
//! numbers and request logs are left out.

use std::{fs, path::Path};

use podnest_core::{Error, Result};
use podnest_db::{
    Db, WriteTx,
    sea_orm::{
        ConnectionTrait, Database, DbBackend, IsolationLevel, QueryResult, Statement,
        TransactionTrait, Value,
    },
};

const FOLDER: &str = ".backup-";
/// Rows held in memory at a time.
const BATCH: usize = 200;

/// The file is already deleted when this returns, and its space is free again once it is closed.
pub async fn copy(db: &Db, data_dir: &Path) -> Result<fs::File> {
    let folder = work_folder(data_dir)?;
    let file = folder.path().join("copy.db");
    if db.read().get_database_backend() == DbBackend::Sqlite {
        let sql = "SELECT file FROM pragma_database_list WHERE name = 'main'";
        let rows = query(db.read(), sql).await?;
        let from: String = rows.first().ok_or_else(missing)?.try_get("", "file")?;
        pack(Path::new(&from), &file).await?;
    } else {
        let between = folder.path().join("between.db");
        from_postgres(db, &between).await?;
        pack(&between, &file).await?;
    }
    Ok(fs::File::open(&file)?)
}

fn missing() -> Error {
    Error::not_found("database file")
}

/// A folder that only Podnest can read. It is on the same disk as the data, so that a file can move
/// from one to the other at once.
pub fn work_folder(data_dir: &Path) -> Result<tempfile::TempDir> {
    // What a crash left behind. Never two of these run at once.
    for old in fs::read_dir(data_dir)?.flatten() {
        if old.file_name().to_string_lossy().starts_with(FOLDER) {
            fs::remove_dir_all(old.path()).ok();
        }
    }
    Ok(tempfile::Builder::new().prefix(FOLDER).tempdir_in(data_dir)?)
}

/// Writes a database into one complete file. The database may be in use meanwhile.
pub async fn pack(from: &Path, to: &Path) -> Result<()> {
    let from = Database::connect(format!("sqlite://{}", from.display())).await?;
    let to = to.display().to_string().replace('\'', "''");
    let packed = from.execute_unprepared(&format!("VACUUM INTO '{to}'")).await;
    from.close().await?;
    packed?;
    Ok(())
}

async fn from_postgres(db: &Db, file: &Path) -> Result<()> {
    // So that every table is read as it was at the same moment.
    let level = Some(IsolationLevel::RepeatableRead);
    let from = db.read().begin_with_config(level, None).await?;
    let new = Db::connect(&format!("sqlite://{}", file.display())).await?;
    let to = new.begin_write().await?;
    // Services and deploys point at each other, so no order of tables would fit.
    to.execute_unprepared("PRAGMA defer_foreign_keys = ON").await?;
    let tables = "SELECT name FROM sqlite_master WHERE type = 'table'
                  AND name NOT LIKE 'sqlite~_%' ESCAPE '~' AND name <> 'schema_versions'";
    for table in query(&*to, tables).await? {
        copy_table(&from, &to, &table.try_get::<String>("", "name")?).await?;
    }
    to.commit().await?;
    from.commit().await?;
    Ok(())
}

async fn copy_table(from: &impl ConnectionTrait, to: &WriteTx, table: &str) -> Result<()> {
    let columns = columns(from, table).await?;
    let names: Vec<_> = columns.iter().map(|(name, _)| format!("\"{name}\"")).collect();
    let names = names.join(", ");
    let mut done = 0;
    loop {
        // Every table has an `id`.
        let page =
            format!("SELECT {names} FROM \"{table}\" ORDER BY id LIMIT {BATCH} OFFSET {done}");
        let rows = query(from, &page).await?;
        if rows.is_empty() {
            return Ok(());
        }
        done += rows.len();
        for row in rows {
            let values: Vec<Value> =
                columns.iter().map(|(name, kind)| kind.read(&row, name)).collect::<Result<_>>()?;
            let places = vec!["?"; values.len()].join(", ");
            let insert = format!("INSERT INTO \"{table}\" ({names}) VALUES ({places})");
            let insert = Statement::from_sql_and_values(DbBackend::Sqlite, insert, values);
            to.execute_raw(insert).await?;
        }
    }
}

/// The only kinds of column that both databases have, see docs/data-model.md.
#[derive(Clone, Copy)]
enum Kind {
    Text,
    Number,
    YesNo,
}

impl Kind {
    fn read(self, row: &QueryResult, name: &str) -> Result<Value> {
        Ok(match self {
            Self::Text => row.try_get::<Option<String>>("", name)?.into(),
            Self::Number => row.try_get::<Option<i64>>("", name)?.into(),
            Self::YesNo => row.try_get::<Option<bool>>("", name)?.into(),
        })
    }
}

async fn columns(from: &impl ConnectionTrait, table: &str) -> Result<Vec<(String, Kind)>> {
    let sql = format!(
        "SELECT column_name::text AS name, data_type::text AS kind FROM information_schema.columns
         WHERE table_schema = current_schema() AND table_name = '{table}'"
    );
    let rows = query(from, &sql).await?;
    let column = |row: &QueryResult| {
        let name: String = row.try_get("", "name")?;
        let kind = match row.try_get::<String>("", "kind")?.as_str() {
            "text" => Kind::Text,
            "bigint" => Kind::Number,
            "boolean" => Kind::YesNo,
            other => {
                return Err(Error::conflict(format!(
                    "The column {table}.{name} has the kind {other}, which cannot be copied."
                )));
            }
        };
        Ok((name, kind))
    };
    rows.iter().map(column).collect()
}

async fn query(on: &impl ConnectionTrait, sql: &str) -> Result<Vec<QueryResult>> {
    Ok(on.query_all_raw(Statement::from_string(on.get_database_backend(), sql)).await?)
}
