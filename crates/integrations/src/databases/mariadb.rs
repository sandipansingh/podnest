//! MariaDB, from its official image: <https://hub.docker.com/_/mariadb>
//!
//! It is run the same way as MySQL, so the work is done in `mysql.rs`.

use super::{DatabaseEngine, mysql::Server};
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
    dump: "mariadb-dump",
    set_password: ["SET PASSWORD = PASSWORD('", "')"],
    // Older versions would otherwise store text as latin1, which cannot hold most of the world's.
    options: &["--character-set-server=utf8mb4"],
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::databases::mysql::tests::{
        answers_with_tls_and_without, does_not_wait_forever_for_a_locked_table, explains_a_failure,
        reads_files_from_elsewhere, works,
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
