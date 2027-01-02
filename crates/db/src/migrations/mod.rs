//! Brings the tables up to date when Podnest starts.
//!
//! All missing steps run in one write transaction. So `web` and `engine` can start at the same
//! time, and a step that fails leaves nothing behind.
//!
//! To change the structure, add a new step at the end. Never edit one that has been released.

mod m0001_base;
mod m0025_audit_start;

use podnest_core::{Error, Result};
use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::WriteTx;

pub struct Step {
    /// Kept in the database to know that it has run. Unique across both lists.
    name: &'static str,
    sql: fn(DbBackend) -> String,
}

pub const MAIN: &[Step] = &[
    Step { name: "m0001_base", sql: m0001_base::sql },
    Step { name: "m0002_invite_scope", sql: |_| include_str!("m0002_invite_scope.sql").to_owned() },
    Step { name: "m0003_crons", sql: |_| include_str!("m0003_crons.sql").to_owned() },
    Step { name: "m0004_failed_step", sql: |_| include_str!("m0004_failed_step.sql").to_owned() },
    Step {
        name: "m0005_domain_claims",
        sql: |_| include_str!("m0005_domain_claims.sql").to_owned(),
    },
    Step { name: "m0006_sandboxes", sql: |_| include_str!("m0006_sandboxes.sql").to_owned() },
    Step {
        name: "m0007_env_from_stores",
        sql: |_| include_str!("m0007_env_from_stores.sql").to_owned(),
    },
    Step {
        name: "m0008_env_from_databases",
        sql: |_| include_str!("m0008_env_from_databases.sql").to_owned(),
    },
    Step { name: "m0009_backup_parts", sql: |_| include_str!("m0009_backup_parts.sql").to_owned() },
    Step { name: "m0010_command_runs", sql: |_| include_str!("m0010_command_runs.sql").to_owned() },
    Step { name: "m0011_build_limits", sql: |_| include_str!("m0011_build_limits.sql").to_owned() },
    Step { name: "m0012_cron_user", sql: |_| include_str!("m0012_cron_user.sql").to_owned() },
    Step {
        name: "m0013_domain_service",
        sql: |_| include_str!("m0013_domain_service.sql").to_owned(),
    },
    Step {
        name: "m0014_backup_left_out",
        sql: |_| include_str!("m0014_backup_left_out.sql").to_owned(),
    },
    Step {
        name: "m0015_cron_no_shell",
        sql: |_| include_str!("m0015_cron_no_shell.sql").to_owned(),
    },
    Step { name: "m0016_domain_off", sql: |_| include_str!("m0016_domain_off.sql").to_owned() },
    Step {
        name: "m0017_cron_own_copy",
        sql: |_| include_str!("m0017_cron_own_copy.sql").to_owned(),
    },
    Step { name: "m0018_domain_parts", sql: |_| include_str!("m0018_domain_parts.sql").to_owned() },
    Step {
        name: "m0019_team_keys",
        sql: |backend| match backend {
            DbBackend::Sqlite => include_str!("m0019_team_keys.sql").to_owned(),
            _ => "ALTER TABLE api_keys ALTER COLUMN user_id DROP NOT NULL".to_owned(),
        },
    },
    Step {
        name: "m0022_cron_run_size",
        sql: |_| include_str!("m0022_cron_run_size.sql").to_owned(),
    },
    Step { name: "m0023_expected_env", sql: |_| include_str!("m0023_expected_env.sql").to_owned() },
    Step { name: "m0020_server_via", sql: |_| include_str!("m0020_server_via.sql").to_owned() },
    Step {
        name: "m0024_backup_plain_bytes",
        sql: |_| include_str!("m0024_backup_plain_bytes.sql").to_owned(),
    },
    Step { name: "m0025_audit_start", sql: m0025_audit_start::sql },
];

/// The usage store: a second file with SQLite, and the same database with PostgreSQL.
pub const USAGE: &[Step] = &[
    Step { name: "u0001_usage", sql: |_| include_str!("u0001_usage.sql").to_owned() },
    Step { name: "u0002_visitors", sql: |_| include_str!("u0002_visitors.sql").to_owned() },
    Step { name: "u0003_usage_totals", sql: |_| include_str!("u0003_usage_totals.sql").to_owned() },
    Step { name: "u0004_usage_swap", sql: |_| include_str!("u0004_usage_swap.sql").to_owned() },
];

pub async fn run(tx: WriteTx, stores: &[&'static [Step]]) -> Result<WriteTx> {
    let backend = tx.get_database_backend();
    tx.execute_unprepared(
        "CREATE TABLE IF NOT EXISTS schema_versions (name TEXT NOT NULL PRIMARY KEY)",
    )
    .await?;
    let rows = tx
        .query_all_raw(Statement::from_string(backend, "SELECT name FROM schema_versions"))
        .await?;
    let done =
        rows.iter().map(|row| row.try_get("", "name")).collect::<Result<Vec<String>, _>>()?;

    let steps: Vec<&'static Step> = stores.iter().flat_map(|store| store.iter()).collect();
    if let Some(name) = done.iter().find(|name| steps.iter().all(|step| step.name != name.as_str()))
    {
        return Err(Error::conflict(format!(
            "This database was made by a newer version of Podnest ({name}). \
             Update Podnest, or restore the copy saved before the update."
        )));
    }
    for step in steps.into_iter().filter(|step| !done.iter().any(|name| name == step.name)) {
        tx.execute_unprepared(&(step.sql)(backend)).await?;
        tx.execute_unprepared(&format!(
            "INSERT INTO schema_versions (name) VALUES ('{}')",
            step.name
        ))
        .await?;
    }
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::both;

    /// SQLite makes the table of the API keys again. No key may get lost in that.
    #[tokio::test]
    async fn saved_api_keys_stay_when_a_key_may_belong_to_the_team() {
        both(|db| async move {
            let tx = db.begin_write().await.unwrap();
            tx.execute_unprepared(
                "INSERT INTO teams (id, name, slug) VALUES ('team_1', 'One', 'one');
                 INSERT INTO users (id, email, name) VALUES ('usr_1', 'a@b.example', 'Ada');
                 INSERT INTO api_keys (id, team_id, user_id, name, token_hash, permissions, for_ai)
                     VALUES ('key_1', 'team_1', 'usr_1', 'CI', 'hash', '[\"*\"]', TRUE);
                 DELETE FROM schema_versions WHERE name = 'm0019_team_keys'",
            )
            .await
            .unwrap();
            let tx = run(tx, &[MAIN, USAGE]).await.unwrap();
            tx.execute_unprepared(
                "INSERT INTO api_keys (id, team_id, name, token_hash, permissions)
                     VALUES ('key_2', 'team_1', 'Team', 'other', '[]')",
            )
            .await
            .unwrap();
            let backend = tx.get_database_backend();
            let all = "SELECT id, user_id, permissions, for_ai FROM api_keys ORDER BY id";
            let rows = tx.query_all_raw(Statement::from_string(backend, all)).await.unwrap();
            let whose = |at: usize| rows[at].try_get::<Option<String>>("", "user_id").unwrap();
            assert_eq!((rows.len(), whose(0), whose(1)), (2, Some("usr_1".to_owned()), None));
            assert_eq!(rows[0].try_get::<String>("", "permissions").unwrap(), "[\"*\"]");
            assert!(rows[0].try_get::<bool>("", "for_ai").unwrap());
        })
        .await;
    }
}
