//! Dragonfly, from its official image: <https://www.dragonflydb.io/docs>
//!
//! Apps talk to it like Redis, but it saves its data differently: a full copy once a minute and at
//! every stop, so a crash can lose the last minute. It has no TLS here, because it cannot take
//! plain connections and TLS ones at the same time.

use std::collections::BTreeMap;

use podnest_core::{ContainerCommand, ContainerSpec, Error, Result, Secret};

use super::{
    DatabaseEngine, DbSpec, Rules,
    redis::{self, signed_in},
};
use crate::{Label, Provider};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "dragonfly",
        name: "Dragonfly",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(Dragonfly)),
    }
}

struct Dragonfly;

/// Dragonfly does not start with less than this for each of its threads.
const MB_PER_THREAD: u64 = 256;
/// The least limit whose four fifths are enough for one thread.
const LEAST_MEMORY_MB: u64 = 320;

/// Defines `whole FILE`, which works if the copy in the file can be loaded. The quick checker of the
/// image does not know all of Dragonfly's kinds of data, so whatever it refuses is loaded into a
/// second Dragonfly that nothing can reach. That one needs room for the data while it runs.
const WHOLE: &str = r#"
whole() {
    redis-check-rdb "$1" > /dev/null 2>&1 && return 0
    try=$(mktemp -d)
    cp "$1" "$try/dump.rdb"
    dragonfly --logtostderr --version_check=false --proactor_threads=1 --maxmemory="${memory}mb" \
        --port=0 --unixsocket="$try/socket" --dir="$try" --dbfilename=dump > "$try/log" 2>&1 &
    pid=$!
    result=
    while [ -z "$result" ]; do
        if grep -q 'Load finished' "$try/log"; then
            result=0
        elif grep -q 'Failed to load snapshot' "$try/log" || ! kill -0 "$pid" 2> /dev/null; then
            result=1
        else
            sleep 0.2
        fi
    done
    kill -9 "$pid" 2> /dev/null
    [ "$result" = 0 ] || grep -i 'load' "$try/log" | tail -n 5 >&2
    rm -rf "$try"
    return "$result"
}
"#;

/// Defines `copy NAME`, which saves all data to `/data/NAME.rdb`.
const COPY: &str = r#"
copy() {
    reply=$(redis-cli save rdb "$1")
    if [ "$reply" != OK ]; then
        echo "$reply" >&2
        return 1
    fi
}
"#;

const DUMP: &str = r#"
set -e
name=podnest-copy-$$
trap 'rm -f "/data/$name.rdb"' EXIT
copy "$name"
cat "/data/$name.rdb"
"#;

const CHECK: &str = r#"
set -e
name=podnest-copy-$$
trap 'rm -f "/data/$name.rdb"' EXIT
copy "$name"
whole "/data/$name.rdb"
"#;

/// After `redis::READY`: Dragonfly says how many keys it has while it still loads them, but lets
/// nobody read one.
const READABLE: &str = r#"
case "$(redis-cli -h 127.0.0.1 exists podnest 2>/dev/null)" in
    0 | 1) ;;
    *) exit 1 ;;
esac
"#;

/// As in `redis.rs`: the start script puts the copy in place, after the server stopped without
/// saving over it.
const RESTORE: &str = r#"
set -e
cat > /data/podnest-restore.tmp
if ! whole /data/podnest-restore.tmp; then
    rm -f /data/podnest-restore.tmp
    exit 1
fi
mv /data/podnest-restore.tmp /data/podnest-restore.rdb
(sleep 1; redis-cli shutdown nosave) < /dev/null > /dev/null 2>&1 &
"#;

/// What Dragonfly may fill with data. The rest is for the program itself.
fn max_memory_mb(db: &DbSpec) -> u64 {
    db.memory_mb * 4 / 5
}

/// Runs `body` as the database's user, never as root, because it writes into the volume.
fn as_its_user(body: &str, db: &DbSpec) -> ContainerCommand {
    let inner = format!("memory=$1\n{WHOLE}{COPY}{body}");
    let outer = r#"exec setpriv --reuid=dfly --regid=dfly --clear-groups sh -c "$1" podnest "$2""#;
    // The second Dragonfly of `whole` needs at least one thread's share.
    let memory = max_memory_mb(db).max(MB_PER_THREAD).to_string();
    signed_in(outer, db, &[&inner, &memory])
}

impl DatabaseEngine for Dragonfly {
    fn versions(&self) -> &'static [&'static str] {
        &["v2.2.1", "v1.40.0"]
    }

    fn port(&self) -> u16 {
        redis::PORT
    }

    fn supports_tls(&self) -> bool {
        false
    }

    fn rules(&self) -> Option<Rules> {
        Some(Rules {
            kept: &[
                "port",
                "bind",
                "admin_*",
                "memcached_port",
                "unixsocket*",
                "tls*",
                "requirepass",
                "aclfile",
                "dir",
                "dbfilename",
                "df_snapshot_format",
                "tiered_*",
                "spill_file_prefix",
                "flagfile",
                "fromenv",
                "tryfromenv",
                "undefok",
                "help*",
                "version",
                "version_check",
                "log_dir",
                "logtostderr",
                "replicaof",
                "cluster_*",
            ],
            takes_short_names: false,
            whole: &[],
            // `--noport` is `--port=false`.
            fronts: &["no"],
        })
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        if db.tls.is_some() {
            let message = "Dragonfly cannot take connections with TLS and plain ones together.";
            return Err(Error::invalid("tls", message));
        }
        if db.memory_mb < LEAST_MEMORY_MB {
            let message = format!("Dragonfly needs at least {LEAST_MEMORY_MB} MB of memory.");
            return Err(Error::invalid("memory_mb", message));
        }
        let memory = max_memory_mb(db);
        // One thread for each core it may use, and two if there is no limit.
        let cores = db.cpu_milli.map_or(2, |milli| milli.div_ceil(1000));
        let threads = (memory / MB_PER_THREAD).min(cores).max(1);
        let users = redis::users(db).replace("user ", "USER ").replace(" on ", " ON ");
        let files = BTreeMap::from([("PODNEST_FILE_CONFIG".into(), Secret::from(users))]);
        let mut command: Vec<String> = [
            "entrypoint.sh",
            "dragonfly",
            "--logtostderr",
            // It would ask its maker's server for new versions.
            "--version_check=false",
            "--aclfile=/etc/podnest/database.conf",
            "--dir=/data",
            "--dbfilename=dump",
            "--df_snapshot_format=false",
            "--snapshot_cron=* * * * *",
            &format!("--maxmemory={memory}mb"),
            &format!("--proactor_threads={threads}"),
        ]
        .map(String::from)
        .into();
        // The last one counts.
        command.extend(db.options.iter().map(|(name, value)| format!("--{name}={value}")));
        let image = format!("docker.dragonflydb.io/dragonflydb/dragonfly:{}", db.version);
        Ok(redis::container(db, image, "dfly", "dump.rdb", command, files))
    }

    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        signed_in(&[redis::READY, READABLE].concat(), db, &[])
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        as_its_user(DUMP, db)
    }

    fn dump_ending(&self) -> &'static str {
        "rdb"
    }

    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        as_its_user(RESTORE, db)
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        as_its_user(CHECK, db)
    }

    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        redis::set_password(db, new)
    }

    fn url(&self, db: &DbSpec) -> Secret {
        redis::url(db)
    }
}

#[cfg(test)]
mod tests {
    // Run these before every change here: `scripts/test.sh -p podnest-integrations dragonfly -- --ignored`
    use super::*;
    use crate::databases::{
        Tls,
        redis::tests::{self, Container},
        sample,
    };

    #[test]
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    fn dragonfly_works() {
        tests::works(&Dragonfly, &sample("v2.2.1"));
    }

    #[test]
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    fn older_dragonfly_works() {
        tests::works(&Dragonfly, &sample("v1.40.0"));
    }

    #[test]
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    fn dragonfly_explains_a_failure() {
        tests::explains_a_failure(&Dragonfly, &sample("v2.2.1"));
    }

    /// Data that the image's quick checker cannot read is checked by Dragonfly itself.
    #[test]
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    fn its_own_kinds_of_data_are_restored() {
        let db = sample("v2.2.1");
        let password = db.password.expose();
        let container = Container::start(&Dragonfly, &db);
        let ask = |words: &[&str]| container.ask(password, words);
        ask(&["hsetex", "cart", "3600", "item", "book"]);
        ask(&["debug", "populate", "5000", "key", "50"]);

        let copy = container.ok(&Dragonfly.dump(&db), b"");
        container.ok(&Dragonfly.check(&db), b"");
        ask(&["flushall"]);
        let damaged = container.run(&Dragonfly.restore(&db), tests::damaged(&copy));
        assert!(!damaged.status.success());
        assert_eq!(ask(&["dbsize"]), "0");

        container.ok(&Dragonfly.restore(&db), &copy);
        container.wait(&db);
        assert_eq!(ask(&["dbsize"]), "5001");
        assert_eq!(ask(&["hget", "cart", "item"]), "book");
    }

    #[test]
    #[ignore = "needs docker.dragonflydb.io, which Podnest's older cloud machines block"]
    fn it_is_not_ready_while_it_loads() {
        let db = DbSpec { memory_mb: 1500, ..sample("v2.2.1") };
        let password = db.password.expose();
        let container = Container::start(&Dragonfly, &db);
        container.ask(password, &["set", "k", "kept"]);
        // It needs a second or more to load these.
        assert_eq!(container.ask(password, &["debug", "populate", "2000000", "key", "100"]), "OK");
        tests::docker(&["restart", "-t", "60", &container.name]);
        container.wait(&db);
        assert_eq!(container.ask(password, &["get", "k"]), "kept");
        assert_eq!(container.ask(password, &["dbsize"]), "2000001");
    }

    #[test]
    fn what_it_cannot_do_is_refused() {
        let tls = Some(Tls { cert: "CERT".into(), key: "KEY".into() });
        let error = Dragonfly.container(&DbSpec { tls, ..sample("v2.2.1") }).unwrap_err();
        assert!(error.public_message().contains("TLS"), "{error}");
        let small = DbSpec { memory_mb: 319, ..sample("v2.2.1") };
        let error = Dragonfly.container(&small).unwrap_err();
        assert!(error.public_message().contains("320 MB"), "{error}");
    }
}
