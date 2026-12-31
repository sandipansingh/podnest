//! PostgreSQL, from its official image: <https://hub.docker.com/_/postgres>
//!
//! Inside the container, the image lets every user in without a password over the local socket. So
//! only `set_password` has a password in its command.

use std::collections::BTreeMap;

use podnest_core::{ContainerCommand, ContainerSpec, Mount, Result, Secret};
use url::Url;

use super::{DatabaseEngine, DbSpec, LOCK_LIMIT, Rules};
use crate::{Label, Provider, http::set_login};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "postgres",
        name: "PostgreSQL",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(Postgres)),
    }
}

struct Postgres;

/// Fills a new database first and swaps it in at the end, so a damaged copy changes nothing.
/// `template1` is there in every PostgreSQL, and `template0` is always empty.
const RESTORE: &str = r#"
set -e
user=$1 database=$2 new=podnest_restore
export PGOPTIONS="-c lock_timeout=${LOCK_LIMIT}s"
drop() { dropdb -U "$user" --maintenance-db=template1 --if-exists --force "$1"; }
drop "$new"
createdb -U "$user" --maintenance-db=template1 --template=template0 "$new"
if ! pg_restore -U "$user" -d "$new" --no-owner --exit-on-error; then
    drop "$new"
    exit 1
fi
drop "$database"
psql -XqU "$user" -d template1 -v ON_ERROR_STOP=1 -v new="$new" -v database="$database" <<'SQL'
ALTER DATABASE :"new" RENAME TO :"database";
SQL
"#;

const SET_PASSWORD: &str =
    r#"printf '%s' "$PODNEST_SQL" | psql -Xq -U "$1" -d template1 -v ON_ERROR_STOP=1"#;

/// `pg_dump` ignores `lock_timeout`, it has an option of its own.
const DUMP: &str =
    r#"exec pg_dump --lock-wait-timeout="${LOCK_LIMIT}s" --format=custom -U "$1" -d "$2""#;

/// Reads every row, and throws the result away.
const CHECK: &str =
    r#"exec pg_dump --lock-wait-timeout="${LOCK_LIMIT}s" -U "$1" -d "$2" > /dev/null"#;

const LEFT_OUT: &str = r#"
set -e
psql -XqAt -U "$1" -d "$2" -v ON_ERROR_STOP=1 <<'SQL'
SELECT 'the database ' || quote_ident(datname) FROM pg_database
    WHERE NOT datistemplate AND datname NOT IN ('postgres', 'podnest_restore', current_database());
SELECT 'the user ' || quote_ident(rolname) FROM pg_roles
    WHERE rolname !~ '^pg_' AND rolname <> current_user;
SELECT 'settings from ALTER DATABASE or ALTER ROLE' FROM pg_db_role_setting LIMIT 1;
SELECT 'settings from ALTER SYSTEM' FROM pg_file_settings
    WHERE sourcefile LIKE '%/postgresql.auto.conf' LIMIT 1;
SQL
[ "$2" = postgres ] || psql -XqAt -U "$1" -d postgres -v ON_ERROR_STOP=1 <<'SQL'
SELECT 'tables in the database postgres' FROM pg_class
    WHERE relkind IN ('r', 'p') AND relnamespace NOT IN (SELECT oid FROM pg_namespace
        WHERE nspname ~ '^pg_' OR nspname = 'information_schema') LIMIT 1;
SQL
"#;

/// Without what changes by itself: comments name the version, and `\restrict` holds a random word.
const STRUCTURE: &str = r#"
set -e
all=$(pg_dump --lock-wait-timeout="${LOCK_LIMIT}s" --schema-only -U "$1" -d "$2")
printf '%s\n' "$all" | sed -e '/^--/d' -e '/^\\restrict /d' -e '/^\\unrestrict /d'
"#;

/// Runs as root before the image's own start, which then changes to the user `postgres`. The files
/// are not in the volume, so they are never copied with the data. The folder stays with root: an app
/// can run programs as `postgres`, and could otherwise put a link there that root writes through.
///
/// The rules say who may connect, and the first one that fits counts. They are those of the image,
/// but without TLS they only let in apps of the same environment, which share a network with the
/// database. Docker's gateway is in that network too, and some connections from outside seem to
/// come from there.
const START_WITH_TLS: &str = r#"
set -e
folder=/etc/podnest-tls
mkdir -p "$folder"
(
    umask 077
    printf '%s\n' "$PODNEST_TLS_CERT" > "$folder/cert.pem"
    printf '%s\n' "$PODNEST_TLS_KEY" > "$folder/key.pem"
)
chown postgres "$folder/cert.pem" "$folder/key.pem"
unset PODNEST_TLS_CERT PODNEST_TLS_KEY
{
    echo 'local all all trust'
    echo 'host all all 127.0.0.1/32 trust'
    echo 'host all all ::1/128 trust'
    echo 'hostssl all all all scram-sha-256'
    # Linux writes the address as a number, with its bytes from right to left.
    while read -r _ to gateway _; do
        if [ "$to" = 00000000 ] && [ "$gateway" != 00000000 ]; then
            rest=${gateway#??} && d=${gateway%"$rest"} && gateway=$rest
            rest=${gateway#??} && c=${gateway%"$rest"} && gateway=$rest
            rest=${gateway#??} && b=${gateway%"$rest"} && a=$rest
            echo "hostnossl all all $((0x$a)).$((0x$b)).$((0x$c)).$((0x$d))/32 reject"
        fi
    done < /proc/net/route
    # The networks have no IPv6. If they get it one day, its gateway is not known here.
    echo 'hostnossl all all ::/0 reject'
    echo 'hostnossl all all samenet scram-sha-256'
} > "$folder/pg_hba.conf"
exec docker-entrypoint.sh postgres -c ssl=on \
    -c ssl_cert_file="$folder/cert.pem" -c ssl_key_file="$folder/key.pem" \
    -c hba_file="$folder/pg_hba.conf" "$@"
"#;

impl Postgres {
    fn script(script: &str, name: &str, db: &DbSpec) -> ContainerCommand {
        ContainerCommand::new(["sh", "-c", script, name, &db.username, &db.database])
            .env("LOCK_LIMIT", LOCK_LIMIT)
    }
}

/// Since version 18, the image keeps the data of each version in its own folder below this one.
fn data_folder(version: &str) -> &'static str {
    let digits = version.find(|c: char| !c.is_ascii_digit()).unwrap_or(version.len());
    match version[..digits].parse::<u32>() {
        Ok(major) if major < 18 => "/var/lib/postgresql/data",
        _ => "/var/lib/postgresql",
    }
}

impl DatabaseEngine for Postgres {
    fn versions(&self) -> &'static [&'static str] {
        &["18", "19", "17", "16", "15"]
    }

    fn port(&self) -> u16 {
        5432
    }

    fn supports_tls(&self) -> bool {
        true
    }

    fn refuses_plain(&self) -> bool {
        true
    }

    fn rules(&self) -> Option<Rules> {
        Some(Rules {
            kept: &[
                "port",
                "listen_addresses",
                "unix_socket_*",
                "data_directory",
                "config_file",
                "hba_file",
                "ident_file",
                "external_pid_file",
                "ssl",
                "ssl_cert_file",
                "ssl_key_file",
                "ssl_ca_file",
                "ssl_crl_*",
                // The usual log, which Podnest shows, would be empty.
                "logging_collector",
            ],
            takes_short_names: false,
            fronts: &[],
        })
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        let mut env = BTreeMap::from([
            ("POSTGRES_USER".into(), Secret::from(&*db.username)),
            ("POSTGRES_PASSWORD".into(), db.password.clone()),
            ("POSTGRES_DB".into(), Secret::from(&*db.database)),
        ]);
        let mut command: Vec<String> = match &db.tls {
            Some(tls) => {
                env.insert("PODNEST_TLS_CERT".into(), Secret::from(&*tls.cert));
                env.insert("PODNEST_TLS_KEY".into(), tls.key.clone());
                ["sh", "-c", START_WITH_TLS, "start"].map(String::from).into()
            }
            None if db.options.is_empty() => Vec::new(),
            None => vec!["postgres".into()],
        };
        for (name, value) in &db.options {
            command.extend(["-c".into(), format!("{name}={value}")]);
        }
        Ok(ContainerSpec {
            name: db.name.clone(),
            image: format!("postgres:{}", db.version),
            env,
            command: (!command.is_empty()).then_some(command),
            environment_id: db.environment_id.clone(),
            mounts: vec![Mount {
                source: db.volume.clone(),
                target: data_folder(&db.version).into(),
                read_only: false,
            }],
            memory_mb: db.memory_mb,
            cpu_milli: db.cpu_milli,
            restart: true,
            ..Default::default()
        })
    }

    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        // While the image sets itself up, it answers on its socket only, so this asks over TCP.
        ContainerCommand::new([
            "pg_isready",
            "-q",
            "-h",
            "127.0.0.1",
            "-U",
            &db.username,
            "-d",
            &db.database,
        ])
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        Self::script(DUMP, "dump", db)
    }

    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        Self::script(RESTORE, "restore", db)
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        Self::script(CHECK, "check", db)
    }

    fn structure(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(Self::script(STRUCTURE, "structure", db))
    }

    fn left_out(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(Self::script(LEFT_OUT, "left-out", db))
    }

    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        let sql = format!(
            "ALTER ROLE \"{}\" PASSWORD '{}'",
            db.username.replace('"', "\"\""),
            new.expose().replace('\'', "''")
        );
        Self::script(SET_PASSWORD, "password", db).env("PODNEST_SQL", sql)
    }

    fn url(&self, db: &DbSpec) -> Secret {
        let mut url = Url::parse("postgres://localhost").expect("this address is right");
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
        time::{Duration, Instant},
    };

    use super::*;
    use crate::databases::{Tls, sample, soon};

    #[test]
    fn the_data_is_kept_where_each_version_puts_it() {
        for (version, target) in [
            ("17", "/var/lib/postgresql/data"),
            ("17.5-alpine", "/var/lib/postgresql/data"),
            ("18", "/var/lib/postgresql"),
            ("19-alpine", "/var/lib/postgresql"),
        ] {
            let spec = Postgres.container(&sample(version)).unwrap();
            assert_eq!(spec.image, format!("postgres:{version}"));
            assert_eq!(spec.mounts[0].source, "vol_1");
            assert_eq!(spec.mounts[0].target, target, "{version}");
        }
    }

    #[test]
    fn the_address_keeps_odd_characters() {
        assert_eq!(
            Postgres.url(&sample("17")).expose(),
            "postgres://shop:p%2541s%27s%22%24w%2F%40%3A%23%3F@shop-db:5432/shop"
        );
    }

    /// A real PostgreSQL, removed at the end.
    struct Container(String);

    impl Container {
        fn start(db: &DbSpec) -> Self {
            let spec = Postgres.container(db).unwrap();
            let mut docker = Command::new("docker");
            docker.args(["run", "-d", "--rm", "--tmpfs", &spec.mounts[0].target]);
            for (name, value) in &spec.env {
                docker.arg("-e").arg(format!("{name}={}", value.expose()));
            }
            let out = docker.arg(&spec.image).args(spec.command.iter().flatten()).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let container = Self(String::from_utf8(out.stdout).unwrap().trim().to_owned());
            container.wait(db);
            container
        }

        fn wait(&self, db: &DbSpec) {
            for _ in 0..120 {
                if self.run(&Postgres.ready(db), b"").status.success() {
                    return;
                }
                sleep(Duration::from_millis(250));
            }
            panic!("PostgreSQL did not start");
        }

        fn run(&self, command: &ContainerCommand, input: &[u8]) -> Output {
            crate::databases::exec(&self.0, command, input)
        }

        fn ok(&self, command: &ContainerCommand, input: &[u8]) -> Vec<u8> {
            let out = self.run(command, input);
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        }

        /// Asks over the network with a password, as an app does.
        fn query(&self, db: &DbSpec, password: &str, sql: &str) -> Result<String, String> {
            let out = Command::new("docker")
                .args(["exec", "-e", &format!("PGPASSWORD={password}"), &self.0, "sh", "-c"])
                .arg(r#"psql -XAt -v ON_ERROR_STOP=1 -h "$(hostname -i)" -U "$1" -d "$2" -c "$3""#)
                .args(["query", &db.username, &db.database, sql])
                .output()
                .unwrap();
            let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
            if out.status.success() { Ok(text(&out.stdout)) } else { Err(text(&out.stderr)) }
        }
    }

    impl Drop for Container {
        fn drop(&mut self) {
            Command::new("docker").args(["rm", "-f", "-v", &self.0]).output().ok();
        }
    }

    /// The engines have no web address to stand in for, so this runs a real one.
    #[test]
    fn postgres_works() {
        let db = DbSpec {
            username: "sh-op".into(),
            database: "my-\"shop".into(),
            ..sample("17-alpine")
        };
        let password = db.password.expose();
        let container = Container::start(&db);
        let query = |sql: &str| container.query(&db, password, sql).unwrap();

        query("CREATE TABLE orders (id int); INSERT INTO orders VALUES (1), (2)");
        let copy = container.ok(&Postgres.dump(&db), b"");
        query("INSERT INTO orders VALUES (3); CREATE TABLE newer (id int)");

        // A damaged copy changes nothing.
        let damaged = container.run(&Postgres.restore(&db), &copy[..copy.len() / 2]);
        assert!(!damaged.status.success());
        assert_eq!(query("SELECT count(*) FROM orders"), "3");

        // A good one brings back exactly what it holds, also right after a failed one.
        container.ok(&Postgres.restore(&db), &copy);
        assert_eq!(query("SELECT count(*) FROM orders"), "2");
        assert_eq!(query("SELECT to_regclass('newer') IS NULL"), "t");
        container.ok(&Postgres.check(&db), b"");

        let structure = || container.ok(&Postgres.structure(&db).unwrap(), b"");
        let before = structure();
        assert!(String::from_utf8_lossy(&before).contains("CREATE TABLE public.orders"));
        query("INSERT INTO orders VALUES (4)");
        assert_eq!(structure(), before, "only the data changed");
        query("ALTER TABLE orders ADD COLUMN note text");
        assert_ne!(structure(), before);

        let new = "n'e\"w\\ $1";
        container.ok(&Postgres.set_password(&db, &Secret::from(new)), b"");
        assert!(container.query(&db, password, "SELECT 1").is_err());
        assert_eq!(container.query(&db, new, "SELECT 1").unwrap(), "1");
    }

    #[test]
    fn postgres_explains_a_failure() {
        let db = sample("17-alpine");
        let container = Container::start(&db);
        let missing = DbSpec { database: "missing".into(), ..db };
        for command in [Postgres.dump(&missing), Postgres.check(&missing)] {
            let out = container.run(&command, b"");
            assert!(!out.status.success());
            let text = String::from_utf8_lossy(&out.stderr);
            assert!(text.contains("missing"), "{text}");
            assert!(!text.contains(missing.password.expose()));
        }
    }

    #[test]
    fn postgres_does_not_wait_forever_for_a_locked_table() {
        let db = sample("17-alpine");
        let container = Container::start(&db);
        container.query(&db, db.password.expose(), "CREATE TABLE orders (id int)").unwrap();
        let copy = container.ok(&Postgres.dump(&db), b"");
        let sql = "BEGIN; LOCK TABLE orders; SELECT pg_sleep(60)";
        let app = Command::new("docker")
            .args(["exec", "-d", &container.0, "psql", "-U", &db.username, "-d", &db.database])
            .args(["-c", sql])
            .output();
        assert!(app.unwrap().status.success());
        sleep(Duration::from_secs(1));
        for command in [Postgres.dump(&db), Postgres.check(&db), Postgres.structure(&db).unwrap()] {
            let start = Instant::now();
            let out = container.run(&soon(command), b"");
            let text = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && text.contains("timeout"), "{text}");
            assert!(start.elapsed() < Duration::from_secs(20));
        }
        // This ends the app's connections, and so its locks.
        container.ok(&Postgres.restore(&db), &copy);
    }

    #[test]
    fn a_database_without_tls_starts_as_the_image_does() {
        let spec = Postgres.container(&sample("17")).unwrap();
        assert_eq!(spec.command, None);
        assert!(!spec.env.keys().any(|name| name.contains("TLS")));
    }

    /// A certificate that signs itself, only for this test.
    fn certificate(image: &str) -> Tls {
        let out = Command::new("docker")
            .args(["run", "--rm", "--entrypoint", "sh", image, "-c"])
            .arg(
                "openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=shop-db \\
                 -keyout /tmp/key -out /tmp/cert 2>/dev/null && cat /tmp/cert /tmp/key",
            )
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let text = String::from_utf8(out.stdout).unwrap();
        let (cert, key) = text.split_at(text.rfind("-----BEGIN").unwrap());
        Tls { cert: cert.into(), key: Secret::from(key) }
    }

    #[test]
    fn postgres_answers_with_tls_and_without() {
        for version in ["17-alpine", "17"] {
            let tls = certificate("postgres:17");
            let db = DbSpec { tls: Some(tls.clone()), ..sample(version) };
            let container = Container::start(&db);
            let asks = |mode: &str| {
                let sql = "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
                let out = Command::new("docker")
                    .args(["exec", "-e", &format!("PGSSLMODE={mode}"), "-e"])
                    .arg(format!("PGPASSWORD={}", db.password.expose()))
                    .args([&container.0, "sh", "-c"])
                    .arg(r#"psql -XAt -h "$(hostname -i)" -U shop -d shop -c "$1""#)
                    .args(["query", sql])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
                String::from_utf8(out.stdout).unwrap().trim().to_owned()
            };
            assert_eq!(asks("require"), "t", "{version}");
            assert_eq!(asks("disable"), "f", "{version}");

            // The start script runs again.
            Command::new("docker").args(["restart", "-t", "5", &container.0]).output().unwrap();
            container.wait(&db);
            assert_eq!(asks("require"), "t", "{version}");

            // Only the database's user can read the key, and the database does not keep it around.
            let show = |script: &str| {
                let command = ContainerCommand::new(["sh", "-c", script]);
                String::from_utf8(container.ok(&command, b"")).unwrap().trim().to_owned()
            };
            assert_eq!(show("stat -c '%U %a' /etc/podnest-tls/key.pem"), "postgres 600");
            assert_eq!(show("stat -c '%U %a' /etc/podnest-tls"), "root 755");
            assert_eq!(show("su postgres -c 'grep -c PODNEST_TLS /proc/1/environ || true'"), "0");
        }
    }
}
