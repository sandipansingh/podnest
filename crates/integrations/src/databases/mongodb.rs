//! MongoDB, from its official image: <https://hub.docker.com/_/mongo>
//!
//! It runs as one server, and only as a replica set of one if somebody asks for it, because a program
//! needs that for transactions and change streams. A dump reads one collection after another, so writes
//! made while it runs may be in one collection and not yet in another.
//!
//! The commands run as root, and the image's home folder is the data folder, which belongs to the
//! user `mongodb`. So every `mongosh` gets `HOME=/root`, to write nothing there as root.

use std::collections::BTreeMap;

use podnest_core::{ContainerCommand, ContainerSpec, Error, Mount, Result, Secret};
use serde_json::{Map, Value};
use url::Url;

use super::{DatabaseEngine, DbSpec, Options, Rules};
use crate::{Label, Provider, http::set_login};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "mongodb",
        name: "MongoDB",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(MongoDb)),
    }
}

struct MongoDb;

/// Makes the server a replica set. MongoDB only changes the name of one through a repair by hand, so
/// there is only this name.
const SET_OPTION: &str = "replication.replSetName";
const SET: &str = "podnest";
/// How many MB the log of a replica set may take. By default that is 5 percent of the disk.
const LOG_OPTION: &str = "replication.oplogSizeMB";
const LOG: u32 = 1024;

fn is_set(options: &Options) -> bool {
    options.contains_key(SET_OPTION)
}

/// Runs as root before the image's own start, which then changes to the user `mongodb`.
///
/// It makes the user itself, because the image would put the password in the arguments of a program.
///
/// It switches off the telemetry of `mongosh`, which the image and these commands use. The files of
/// the certificate are not in the volume, so they are never copied with the data, and their folder
/// stays with root. MongoDB does not start with TLS unless it is given a chain to trust. It only uses
/// that to check certificates of clients, which apps do not send, so it gets its own chain.
///
/// The members of a replica set sign in to each other with a key. There is only one member, so the key
/// is new at every start. Somebody has to set the replica set up once, which needs the finished server.
/// Its only member is `127.0.0.1`, because that also works without a network and under another name.
///
/// MongoDB 8 uses a part of Linux that changed in 6.19. There it refuses to start, and its first
/// versions crash and can damage data: <https://www.mongodb.com/docs/v8.0/administration/production-notes/>
/// With `rseq=1` it leaves that part alone, which costs some speed:
/// <https://github.com/docker-library/mongo/discussions/748>. Linux is asked at every start, because
/// it can be a newer one after the server was restarted.
const START: &str = r#"
set -e
printf 'mongosh:\n  enableTelemetry: false\n' > /etc/mongosh.conf
cat > /docker-entrypoint-initdb.d/podnest.js <<'JS'
db.getSiblingDB('admin').createUser({
    user: process.env.PODNEST_USERNAME,
    pwd: process.env.PODNEST_PASSWORD,
    roles: [{ role: 'root', db: 'admin' }],
});
JS
if [ -n "$PODNEST_TLS_KEY" ]; then
    folder=/etc/podnest-tls
    mkdir -p "$folder"
    (
        umask 077
        printf '%s\n' "$PODNEST_TLS_CERT" "$PODNEST_TLS_KEY" > "$folder/server.pem"
        printf '%s\n' "$PODNEST_TLS_CERT" > "$folder/chain.pem"
    )
    chown mongodb "$folder/server.pem" "$folder/chain.pem"
    unset PODNEST_TLS_CERT PODNEST_TLS_KEY
    set -- --tlsMode allowTLS --tlsCertificateKeyFile "$folder/server.pem" \
        --tlsCAFile "$folder/chain.pem" --tlsAllowConnectionsWithoutCertificates
fi
if [ -n "$PODNEST_OPTIONS" ]; then
    printf '%s\n' "$PODNEST_OPTIONS" > /etc/podnest-mongod.conf
    unset PODNEST_OPTIONS
    set -- --config /etc/podnest-mongod.conf "$@"
fi
if [ -n "$PODNEST_REPLICA_SET" ]; then
    (umask 077; head -c 700 /dev/urandom | base64 -w 0 > /etc/podnest-mongod.key)
    chown mongodb /etc/podnest-mongod.key
    set -- --keyFile /etc/podnest-mongod.key "$@"
    (
        for _ in $(seq 120); do
            HOME=/root mongosh --quiet --norc --host 127.0.0.2 admin --eval '
                if (db.hello().setName) quit(0);
                db.auth(process.env.PODNEST_USERNAME, process.env.PODNEST_PASSWORD);
                rs.initiate({
                    _id: process.env.PODNEST_REPLICA_SET,
                    members: [{ _id: 0, host: "127.0.0.1:27017" }],
                });' > /dev/null 2>&1 && break
            sleep 2
        done
    ) &
fi
linux=$(uname -r)
rest=${linux#*.}
if [ "$((${linux%%.*} * 1000 + ${rest%%[!0-9]*}))" -ge 6019 ]; then
    export GLIBC_TUNABLES=glibc.pthread.rseq=1
fi
exec docker-entrypoint.sh mongod --auth "$@"
"#;

/// The configuration file of MongoDB is YAML, and JSON is YAML too. `a.b` is `b` in `a`, but the
/// names of parameters have no parts.
fn config(options: &Options) -> Result<String> {
    let mut all = Map::new();
    for (name, value) in options {
        let parts: Vec<&str> = match name.strip_prefix("setParameter.") {
            Some(parameter) => vec!["setParameter", parameter],
            None => name.split('.').collect(),
        };
        let (last, folders) = parts.split_last().unwrap_or((&"", &[]));
        let mut place = &mut all;
        for folder in folders {
            place = place
                .entry(*folder)
                .or_insert_with(|| Map::new().into())
                .as_object_mut()
                .ok_or_else(|| Error::invalid("options", format!("{name} does not fit here.")))?;
        }
        // Numbers, `true` and `false` are not text.
        let value = serde_json::from_str(value)
            .ok()
            .filter(|value: &Value| value.is_number() || value.is_boolean())
            .unwrap_or_else(|| value.as_str().into());
        if place.insert((*last).to_owned(), value).is_some() {
            return Err(Error::invalid("options", format!("{name} does not fit here.")));
        }
    }
    Ok(Value::from(all).to_string())
}

/// While the image sets itself up, it already answers on `127.0.0.1`. The finished server answers on
/// every address, also in a container without a network, so this asks another one of its own.
const READY: &str = r#"HOME=/root exec mongosh --quiet --norc --host 127.0.0.2 \
    --eval 'db.adminCommand({ ping: 1 })'"#;

/// A replica set also has to choose its only member first. Until then nobody can write.
const READY_SET: &str = r#"HOME=/root exec mongosh --quiet --norc --host 127.0.0.2 \
    --eval 'if (!db.hello().isWritablePrimary) quit(1)'"#;

/// Loads the copy into a spare database first, so a damaged copy changes nothing. Then it loads it
/// again in place of the old data.
const RESTORE: &str = r#"
set -e
user=$1 database=$2 spare=podnest_restore
copy=$(mktemp)
trap 'rm -f "$copy"' EXIT
cat > "$copy"
drop() {
    HOME=/root WHO=$user NAME=$1 mongosh --quiet --norc admin \
        --eval 'db.auth(process.env.WHO, process.env.PODNEST_PASSWORD)' \
        --eval 'db.getSiblingDB(process.env.NAME).dropDatabase()' > /dev/null
}
load() {
    mongorestore --config=/dev/fd/3 --username="$user" \
        --authenticationDatabase=admin --archive="$copy" --gzip --stopOnError \
        --nsFrom='$any$.$collection$' --nsTo="$1.\$collection\$" 3<<END
$PODNEST_CONFIG
END
}
drop "$spare"
if ! load "$spare"; then
    drop "$spare"
    exit 1
fi
drop "$spare"
drop "$database"
load "$database"
"#;

/// The archive can come from a database with another name. Podnest's own databases are left out, which
/// a copy of a whole server holds too.
const IMPORT: &str = r#"
set -e
user=$1 database=$2
copy=$(mktemp)
log=$(mktemp)
trap 'rm -f "$copy" "$log"' EXIT
cat > "$copy"
fail() { printf '%s\n' "$1" >&2; exit 1; }
if [ "$(od -An -tx1 -N4 "$copy" | tr -d ' ')" != 6de29981 ]; then
    fail 'This is not an archive of MongoDB. Make one with "mongodump --archive --gzip --db <name>".'
fi
ask() {
    HOME=/root WHO=$user NAME=$1 mongosh --quiet --norc admin \
        --eval 'db.auth(process.env.WHO, process.env.PODNEST_PASSWORD).ok ? undefined : quit(1)' \
        --eval "$2"
}
load() {
    mongorestore --config=/dev/fd/3 --username="$user" --authenticationDatabase=admin \
        --archive="$copy" --stopOnError \
        --nsExclude='admin.*' --nsExclude='config.*' --nsExclude='local.*' "$@" 3<<END 2> "$log" ||
$PODNEST_CONFIG
END
        fail "$(grep -iE 'fail|error' "$log" | tail -n 3)"
}
load
names=$(ask '' 'db.adminCommand({ listDatabases: 1, nameOnly: true }).databases
    .map(({ name }) => name).filter((name) => !["admin", "config", "local"].includes(name)).join("\n")')
if [ -z "$names" ]; then fail 'There are no collections in this file.'; fi
if [ "$(printf '%s\n' "$names" | wc -l)" != 1 ]; then
    fail "The file holds several databases: $(printf '%s' "$names" | tr '\n' ' '). Export only the one \
that you want, with --db."
fi
if [ "$names" != "$database" ]; then
    ask "$names" 'db.getSiblingDB(process.env.NAME).dropDatabase()' > /dev/null
    load --nsFrom="$names.\$collection\$" --nsTo="$database.\$collection\$"
fi
"#;

const SET_PASSWORD: &str = r#"HOME=/root WHO=$1 exec mongosh --quiet --norc admin \
    --eval 'db.auth(process.env.WHO, process.env.PODNEST_PASSWORD)' \
    --eval 'db.changeUserPassword(process.env.WHO, process.env.PODNEST_NEW_PASSWORD)'"#;

const LEFT_OUT: &str = r#"HOME=/root WHO=$1 DATABASE=$2 exec mongosh --quiet --norc admin \
    --eval 'db.auth(process.env.WHO, process.env.PODNEST_PASSWORD).ok || quit(1)' --eval '
const usual = ["admin", "config", "local", process.env.DATABASE];
for (const { name } of db.adminCommand({ listDatabases: 1, nameOnly: true }).databases) {
    if (!usual.includes(name)) print("the database " + name);
}
for (const { user, db: place } of db.system.users.find().toArray()) {
    if (place !== "admin" || user !== process.env.WHO) print("the user " + place + "." + user);
}
if (db.system.roles.countDocuments() > 0) print("roles");
'"#;

/// The arguments are the user, the database, and where the copy goes.
const READ_ALL: &str = r#"
user=$1 database=$2
shift 2
exec mongodump --config=/dev/fd/3 --username="$user" --authenticationDatabase=admin \
    --db="$database" "$@" 3<<END
$PODNEST_CONFIG
END
"#;

/// `mongosh` gets the password as it is, and the other programs get it as a configuration file.
fn script(script: &str, db: &DbSpec, args: &[&str]) -> ContainerCommand {
    let all = ["sh", "-c", script, "podnest", &db.username, &db.database];
    // A string in JSON is one in YAML too.
    let config = format!("password: {}", serde_json::json!(db.password.expose()));
    ContainerCommand::new(all.iter().chain(args).copied())
        .env("PODNEST_PASSWORD", db.password.clone())
        .env("PODNEST_CONFIG", config)
}

impl DatabaseEngine for MongoDb {
    fn versions(&self) -> &'static [&'static str] {
        &["8.0", "8.3", "7.0"]
    }

    fn port(&self) -> u16 {
        27017
    }

    fn supports_tls(&self) -> bool {
        true
    }

    fn rules(&self) -> Option<Rules> {
        Some(Rules {
            kept: &[
                "net",
                "net.port",
                "net.bindip*",
                "net.unixdomainsocket*",
                "net.tls*",
                "net.ssl*",
                "security*",
                "storage",
                "storage.dbpath",
                "systemlog*",
                "processmanagement*",
                "replication*",
                "sharding*",
                "setparameter",
                "setparameter.authenticationmechanisms",
                "setparameter.enablelocalhostauthbypass",
            ],
            takes_short_names: false,
            whole: &["replication.replsetname", "replication.oplogsizemb"],
            fronts: &[],
        })
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        let mut env = BTreeMap::from([
            ("PODNEST_USERNAME".into(), Secret::from(&*db.username)),
            ("PODNEST_PASSWORD".into(), db.password.clone()),
        ]);
        if let Some(tls) = &db.tls {
            env.insert("PODNEST_TLS_CERT".into(), Secret::from(&*tls.cert));
            env.insert("PODNEST_TLS_KEY".into(), tls.key.clone());
        }
        let mut options = db.options.clone();
        if let Some(name) = options.get(SET_OPTION) {
            if name != SET {
                let message = format!("{SET_OPTION} can only be {SET}.");
                return Err(Error::invalid("options", message));
            }
            env.insert("PODNEST_REPLICA_SET".into(), Secret::from(SET));
            options.entry(LOG_OPTION.into()).or_insert_with(|| LOG.to_string());
        }
        if !options.is_empty() {
            env.insert("PODNEST_OPTIONS".into(), Secret::from(config(&options)?));
        }
        Ok(ContainerSpec {
            name: db.name.clone(),
            image: format!("mongo:{}", db.version),
            env,
            command: Some(["sh", "-c", START, "start"].map(String::from).into()),
            environment_id: db.environment_id.clone(),
            mounts: vec![Mount {
                source: db.volume.clone(),
                target: "/data/db".into(),
                read_only: false,
            }],
            memory_mb: db.memory_mb,
            cpu_milli: db.cpu_milli,
            restart: true,
            ..Default::default()
        })
    }

    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        ContainerCommand::new(["sh", "-c", if is_set(&db.options) { READY_SET } else { READY }])
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        script(READ_ALL, db, &["--archive", "--gzip"])
    }

    fn dump_ending(&self) -> &'static str {
        "archive.gz"
    }

    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        script(RESTORE, db, &[])
    }

    fn import(&self, db: &DbSpec) -> ContainerCommand {
        script(IMPORT, db, &[])
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        script(READ_ALL, db, &["--archive=/dev/null"])
    }

    fn left_out(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(script(LEFT_OUT, db, &[]))
    }

    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        script(SET_PASSWORD, db, &[]).env("PODNEST_NEW_PASSWORD", new.clone())
    }

    fn url(&self, db: &DbSpec) -> Secret {
        let mut url = Url::parse("mongodb://localhost").expect("this address is right");
        url.set_host(Some(&db.name)).expect("a container's name is a host name");
        url.set_port(Some(self.port())).expect("this address can have a port");
        set_login(&mut url, &db.username, &db.password).expect("this address can have a password");
        url.set_path(&db.database);
        // The user is kept in `admin`, not in the app's database.
        url.set_query(Some("authSource=admin"));
        if is_set(&db.options) {
            // Without the second one, a program asks the set for its members and gets `127.0.0.1`.
            url.query_pairs_mut()
                .append_pair("replicaSet", SET)
                .append_pair("directConnection", "true");
        }
        Secret::from(String::from(url))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        process::{Command, Output},
        thread::sleep,
        time::Duration,
    };

    use super::*;
    use crate::databases::{Tls, sample};

    #[test]
    fn the_address_keeps_odd_characters() {
        assert_eq!(
            MongoDb.url(&sample("8.0")).expose(),
            "mongodb://shop:p%2541s%27s%22%24w%2F%40%3A%23%3F@shop-db:27017/shop?authSource=admin"
        );
    }

    #[test]
    fn the_data_is_kept_in_the_volume() {
        let spec = MongoDb.container(&sample("8.0")).unwrap();
        assert_eq!(spec.image, "mongo:8.0");
        assert_eq!(spec.mounts[0].source, "vol_1");
        assert_eq!(spec.mounts[0].target, "/data/db");
        assert!(!spec.env.keys().any(|name| name.contains("TLS")));
        // With these, the image shows the password in the arguments of `jq`.
        assert!(!spec.env.keys().any(|name| name.starts_with("MONGO_INITDB")));
    }

    /// See `START`. Only its words for the program change with Linux, so no such Linux is needed.
    #[test]
    fn it_runs_on_a_linux_that_mongodb_does_not_fit() {
        for (linux, wanted) in [
            ("6.8.0-90-generic", "0"),
            ("6.18.44", "0"),
            ("6.19.0", "1"),
            ("6.19-rc1", "1"),
            ("7.0.0-14-generic", "1"),
            ("7.1.3", "1"),
            ("10.2", "1"),
        ] {
            let fake = "printf '#!/bin/sh\\necho %s\\n' \"$1\" > /usr/local/bin/uname
                printf '#!/bin/sh\\necho \"$GLIBC_TUNABLES\"\\n' > /usr/local/bin/docker-entrypoint.sh
                chmod +x /usr/local/bin/uname
                exec sh -c \"$2\"";
            let image = "mongo:8.0";
            let found = docker(&["run", "--rm", image, "sh", "-c", fake, "fake", linux, START]);
            assert_eq!(found, format!("glibc.pthread.rseq={wanted}"), "{linux}");
        }
    }

    fn docker(args: &[&str]) -> String {
        let out = Command::new("docker").args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// A real MongoDB, removed at the end with its data.
    struct Container {
        id: String,
        volume: String,
    }

    impl Container {
        fn start(db: &DbSpec) -> Self {
            // A volume and not a `tmpfs`, so the data is still there after a restart.
            let volume = docker(&["volume", "create"]);
            Self::start_on(db, volume)
        }

        /// The same data with other settings.
        fn replace(&mut self, db: &DbSpec) {
            docker(&["stop", "-t", "20", &self.id]);
            docker(&["rm", &self.id]);
            let new = Self::start_on(db, self.volume.clone());
            self.id.clone_from(&new.id);
            std::mem::forget(new);
        }

        fn start_on(db: &DbSpec, volume: String) -> Self {
            let spec = MongoDb.container(db).unwrap();
            let mount = format!("{volume}:{}", spec.mounts[0].target);
            let mut command = Command::new("docker");
            // As in Podnest. At its first start, MongoDB runs twice, and sometimes the second one
            // finds the port still taken by the first and ends.
            assert!(spec.restart);
            command.args(["run", "-d", "--restart", "unless-stopped", "-v", &mount]);
            for (name, value) in &spec.env {
                command.arg("-e").arg(format!("{name}={}", value.expose()));
            }
            let out =
                command.arg(&spec.image).args(spec.command.iter().flatten()).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let id = String::from_utf8(out.stdout).unwrap().trim().to_owned();
            let container = Self { id, volume };
            container.wait(db);
            container
        }

        fn wait(&self, db: &DbSpec) {
            // GitHub's machines start many databases at once, and one took more than a minute.
            for _ in 0..360 {
                if self.run(&MongoDb.ready(db), b"").status.success() {
                    return;
                }
                sleep(Duration::from_millis(500));
            }
            let state = docker(&["inspect", "-f", "{{json .State}}", &self.id]);
            let logs =
                Command::new("docker").args(["logs", "-n", "40", &self.id]).output().unwrap();
            let asked = self.run(&MongoDb.ready(db), b"");
            panic!(
                "MongoDB did not start: {state}\n{}{}\nIts answer: {}",
                String::from_utf8_lossy(&logs.stdout),
                String::from_utf8_lossy(&logs.stderr),
                String::from_utf8_lossy(&asked.stderr),
            );
        }

        fn run(&self, command: &ContainerCommand, input: &[u8]) -> Output {
            crate::databases::exec(&self.id, command, input)
        }

        fn ok(&self, command: &ContainerCommand, input: &[u8]) -> Vec<u8> {
            let out = self.run(command, input);
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        }

        fn shell(&self, script: &str) -> String {
            let out = self.ok(&ContainerCommand::new(["sh", "-c", script]), b"");
            String::from_utf8(out).unwrap().trim().to_owned()
        }

        /// Asks over the network with the app's address, as an app does.
        fn query(&self, db: &DbSpec, flags: &[&str], js: &str) -> Result<String, String> {
            // The name `shop-db` only exists in Podnest's networks, so the address gets the
            // container's own name in its place.
            let script = r#"url=$(printf '%s' "$1" | sed "s/@shop-db:/@$(hostname):/"); shift
                HOME=/root exec mongosh --quiet --norc "$url" "$@""#;
            let out = Command::new("docker")
                .args(["exec", &self.id, "sh", "-c", script, "query", MongoDb.url(db).expose()])
                .args(flags)
                .args(["--eval", js])
                .output()
                .unwrap();
            let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
            if out.status.success() { Ok(text(&out.stdout)) } else { Err(text(&out.stderr)) }
        }
    }

    impl Drop for Container {
        fn drop(&mut self) {
            Command::new("docker").args(["rm", "-f", "-v", &self.id]).output().ok();
            Command::new("docker").args(["volume", "rm", "-f", &self.volume]).output().ok();
        }
    }

    #[test]
    fn mongodb_reads_files_from_elsewhere() {
        let there = DbSpec { database: "old-shop".into(), ..sample("8.0") };
        let from = Container::start(&there);
        let make = "db.orders.insertMany([{ n: 1 }, { n: 2 }]); db.orders.createIndex({ n: 1 })";
        from.query(&there, &[], make).unwrap();
        let dump = |only: &str| {
            let script = format!(
                "exec mongodump --quiet --config=/dev/fd/3 --username=\"$1\" \
                 --authenticationDatabase=admin --archive {only} 3<<END\n$PODNEST_CONFIG\nEND\n"
            );
            from.ok(&super::script(&script, &there, &[]), b"")
        };
        let here = sample("8.0");
        let load = |file: &[u8]| {
            let container = Container::start(&here);
            let out = container.run(&MongoDb.import(&here), file);
            (container, out)
        };
        let one = dump("--db=old-shop");
        for file in [&one, &dump("")] {
            let (container, out) = load(file);
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let count = "print(db.orders.countDocuments(), db.orders.getIndexes().length)";
            assert_eq!(container.query(&here, &[], count).unwrap(), "2 2");
        }
        from.query(&there, &[], "db.getSiblingDB('second').a.insertOne({})").unwrap();
        for (file, reason) in [
            (&one[..one.len() / 2], "EOF"),
            (&dump("")[..], "several databases: old-shop second"),
            (b"", "not an archive"),
        ] {
            let (_container, out) = load(file);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && error.contains(reason), "{reason}: {error}");
        }
    }

    /// The engines have no web address to stand in for, so this runs a real one.
    #[test]
    fn mongodb_works() {
        for version in MongoDb.versions() {
            works(version);
        }
    }

    fn works(version: &str) {
        let db = DbSpec { username: "sh-op".into(), database: "my-shop".into(), ..sample(version) };
        let container = Container::start(&db);
        let query = |js: &str| container.query(&db, &[], js).unwrap();
        let orders = "db.orders.countDocuments()";

        query(
            "db.orders.insertMany([{ n: 1 }, { n: 2 }]);
             db.orders.createIndex({ n: 1 }, { unique: true });
             db.createView('big', 'orders', [{ $match: { n: { $gt: 1 } } }])",
        );
        let copy = container.ok(&MongoDb.dump(&db), b"");
        query("db.orders.insertOne({ n: 3 }); db.newer.insertOne({})");

        // The data stays when the database restarts.
        docker(&["restart", "-t", "10", &container.id]);
        container.wait(&db);
        assert_eq!(query(orders), "3");

        // A damaged copy changes nothing.
        for damaged in [&copy[..copy.len() / 2], &copy[..copy.len() - 4], b"not a copy"] {
            assert!(!container.run(&MongoDb.restore(&db), damaged).status.success());
            assert_eq!(query(orders), "3");
        }

        // A good one brings back exactly what it holds, also right after a failed one.
        container.ok(&MongoDb.restore(&db), &copy);
        assert_eq!(query(orders), "2");
        assert_eq!(query("db.big.countDocuments()"), "1");
        assert_eq!(query("db.getCollectionNames().includes('newer')"), "false");
        assert_eq!(query("db.orders.getIndexes().some(i => i.unique === true)"), "true");
        assert_eq!(
            query("db.adminCommand({ listDatabases: 1 }).databases.map(d => d.name).join()"),
            "admin,config,local,my-shop"
        );
        container.ok(&MongoDb.check(&db), b"");

        let new = "-n'e\"w\\ $1";
        container.ok(&MongoDb.set_password(&db, &Secret::from(new)), b"");
        assert!(container.query(&db, &[], orders).is_err());
        let changed = DbSpec { password: Secret::from(new), ..db.clone() };
        assert_eq!(container.query(&changed, &[], orders).unwrap(), "2");

        // Nothing that ran as root wrote into the database's own folder, and nothing reports home.
        assert_eq!(container.shell("find /data/db -user root"), "");
        assert_eq!(
            container.shell(
                "HOME=/root mongosh --nodb --quiet --eval 'config.get(\"enableTelemetry\")'"
            ),
            "false"
        );
    }

    /// Both collections change, or none.
    const TRANSACTION: &str = "const s = db.getMongo().startSession();
        const shop = s.getDatabase('my-shop');
        s.withTransaction(() => { shop.a.insertOne({}); shop.b.insertOne({}); });
        try {
            s.withTransaction(() => { shop.a.insertOne({}); throw new Error('no'); });
        } catch {}
        print(db.a.countDocuments(), db.b.countDocuments())";

    #[test]
    fn a_replica_set_has_transactions() {
        for version in MongoDb.versions() {
            let options = [(SET_OPTION.to_owned(), SET.to_owned())].into();
            let db = DbSpec { database: "my-shop".into(), options, ..sample(version) };
            let container = Container::start(&db);
            let query = |js: &str| container.query(&db, &[], js).unwrap();
            assert_eq!(query(TRANSACTION), "1 1", "{version}");
            let watch = "const c = db.a.watch(); db.a.insertOne({ seen: 1 });
                let found; while (!(found = c.tryNext())) {} print(found.fullDocument.seen)";
            assert_eq!(query(watch), "1");
            let size = "db.getSiblingDB('local').oplog.rs.stats().maxSize / 1048576";
            assert_eq!(query(size), LOG.to_string());
            let copy = container.ok(&MongoDb.dump(&db), b"");

            docker(&["restart", "-t", "10", &container.id]);
            container.wait(&db);
            assert_eq!(query(TRANSACTION), "3 2");
            container.ok(&MongoDb.restore(&db), &copy);
            assert_eq!(query(TRANSACTION), "3 2");
            let left_out = container.ok(&MongoDb.left_out(&db).unwrap(), b"");
            assert_eq!(String::from_utf8(left_out).unwrap(), "");

            let new = Secret::from("another-password");
            container.ok(&MongoDb.set_password(&db, &new), b"");
            let changed = DbSpec { password: new, ..db.clone() };
            assert_eq!(container.query(&changed, &[], TRANSACTION).unwrap(), "4 3");
            let key = "stat -c '%U %a' /etc/podnest-mongod.key";
            assert_eq!(container.shell(key), "mongodb 600");
        }
    }

    #[test]
    fn a_database_becomes_a_replica_set_and_back() {
        let alone = DbSpec { database: "my-shop".into(), ..sample("8.0") };
        let options = [(SET_OPTION.to_owned(), SET.to_owned())].into();
        let set = DbSpec { options, ..alone.clone() };
        let mut container = Container::start(&alone);
        container.query(&alone, &[], "db.a.insertOne({}); db.b.insertOne({})").unwrap();
        assert!(container.query(&alone, &[], TRANSACTION).is_err());
        container.replace(&set);
        assert_eq!(container.query(&set, &[], TRANSACTION).unwrap(), "2 2");
        container.replace(&alone);
        let count = "print(db.a.countDocuments(), db.b.countDocuments())";
        assert_eq!(container.query(&alone, &[], count).unwrap(), "2 2");
        container.replace(&set);
        assert_eq!(container.query(&set, &[], TRANSACTION).unwrap(), "3 3");

        let other = DbSpec { options: [(SET_OPTION.into(), "rs0".into())].into(), ..alone };
        assert!(MongoDb.container(&other).is_err());
    }

    #[test]
    fn mongodb_explains_a_failure() {
        let db = sample("8.0");
        let container = Container::start(&db);
        let wrong = DbSpec { password: Secret::from("not-the-password"), ..db };
        for command in [MongoDb.dump(&wrong), MongoDb.check(&wrong)] {
            let out = container.run(&command, b"");
            assert!(!out.status.success());
            let text = String::from_utf8_lossy(&out.stderr);
            assert!(text.contains("auth"), "{text}");
            assert!(!text.contains(wrong.password.expose()));
        }
    }

    /// A certificate signed by a root that only this test knows, without that root.
    fn certificate(image: &str) -> Tls {
        let text = docker(&[
            "run",
            "--rm",
            "--entrypoint",
            "sh",
            image,
            "-c",
            "cd /tmp && new='openssl req -x509 -newkey rsa:2048 -nodes -days 1' && \
             $new -subj /CN=root -keyout root.key -out root.pem 2>/dev/null && \
             $new -subj /CN=shop-db -CA root.pem -CAkey root.key \
             -addext basicConstraints=CA:FALSE -keyout key -out cert 2>/dev/null && cat cert key",
        ]);
        let (cert, key) = text.split_at(text.rfind("-----BEGIN").unwrap());
        Tls { cert: cert.trim().into(), key: Secret::from(key) }
    }

    #[test]
    fn mongodb_answers_with_tls_and_without() {
        let tls = certificate("mongo:8.0");
        let options = [(SET_OPTION.to_owned(), SET.to_owned())].into();
        let db = DbSpec { tls: Some(tls), ..sample("8.0") };
        // Also as a replica set, which has a key of its own.
        let set = DbSpec { options, ..db.clone() };
        let container = Container::start(&set);
        for flags in [&["--tls", "--tlsAllowInvalidCertificates"][..], &[]] {
            assert!(container.query(&set, flags, TRANSACTION).is_ok());
        }
        drop(container);
        let container = Container::start(&db);
        let secure = ["--tls", "--tlsAllowInvalidCertificates"];
        let ping = "db.adminCommand({ ping: 1 }).ok";

        for _ in 0..2 {
            assert_eq!(container.query(&db, &secure, ping).unwrap(), "1");
            assert_eq!(container.query(&db, &[], ping).unwrap(), "1");
            // The start script runs again.
            docker(&["restart", "-t", "10", &container.id]);
            container.wait(&db);
        }

        // Only the database's user can read the key, and the database does not keep it around.
        assert_eq!(container.shell("stat -c '%U %a' /etc/podnest-tls/server.pem"), "mongodb 600");
        assert_eq!(container.shell("stat -c '%U %a' /etc/podnest-tls"), "root 755");
        assert_eq!(
            container.shell("gosu mongodb grep -c PODNEST_TLS /proc/1/environ || true"),
            "0"
        );
    }
}
