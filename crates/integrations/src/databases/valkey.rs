//! Valkey, from its official image: <https://hub.docker.com/r/valkey/valkey>
//!
//! It grew out of Redis and works the same way, so `redis.rs` does the work.

use super::{DatabaseEngine, redis::Flavor};
use crate::{Label, Provider};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "valkey",
        name: "Valkey",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(VALKEY)),
    }
}

const VALKEY: Flavor = Flavor {
    image: "valkey/valkey",
    versions: &["9", "8.1", "8.0", "7.2"],
    user: "valkey",
    server: "valkey-server",
    checker: "valkey-check-rdb",
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::databases::{DbSpec, redis::tests, sample};

    #[test]
    fn valkey_works() {
        tests::works(&VALKEY, &sample("9"));
    }

    #[test]
    fn small_valkey_works() {
        tests::works(&VALKEY, &DbSpec { memory_mb: 64, ..sample("8.1-alpine") });
    }

    #[test]
    fn valkey_explains_a_failure() {
        tests::explains_a_failure(&VALKEY, &sample("9"));
    }

    #[test]
    fn valkey_answers_with_tls_and_without() {
        tests::answers_with_tls_and_without(&VALKEY, &sample("9"));
    }
}
