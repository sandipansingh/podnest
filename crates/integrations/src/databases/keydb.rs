//! KeyDB, from its image: <https://hub.docker.com/r/eqalpha/keydb>
//!
//! It grew out of Redis and works the same way, so `redis.rs` does the work. Its image has one tag
//! for both kinds of processor, `latest`, which has been version 6.3.4 since 2023.

use super::{DatabaseEngine, redis::Flavor};
use crate::{Label, Provider};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "keydb",
        name: "KeyDB",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(KEYDB)),
    }
}

const KEYDB: Flavor = Flavor {
    image: "eqalpha/keydb",
    versions: &["latest"],
    user: "keydb",
    server: "keydb-server",
    checker: "keydb-check-rdb",
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::databases::{redis::tests, sample};

    #[test]
    fn keydb_works() {
        tests::works(&KEYDB, &sample("latest"));
    }

    #[test]
    fn keydb_explains_a_failure() {
        tests::explains_a_failure(&KEYDB, &sample("latest"));
    }

    #[test]
    fn keydb_answers_with_tls_and_without() {
        tests::answers_with_tls_and_without(&KEYDB, &sample("latest"));
    }
}
