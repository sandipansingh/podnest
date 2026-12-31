//! ClickHouse, from its official image: <https://hub.docker.com/_/clickhouse>
//!
//! Apps reach it over HTTP, on port 8123. With TLS, HTTPS also answers on port 8443 and the native
//! protocol on port 9440.
//!
//! The image keeps its settings in folders that the database's user can write into, and root writes
//! the password at every start. So the start script copies the settings into a folder of root's, and
//! only writes there.

use std::collections::BTreeMap;

use podnest_core::{ContainerCommand, ContainerSpec, Error, Mount, Result, Secret};
use url::Url;

use super::{DatabaseEngine, DbSpec, Options, Rules};
use crate::{Label, Provider, http::set_login};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "clickhouse",
        name: "ClickHouse",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(ClickHouse)),
    }
}

struct ClickHouse;

/// Writes the only user. The hash needs no escaping, whatever the password holds. The new file
/// replaces the old one at once, so ClickHouse never reads half of it.
macro_rules! write_user {
    () => {
        r#"
write_user() {
    folder=/etc/podnest-clickhouse/users.d
    hash=$(printf '%s' "$2" | sha256sum | cut -d ' ' -f 1)
    remove='<default remove="remove"/>'
    if [ "$1" = default ]; then remove=; fi
    (
        umask 027
        cat > "$folder/user.new" <<XML
<clickhouse><users>$remove<$1 replace="replace">
    <profile>default</profile><quota>default</quota><networks><ip>::/0</ip></networks>
    <password_sha256_hex>$hash</password_sha256_hex><access_management>1</access_management>
</$1></users></clickhouse>
XML
    )
    chgrp clickhouse "$folder/user.new"
    mv "$folder/user.new" "$folder/user.xml"
}
"#
    };
}

/// Runs as root before the image's own start. It creates the database itself, because the image would
/// put the password in the arguments of a program at every start. Its own settings switch off the logs that ClickHouse
/// writes about itself all the time, which fill the disk of a small server.
const START: &str = concat!(
    "set -e\n",
    write_user!(),
    r#"
own=/etc/podnest-clickhouse
mkdir -p "$own/config.d" "$own/users.d"
cp /etc/clickhouse-server/config.xml /etc/clickhouse-server/users.xml "$own/"
cp /etc/clickhouse-server/config.d/*.xml "$own/config.d/"

# Copies for backups go through here. The server writes into "out", and only root into "in".
mkdir -p /var/lib/podnest-backup/in /var/lib/podnest-backup/out
chown clickhouse /var/lib/podnest-backup/out

tls=
if [ -n "${PODNEST_TLS_CERT:-}" ]; then
    (
        umask 077
        printf '%s\n' "$PODNEST_TLS_CERT" > "$own/cert.pem"
        printf '%s\n' "$PODNEST_TLS_KEY" > "$own/key.pem"
    )
    chown clickhouse "$own/cert.pem" "$own/key.pem"
    unset PODNEST_TLS_CERT PODNEST_TLS_KEY
    tls="<https_port>8443</https_port><tcp_port_secure>9440</tcp_port_secure>
<openSSL><server>
    <certificateFile>$own/cert.pem</certificateFile><privateKeyFile>$own/key.pem</privateKeyFile>
    <verificationMode>none</verificationMode>
</server></openSSL>"
fi
cat > "$own/config.d/podnest.xml" <<XML
<clickhouse>
    $tls
    <backups><allowed_path>/var/lib/podnest-backup/</allowed_path></backups>
    <asynchronous_metric_log remove="1"/><metric_log remove="1"/><trace_log remove="1"/>
    <text_log remove="1"/><processors_profile_log remove="1"/>
    <query_metric_log remove="1"/><latency_log remove="1"/>
</clickhouse>
XML

# ClickHouse reads the files by their names, so those of Podnest come last.
[ -z "$PODNEST_OPTIONS" ] || printf '%s\n' "$PODNEST_OPTIONS" > "$own/config.d/options.xml"
[ -z "$PODNEST_PROFILE" ] || printf '%s\n' "$PODNEST_PROFILE" > "$own/users.d/options.xml"

write_user "$CLICKHOUSE_USER" "$CLICKHOUSE_PASSWORD"
cat > /docker-entrypoint-initdb.d/podnest.sh <<'SH'
clickhouse-client --host 127.0.0.1 -q "CREATE DATABASE IF NOT EXISTS \`$PODNEST_DATABASE\`"
SH
exec /entrypoint.sh
"#
);

/// Every other command logs in with the name from `"$1"` and the password from
/// `CLICKHOUSE_PASSWORD`, and works on the database `"$2"`.
macro_rules! login {
    () => {
        r#"set -e
export CLICKHOUSE_USER="$1"
database=$2
# A person's database may be large, or have a dictionary that reads one of its tables. Neither may
# stop a restore.
sql() {
    clickhouse-client --max_table_size_to_drop=0 --max_partition_size_to_drop=0 \
        --check_table_dependencies=0 "$@"
}
"#
    };
}

/// While the image sets itself up, it listens on `127.0.0.1` only. The finished server listens
/// on every address, also in a container without a network, so this asks another one of its own.
const READY: &str =
    concat!(login!(), r#"sql --host 127.0.0.2 --database "$database" -q 'SELECT 1' > /dev/null"#);

const DUMP: &str = concat!(
    login!(),
    r#"
copy=/var/lib/podnest-backup/out/$$.zip
trap 'rm -f "$copy"' EXIT
sql -q "BACKUP DATABASE \`$database\` TO File('$copy')" > /dev/null
cat "$copy"
"#
);

const LEFT_OUT: &str = concat!(
    login!(),
    r#"
sql --param_database="$database" -q "
    SELECT 'the database ' || name FROM system.databases WHERE name NOT IN
        ('system', 'default', 'information_schema', 'INFORMATION_SCHEMA', {database:String})
    UNION ALL SELECT DISTINCT 'tables in the database default' FROM system.tables
        WHERE database = 'default' AND {database:String} != 'default'
    UNION ALL SELECT 'the user ' || name FROM system.users WHERE storage = 'local_directory'
    UNION ALL SELECT 'the role ' || name FROM system.roles WHERE storage = 'local_directory'"
"#
);

/// The tables that hold the data of views are left out. Their names change with every restore.
const STRUCTURE: &str = concat!(
    login!(),
    r#"
sql --param_database="$database" -q "SELECT create_table_query FROM system.tables
    WHERE database = {database:String} AND name NOT LIKE '.inner%' ORDER BY name"
"#
);

/// Puts the old database aside, so that the copy is restored under the database's own name: views
/// name their tables with it. If the copy is damaged, the old one comes back.
///
/// `podnest_before_restore` is only there while a restore is not finished. If one was stopped, the
/// next one first brings the old database back.
const RESTORE: &str = concat!(
    login!(),
    r#"
old=podnest_before_restore
exists() { [ "$(sql -q "EXISTS DATABASE \`$1\`")" = 1 ]; }
drop() { sql -q "DROP DATABASE IF EXISTS \`$1\` SYNC"; }
rename() { sql -q "RENAME DATABASE \`$1\` TO \`$2\`"; }
put_back() {
    drop "$database"
    rename "$old" "$database"
}

copy=/var/lib/podnest-backup/in/$$.zip
trap 'rm -f "$copy"' EXIT
cat > "$copy"

drop podnest_restored
if exists "$old"; then put_back; fi
rename "$database" "$old"
if ! sql -q "RESTORE DATABASE \`$database\` FROM File('$copy')" > /dev/null; then
    put_back
    exit 1
fi
# A new name first, so that a stop while it is removed never brings the old data back.
rename "$old" podnest_restored
drop podnest_restored
"#
);

/// Reads every row of every table that keeps data, and throws the result away.
const CHECK: &str = concat!(
    login!(),
    r#"
tables=$(sql --param_database="$database" -q "SELECT name FROM system.tables
    WHERE database = {database:String} AND (engine LIKE '%MergeTree' OR engine LIKE '%Log')
    FORMAT TSV")
sql -q "SHOW TABLES FROM \`$database\`" > /dev/null
printf '%s\n' "$tables" | while IFS= read -r table; do
    [ -z "$table" ] && continue
    sql --param_database="$database" --param_table="$table" \
        -q 'SELECT * FROM {database:Identifier}.{table:Identifier} FORMAT Null' < /dev/null
done
"#
);

/// Writes the new password, and works once ClickHouse has read it.
const SET_PASSWORD: &str = concat!(
    login!(),
    write_user!(),
    r#"
sql -q 'SELECT 1' > /dev/null
write_user "$1" "$PODNEST_NEW_PASSWORD"
for attempt in $(seq 60); do
    if CLICKHOUSE_PASSWORD="$PODNEST_NEW_PASSWORD" sql -q 'SELECT 1' > /dev/null 2>&1; then exit 0; fi
    sleep 0.5
done
echo 'ClickHouse did not read the new password.' >&2
exit 1
"#
);

/// Settings that count for each question, such as `max_memory_usage`, are in another file than those
/// of the server.
const PROFILE: &str = "profiles.default.";

/// `a.b` is the tag `b` in `a`.
fn xml(options: &Options, of_profile: bool) -> Option<String> {
    let mut all = String::new();
    for (name, value) in options.iter().filter(|(name, _)| name.starts_with(PROFILE) == of_profile)
    {
        let tags: Vec<&str> = name.split('.').collect();
        tags.iter().for_each(|tag| all.push_str(&format!("<{tag}>")));
        all.push_str(&value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
        tags.iter().rev().for_each(|tag| all.push_str(&format!("</{tag}>")));
    }
    (!all.is_empty()).then(|| format!("<clickhouse>{all}</clickhouse>"))
}

fn script(script: &str, db: &DbSpec) -> ContainerCommand {
    ContainerCommand::new(["sh", "-c", script, "clickhouse", &db.username, &db.database])
        .env("CLICKHOUSE_PASSWORD", db.password.clone())
}

impl DatabaseEngine for ClickHouse {
    fn versions(&self) -> &'static [&'static str] {
        // The releases with long-term support.
        &["26.8", "26.3", "25.8"]
    }

    fn port(&self) -> u16 {
        8123
    }

    fn tls_port(&self) -> u16 {
        8443
    }

    fn supports_tls(&self) -> bool {
        true
    }

    fn rules(&self) -> Option<Rules> {
        Some(Rules {
            kept: &[
                "http_port",
                "https_port",
                "tcp_port",
                "tcp_port_secure",
                "mysql_port",
                "postgresql_port",
                "interserver_*",
                "listen_*",
                "path",
                "tmp_path",
                "user_files_path",
                "users_config",
                "user_directories*",
                "users*",
                "include_from",
                "openssl*",
                "backups*",
                "logger*",
                "storage_configuration*",
                "merge_tree.disk",
                "merge_tree.storage_policy",
                "database_disk*",
                "named_collections_storage*",
                "profiles",
                "profiles.default",
                "remote_servers*",
                "zookeeper*",
            ],
            takes_short_names: false,
            whole: &[],
            fronts: &[],
        })
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        // The name becomes a tag in the settings file, and those start with a letter or `_`.
        let tag = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
        if !db.username.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !db.username.chars().all(tag)
        {
            let message = "A ClickHouse username starts with a letter or _.";
            return Err(Error::invalid("username", message));
        }
        let mut env = BTreeMap::from([
            ("CLICKHOUSE_USER".into(), Secret::from(&*db.username)),
            ("CLICKHOUSE_PASSWORD".into(), db.password.clone()),
            ("PODNEST_DATABASE".into(), Secret::from(&*db.database)),
            ("CLICKHOUSE_CONFIG".into(), Secret::from("/etc/podnest-clickhouse/config.xml")),
            // The start script above writes the user.
            ("CLICKHOUSE_SKIP_USER_SETUP".into(), Secret::from("1")),
            // Also creates the database if the very first start was stopped half way.
            ("CLICKHOUSE_ALWAYS_RUN_INITDB_SCRIPTS".into(), Secret::from("1")),
        ]);
        if let Some(tls) = &db.tls {
            env.insert("PODNEST_TLS_CERT".into(), Secret::from(&*tls.cert));
            env.insert("PODNEST_TLS_KEY".into(), tls.key.clone());
        }
        for (name, of_profile) in [("PODNEST_OPTIONS", false), ("PODNEST_PROFILE", true)] {
            if let Some(xml) = xml(&db.options, of_profile) {
                env.insert(name.into(), Secret::from(xml));
            }
        }
        Ok(ContainerSpec {
            name: db.name.clone(),
            image: format!("clickhouse:{}", db.version),
            env,
            command: Some(["sh", "-c", START].map(String::from).into()),
            environment_id: db.environment_id.clone(),
            mounts: vec![Mount {
                source: db.volume.clone(),
                target: "/var/lib/clickhouse".into(),
                read_only: false,
            }],
            memory_mb: db.memory_mb,
            cpu_milli: db.cpu_milli,
            restart: true,
            ..Default::default()
        })
    }

    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        script(READY, db)
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        script(DUMP, db)
    }

    fn dump_ending(&self) -> &'static str {
        "zip"
    }

    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        script(RESTORE, db)
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        script(CHECK, db)
    }

    fn structure(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(script(STRUCTURE, db))
    }

    fn left_out(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(script(LEFT_OUT, db))
    }

    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        script(SET_PASSWORD, db).env("PODNEST_NEW_PASSWORD", new.clone())
    }

    fn url(&self, db: &DbSpec) -> Secret {
        let mut url = Url::parse("http://localhost").expect("this address is right");
        url.set_host(Some(&db.name)).expect("a container's name is a host name");
        url.set_port(Some(self.port())).expect("this address can have a port");
        set_login(&mut url, &db.username, &db.password).expect("this address can have a password");
        url.path_segments_mut().expect("this address can have a path").push(&db.database);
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
            ClickHouse.url(&sample("26.8")).expose(),
            "http://shop:p%2541s%27s%22%24w%2F%40%3A%23%3F@shop-db:8123/shop"
        );
    }

    #[test]
    fn a_name_that_cannot_be_a_tag_is_refused() {
        for username in ["1shop", "-shop", "sh<op", ""] {
            let db = DbSpec { username: username.into(), ..sample("26.8") };
            assert!(ClickHouse.container(&db).is_err(), "{username:?}");
        }
    }

    #[test]
    fn the_password_is_not_in_the_start_command() {
        let db = sample("26.8");
        let spec = ClickHouse.container(&db).unwrap();
        assert!(!spec.command.unwrap().concat().contains(db.password.expose()));
        // With this, the image shows the password in the arguments of its client.
        assert!(!spec.env.contains_key("CLICKHOUSE_DB"));
        assert!(!spec.env.keys().any(|name| name.contains("TLS")));
    }

    fn docker(args: &[&str]) -> Output {
        Command::new("docker").args(args).output().unwrap()
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).trim().to_owned()
    }

    /// A real ClickHouse with its data in a volume. Both are removed at the end.
    struct Container {
        id: String,
        volume: String,
    }

    impl Container {
        fn start(db: &DbSpec) -> Self {
            let volume = text(&docker(&["volume", "create"]).stdout);
            let mut container = Self { id: String::new(), volume };
            container.create(db);
            container
        }

        /// Replaces the container and keeps the volume, as engine does after a change.
        fn create(&mut self, db: &DbSpec) {
            self.remove();
            let spec = ClickHouse.container(db).unwrap();
            let mut docker = Command::new("docker");
            docker.args(["run", "-d", "--memory", &format!("{}m", spec.memory_mb)]);
            docker.arg("-v").arg(format!("{}:{}", self.volume, spec.mounts[0].target));
            for (name, value) in &spec.env {
                docker.arg("-e").arg(format!("{name}={}", value.expose()));
            }
            let out = docker.arg(&spec.image).args(spec.command.iter().flatten()).output().unwrap();
            assert!(out.status.success(), "{}", text(&out.stderr));
            self.id = text(&out.stdout);
            self.wait(db);
        }

        fn remove(&self) {
            if !self.id.is_empty() {
                docker(&["rm", "-f", "-v", &self.id]);
            }
        }

        fn wait(&self, db: &DbSpec) {
            for _ in 0..240 {
                if self.run(&ClickHouse.ready(db), b"").status.success() {
                    return;
                }
                sleep(Duration::from_millis(500));
            }
            let logs = docker(&["logs", "--tail", "40", &self.id]);
            panic!("ClickHouse did not start: {}{}", text(&logs.stdout), text(&logs.stderr));
        }

        fn run(&self, command: &ContainerCommand, input: &[u8]) -> Output {
            crate::databases::exec(&self.id, command, input)
        }

        fn ok(&self, command: &ContainerCommand, input: &[u8]) -> Vec<u8> {
            let out = self.run(command, input);
            assert!(out.status.success(), "{}", text(&out.stderr));
            out.stdout
        }

        /// Asks over the network with a password, as an app does.
        fn query(&self, db: &DbSpec, password: &str, sql: &str) -> Result<String, String> {
            let script = r#"exec clickhouse-client --host "$(hostname)" \
                -u "$1" --database "$2" --multiquery -q "$3""#;
            let args = ["sh", "-c", script, "query", &db.username, &db.database, sql];
            let command = ContainerCommand::new(args).env("CLICKHOUSE_PASSWORD", password);
            let out = self.run(&command, b"");
            if out.status.success() { Ok(text(&out.stdout)) } else { Err(text(&out.stderr)) }
        }
    }

    impl Drop for Container {
        fn drop(&mut self) {
            self.remove();
            docker(&["volume", "rm", "-f", &self.volume]);
        }
    }

    const FILL: &str = "
        CREATE TABLE orders (id UInt32) ENGINE = MergeTree ORDER BY id;
        CREATE TABLE totals (n UInt64) ENGINE = MergeTree ORDER BY n;
        CREATE MATERIALIZED VIEW counted TO totals AS SELECT count() AS n FROM orders;
        CREATE VIEW seen AS SELECT id FROM orders;
        CREATE DICTIONARY names (id UInt64) PRIMARY KEY id
            SOURCE(CLICKHOUSE(TABLE 'orders' DB 'my-shop')) LAYOUT(FLAT()) LIFETIME(0);
        CREATE TABLE `odd ``name` (id UInt32) ENGINE = Log;
        INSERT INTO orders VALUES (1), (2)";

    /// The engines have no web address to stand in for, so this runs a real one.
    #[test]
    fn clickhouse_works() {
        for version in ClickHouse.versions() {
            works(version);
        }
    }

    fn works(version: &str) {
        let mut db =
            DbSpec { username: "sh-op".into(), database: "my-shop".into(), ..sample(version) };
        let password = db.password.clone();
        let mut container = Container::start(&db);
        container.query(&db, password.expose(), FILL).unwrap();
        let query = |container: &Container, sql: &str| {
            container.query(&db, password.expose(), sql).unwrap()
        };

        let copy = container.ok(&ClickHouse.dump(&db), b"");
        query(&container, "INSERT INTO orders VALUES (3)");
        query(&container, "CREATE TABLE newer (id UInt32) ENGINE = MergeTree ORDER BY id");

        // A damaged copy changes nothing.
        let damaged = container.run(&ClickHouse.restore(&db), &copy[..copy.len() / 2]);
        assert!(!damaged.status.success(), "{version}");
        assert_eq!(query(&container, "SELECT count() FROM orders"), "3", "{version}");

        // A good one brings back exactly what it holds, also right after a failed one.
        container.ok(&ClickHouse.restore(&db), &copy);
        assert_eq!(query(&container, "SELECT count() FROM seen"), "2", "{version}");
        assert_eq!(query(&container, "EXISTS TABLE newer"), "0", "{version}");
        // The views still follow their tables.
        query(&container, "INSERT INTO orders VALUES (4)");
        assert_eq!(query(&container, "SELECT count() FROM totals"), "2", "{version}");
        container.ok(&ClickHouse.check(&db), b"");

        let structure = || text(&container.ok(&ClickHouse.structure(&db).unwrap(), b""));
        let before = structure();
        assert!(before.contains("orders"), "{before}");
        query(&container, "INSERT INTO orders VALUES (5)");
        assert_eq!(structure(), before, "only the data changed");
        query(&container, "ALTER TABLE orders ADD COLUMN note String");
        assert_ne!(structure(), before);
        // Back to what the copy holds, also in the names of hidden tables.
        container.ok(&ClickHouse.restore(&db), &copy);
        assert_eq!(structure(), before);

        // A restore that was stopped half way is undone by the next one.
        query(
            &container,
            "RENAME DATABASE `my-shop` TO podnest_before_restore \
            SETTINGS check_table_dependencies = 0",
        );
        let server = DbSpec { database: "default".into(), ..db.clone() };
        container.query(&server, password.expose(), "CREATE DATABASE `my-shop`").unwrap();
        container.ok(&ClickHouse.restore(&db), &copy);
        assert_eq!(query(&container, "SELECT count() FROM orders"), "2", "{version}");
        let left = "SELECT count() FROM system.databases WHERE name LIKE 'podnest%'";
        assert_eq!(query(&container, left), "0", "{version}");

        // The data stays after a restart, and in a new container.
        docker(&["restart", "-t", "30", &container.id]);
        container.wait(&db);
        assert_eq!(query(&container, "SELECT count() FROM orders"), "2", "{version}");

        let new = Secret::from("n'e\"w\\ $1 <]]>&");
        container.ok(&ClickHouse.set_password(&db, &new), b"");
        assert!(container.query(&db, password.expose(), "SELECT 1").is_err(), "{version}");
        assert_eq!(container.query(&db, new.expose(), "SELECT 1").unwrap(), "1", "{version}");
        // Engine finishes an interrupted change by asking again with the new password.
        assert!(!container.run(&ClickHouse.set_password(&db, &new), b"").status.success());
        db.password = new.clone();
        container.ok(&ClickHouse.set_password(&db, &new), b"");
        container.create(&db);
        assert_eq!(container.query(&db, new.expose(), "SELECT count() FROM orders").unwrap(), "2");
    }

    #[test]
    fn clickhouse_explains_a_failure() {
        let db = sample("26.8");
        let container = Container::start(&db);
        let missing = DbSpec { database: "missing".into(), ..db };
        for command in [ClickHouse.dump(&missing), ClickHouse.check(&missing)] {
            let out = container.run(&command, b"");
            assert!(!out.status.success());
            let text = text(&out.stderr);
            assert!(text.contains("missing"), "{text}");
            assert!(!text.contains(missing.password.expose()));
        }
    }

    /// A certificate that signs itself, only for this test.
    fn certificate(image: &str) -> Tls {
        let script = "openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=shop-db \
                      -keyout /tmp/key -out /tmp/cert 2>/dev/null && cat /tmp/cert /tmp/key";
        let out = docker(&["run", "--rm", "--entrypoint", "sh", image, "-c", script]);
        assert!(out.status.success(), "{}", text(&out.stderr));
        let pem = String::from_utf8(out.stdout).unwrap();
        let (cert, key) = pem.split_at(pem.rfind("-----BEGIN").unwrap());
        Tls { cert: cert.into(), key: Secret::from(key) }
    }

    #[test]
    fn clickhouse_answers_with_tls_and_without() {
        let tls = certificate("clickhouse:26.8");
        // The user that every ClickHouse has from the start.
        let db = DbSpec { username: "default".into(), tls: Some(tls), ..sample("26.8") };
        let container = Container::start(&db);
        let secure = |command: &str| {
            let command = ContainerCommand::new(["sh", "-c", command])
                .env("CLICKHOUSE_PASSWORD", db.password.clone());
            text(&container.ok(&command, b""))
        };
        let native = "clickhouse-client --secure --accept-invalid-certificate \
                      --host \"$(hostname)\" --port 9440 -u default -q 'SELECT 1'";
        let https = "wget -qO- --no-check-certificate --header \"X-ClickHouse-User: default\" \
                     --header \"X-ClickHouse-Key: $CLICKHOUSE_PASSWORD\" \
                     \"https://$(hostname):8443/?query=SELECT%201\"";

        assert_eq!(container.query(&db, db.password.expose(), "SELECT 1").unwrap(), "1");
        assert_eq!(secure(native), "1");
        assert_eq!(secure(https), "1");

        // The start script runs again.
        docker(&["restart", "-t", "30", &container.id]);
        container.wait(&db);
        assert_eq!(secure(native), "1");

        // Only the database's user can read the key, the folder stays with root, and the database
        // does not keep the key around.
        let show = |script: &str| {
            let command = ContainerCommand::new(["sh", "-c", script]);
            text(&container.ok(&command, b""))
        };
        let own = "/etc/podnest-clickhouse";
        assert_eq!(show(&format!("stat -c '%U %a' {own}/key.pem")), "clickhouse 600");
        assert_eq!(show(&format!("stat -c '%U %a' {own} {own}/users.d")), "root 755\nroot 755");
        let kept = "clickhouse su 101:101 grep -c PODNEST_TLS /proc/1/environ || true";
        assert_eq!(show(kept), "0");
    }
}
