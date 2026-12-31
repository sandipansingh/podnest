//! Copies Podnest's own data from SQLite into an empty PostgreSQL. The SQLite files stay as they
//! are, so going back is only a matter of using the old address again.

use podnest_actions::{Cx, areas::system::DatabaseCopied, instance_team};
use podnest_core::{Config, Error, Result};
use podnest_db::{
    Db, WriteTx,
    entities::users,
    sea_orm::{
        ConnectionTrait, DbBackend, EntityTrait, QueryResult, Statement, TransactionTrait, Value,
    },
};

/// The new address has a password in it, so it is not an argument that `ps` would show.
const NEW_URL: &str = "PODNEST_NEW_DATABASE_URL";
/// Rows held in memory at a time.
const BATCH: usize = 200;

pub async fn run(config: &Config, old: &Cx) -> Result<()> {
    if old.db.read().get_database_backend() != DbBackend::Sqlite {
        return Err(Error::conflict("Podnest already uses PostgreSQL."));
    }
    let url = std::env::var(NEW_URL).unwrap_or_default();
    if !url.starts_with("postgres://") && !url.starts_with("postgresql://") {
        return Err(Error::invalid(
            NEW_URL,
            format!("Set {NEW_URL} to the address of the new database, starting with postgres://."),
        ));
    }
    // Many people move right after the install. Without an account there is no team yet, and so no
    // records that this one could go into.
    let is_new = users::Entity::find().one(old.db.read()).await?.is_none();
    if !is_new {
        instance_team(old.db.read()).await?;
    }

    let new = Db::connect(&url).await?;
    let rows = copy(&old.db, &new).await?;
    if !is_new {
        super::change(&crate::cx(config, new)?, DatabaseCopied { rows }).await?;
    }
    println!("Copied {rows} rows to PostgreSQL. The SQLite files are still there.");
    Ok(())
}

/// Copies everything in one transaction, so a failure leaves the new database empty.
async fn copy(old: &Db, new: &Db) -> Result<u64> {
    let to = new.begin_write().await?;
    let links = drop_links(&to).await?;
    let mut rows = 0;
    // Holding the write lock of the old database keeps anything from changing during the copy.
    let main = old.begin_write().await?;
    rows += copy_tables(&*main, &to).await?;
    let usage = old.usage().begin().await?;
    rows += copy_tables(&usage, &to).await?;
    // PostgreSQL checks every row against the links while adding them back.
    for add in links {
        to.execute_unprepared(&add).await?;
    }
    to.commit().await?;
    Ok(rows)
}

/// Removes the links between tables, since services and deploys point at each other and no order
/// of copying would fit. Returns the statements that add them back.
async fn drop_links(to: &WriteTx) -> Result<Vec<String>> {
    let links = "SELECT conrelid::regclass::text AS on_table, quote_ident(conname) AS name,
                        pg_get_constraintdef(oid) AS definition
                 FROM pg_constraint
                 WHERE contype = 'f' AND connamespace = current_schema()::regnamespace";
    let mut add_back = Vec::new();
    for link in query(&**to, links).await? {
        let (table, name) = (text(&link, "on_table")?, text(&link, "name")?);
        let definition = text(&link, "definition")?;
        to.execute_unprepared(&format!("ALTER TABLE {table} DROP CONSTRAINT {name}")).await?;
        add_back.push(format!("ALTER TABLE {table} ADD CONSTRAINT {name} {definition}"));
    }
    Ok(add_back)
}

async fn copy_tables(from: &impl ConnectionTrait, to: &WriteTx) -> Result<u64> {
    let tables = "SELECT name FROM sqlite_master WHERE type = 'table'
                  AND name NOT LIKE 'sqlite~_%' ESCAPE '~' AND name <> 'schema_versions'";
    let mut rows = 0;
    for table in query(from, tables).await? {
        let table = text(&table, "name")?;
        if !query(&**to, &format!("SELECT 1 AS one FROM \"{table}\" LIMIT 1")).await?.is_empty() {
            return Err(Error::conflict(
                "The new database already has data in it. Use an empty one.",
            ));
        }
        rows += copy_table(from, to, &table).await?;
    }
    Ok(rows)
}

async fn copy_table(from: &impl ConnectionTrait, to: &WriteTx, table: &str) -> Result<u64> {
    let columns = columns(to, table).await?;
    let names: Vec<_> = columns.iter().map(|(name, _)| format!("\"{name}\"")).collect();
    let names = names.join(", ");

    let (mut copied, mut last) = (0, i64::MIN);
    loop {
        let page = format!(
            "SELECT rowid AS copy_position, {names} FROM \"{table}\"
             WHERE rowid > {last} ORDER BY rowid LIMIT {BATCH}"
        );
        let rows = query(from, &page).await?;
        let Some(newest) = rows.last() else { break };
        last = newest.try_get("", "copy_position")?;

        let mut values = Vec::with_capacity(rows.len() * columns.len());
        for row in &rows {
            for (name, kind) in &columns {
                values.push(kind.read(row, name)?);
            }
        }
        let places: Vec<_> = (0..rows.len())
            .map(|row| {
                let first = row * columns.len() + 1;
                let places: Vec<_> =
                    (first..first + columns.len()).map(|place| format!("${place}")).collect();
                format!("({})", places.join(", "))
            })
            .collect();
        let insert = format!("INSERT INTO \"{table}\" ({names}) VALUES {}", places.join(", "));
        to.execute_raw(Statement::from_sql_and_values(DbBackend::Postgres, insert, values))
            .await
            .map_err(|error| {
            Error::conflict(format!(
                "The table {table} could not be copied, so nothing was: {error}"
            ))
        })?;
        copied += rows.len() as i64;
    }
    let count = format!("SELECT count(*) AS total FROM \"{table}\"");
    for total in [query(from, &count).await?, query(&**to, &count).await?] {
        if total[0].try_get::<i64>("", "total")? != copied {
            return Err(Error::conflict(format!("Not every row of the table {table} arrived.")));
        }
    }
    Ok(copied as u64)
}

/// The only kinds of column that both databases have, see docs/data-model.md.
enum Kind {
    Text,
    Number,
    YesNo,
}

impl Kind {
    fn read(&self, row: &QueryResult, name: &str) -> Result<Value> {
        Ok(match self {
            Kind::Text => row.try_get::<Option<String>>("", name)?.into(),
            Kind::Number => row.try_get::<Option<i64>>("", name)?.into(),
            Kind::YesNo => row.try_get::<Option<bool>>("", name)?.into(),
        })
    }
}

async fn columns(to: &WriteTx, table: &str) -> Result<Vec<(String, Kind)>> {
    let columns = format!(
        "SELECT column_name::text AS name, data_type::text AS kind FROM information_schema.columns
         WHERE table_schema = current_schema() AND table_name = '{table}'"
    );
    let rows = query(&**to, &columns).await?;
    rows.iter()
        .map(|row| {
            let name = text(row, "name")?;
            let kind = match text(row, "kind")?.as_str() {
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
        })
        .collect()
}

async fn query(on: &impl ConnectionTrait, sql: &str) -> Result<Vec<QueryResult>> {
    Ok(on.query_all_raw(Statement::from_string(on.get_database_backend(), sql)).await?)
}

fn text(row: &QueryResult, name: &str) -> Result<String> {
    Ok(row.try_get("", name)?)
}
