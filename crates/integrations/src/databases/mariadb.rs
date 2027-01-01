//! MariaDB, from its official image: <https://hub.docker.com/_/mariadb>
//!
//! It is run the same way as MySQL, so the work is done in `mysql.rs`.

use super::{
    DatabaseEngine,
    mysql::{LARGEST, Server},
};
use crate::{Label, Provider};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "mariadb",
        name: "MariaDB",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(MARIADB)),
    }
}

const MARIADB: Server = Server {
    image: "mariadb",
    versions: &["12.3", "11.8", "11.4", "10.11"],
    prefix: "MARIADB",
    escapes_password: true,
    allow_no_root_password: "MARIADB_ALLOW_EMPTY_ROOT_PASSWORD",
    daemon: "mariadbd",
    client: "mariadb",
    // It would repeat the whole command. Clients that do not know the option go on without it.
    short_errors: "--loose-skip-print-query-on-error",
    dump: "mariadb-dump",
    set_password: ["SET PASSWORD = PASSWORD('", "')"],
    // Older versions would otherwise store text as latin1, which cannot hold most of the world's.
    options: &["--character-set-server=utf8mb4", LARGEST],
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::databases::mysql::tests::{
        answers_with_tls_and_without, brings_back_a_large_row,
        does_not_wait_forever_for_a_locked_table, explains_a_failure,
        goes_into_a_database_of_another_user, reads_files_from_elsewhere, works,
    };

    #[test]
    fn mariadb_works() {
        works(&MARIADB, "12.3");
    }

    #[test]
    fn mariadb_does_not_wait_forever_for_a_locked_table() {
        does_not_wait_forever_for_a_locked_table(&MARIADB, "12.3");
    }

    #[test]
    fn mariadb_brings_back_a_large_row() {
        for version in ["11.8", "10.11"] {
            brings_back_a_large_row(&MARIADB, version, 12, "16M");
        }
    }

    #[test]
    fn mariadb_goes_into_a_database_of_another_user() {
        goes_into_a_database_of_another_user(&MARIADB, "11.8");
    }

    #[test]
    fn mariadb_other_versions_work() {
        for version in ["11.8", "11.4", "10.11"] {
            works(&MARIADB, version);
        }
    }

    #[test]
    fn mariadb_reads_files_from_elsewhere() {
        reads_files_from_elsewhere(&MARIADB, "11.8");
    }

    #[test]
    fn mariadb_explains_a_failure() {
        explains_a_failure(&MARIADB, "12.3");
    }

    #[test]
    fn mariadb_answers_with_tls_and_without() {
        answers_with_tls_and_without(&MARIADB, "12.3", "--ssl", "--skip-ssl");
    }
}
