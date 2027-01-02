//! MySQL, from its official image: <https://hub.docker.com/_/mysql>
//!
//! MariaDB comes from the same code base and is run the same way, so `mariadb.rs` uses what is here.
//!
//! The database's administrator, `root`, has no password, and can only sign in from inside the
//! container. Everything here works as the app's own user, whose password is in the environment
//! of the commands.

use std::collections::BTreeMap;

use podnest_core::{ContainerCommand, ContainerSpec, Mount, Result, Secret};
use url::Url;

use super::{DatabaseEngine, DbSpec, LOCK_LIMIT, Rules};
use crate::{Label, Provider, http::set_login};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "mysql",
        name: "MySQL",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(MYSQL)),
    }
}

const MYSQL: Server = Server {
    image: "mysql",
    versions: &["9.7", "8.4", "26.10"],
    prefix: "MYSQL",
    escapes_password: false,
    allow_no_root_password: "MYSQL_ALLOW_EMPTY_PASSWORD",
    daemon: "mysqld",
    client: "mysql",
    short_errors: "",
    dump: "mysqldump --no-tablespaces --set-gtid-purged=OFF",
    set_password: ["SET PASSWORD = '", "'"],
    // The binary log is only for replicas. With it on, the app's user could not create triggers or
    // functions, and it fills the disk.
    options: &["--skip-log-bin", LARGEST],
};

/// How much fits in one command, and a row of a copy is one. This is the most that there is, and takes
/// no memory until it is used. A copy has two letters for each byte of a file in a row, so with the
/// usual limits, of 64 MB and in MariaDB 16 MB, a database can hold rows that it cannot take back.
pub(super) const LARGEST: &str = "--max-allowed-packet=1G";

/// What differs between MySQL and MariaDB.
pub(super) struct Server {
    pub image: &'static str,
    pub versions: &'static [&'static str],
    /// How the names of the image's settings start.
    pub prefix: &'static str,
    /// Whether the image quotes the password itself when it makes the user. MySQL's image puts it
    /// between `'` as it is, so it has to be given the password already quoted.
    pub escapes_password: bool,
    pub allow_no_root_password: &'static str,
    /// The server program.
    pub daemon: &'static str,
    pub client: &'static str,
    /// An option of the client, so that an error is only its reason.
    pub short_errors: &'static str,
    /// The program that writes a copy, with what only this server needs.
    pub dump: &'static str,
    /// The SQL that changes one's own password, before and after the password.
    pub set_password: [&'static str; 2],
    /// What the server program is always started with.
    pub options: &'static [&'static str],
}

/// `$1` is the user and `$2` the database. The programs read the password from `MYSQL_PWD`.
const BEGIN: &str = "set -eo pipefail\n";

/// Opens every table once, so that one which an app keeps locked is an error with its reason. MariaDB's
/// dump program has no limit of its own for that. `sql` runs SQL.
fn all_open(sql: &str) -> String {
    format!(
        r#"{sql} -Nr -e "SELECT CONCAT('SELECT 1 FROM \`', REPLACE(table_name, '\`', '\`\`'), '\` LIMIT 0;')
    FROM information_schema.tables
    WHERE table_schema = DATABASE() AND table_type NOT IN ('VIEW', 'SYSTEM VIEW')" "$2" | {sql} "$2"
"#
    )
}

/// Only `root` sees everything. The image makes it without a password, for connections from inside.
/// If somebody gave it one, nobody can look, and the new version would not have that password.
const LEFT_OUT: &str = r#"
ask() { MYSQL_PWD= "$client" -u root --default-character-set=utf8mb4 -N -B -e "$1" 2> /dev/null; }
if ! ask 'SELECT 1' > /dev/null; then echo "a password of the user root"; exit 0; fi
ask "SELECT CONCAT('the database ', schema_name) FROM information_schema.schemata
    WHERE schema_name NOT IN
        ('information_schema', 'performance_schema', 'mysql', 'sys', '$2')"
ask "SELECT CONCAT('the user ', user, '@', host) FROM mysql.user
    WHERE user NOT IN ('', 'root', 'healthcheck', '$1') AND user NOT LIKE 'mysql.%'
        AND user NOT LIKE 'mariadb.%'"
[ "$client" != mysql ] || ask "SELECT 'settings from SET PERSIST'
    FROM performance_schema.persisted_variables LIMIT 1"
"#;
/// Takes out what only the server that made the file can do: its own names for the database and for
/// users, and its place among replicas. Those are on lines of their own, never beside rows.
pub(super) const WITHOUT_ITS_SERVER: &str = r#"LC_ALL=C sed -E \
    -e '/^\/\*M?!999999\\- enable the sandbox mode/d' \
    -e '/^SET @@GLOBAL.GTID_PURGED/,/;[[:space:]]*$/d' \
    -e '/^SET (@MYSQLDUMP_TEMP_LOG_BIN|@@SESSION.SQL_LOG_BIN)/d' \
    -e '/^(\/\*![0-9]+ )?(CREATE|DROP) DATABASE /d' \
    -e '/^USE [^ ]+;[[:space:]]*$/d' \
    -e '/^(CREATE|\/\*!)/ s/DEFINER ?= ?(`[^`]*`@`[^`]*`|[^ `]+@[^ `]+)//' "$file""#;
/// `longest_line` and `fits`.
const FITS: &str = include_str!("inside/mysql_fits.sh");
/// Takes out only who made the views, triggers and programs, so that they belong to who loads them: a
/// database with another user does not know that one.
const WITHOUT_OWNERS: &str = r#"LC_ALL=C sed -E \
    -e '/^(CREATE|\/\*!)/ s/DEFINER ?= ?(`[^`]*`@`[^`]*`|[^ `]+@[^ `]+)//'"#;

/// Runs as root before the image's own start, which then changes to the user `mysql`. The files
/// are not in the volume, so they are never copied with the data. The folder stays with root: an app
/// could otherwise put a link there that root writes through.
const START_WITH_TLS: &str = r#"
set -e
folder=/etc/podnest-tls
mkdir -p "$folder"
(
    umask 077
    printf '%s\n' "$PODNEST_TLS_CERT" > "$folder/cert.pem"
    printf '%s\n' "$PODNEST_TLS_KEY" > "$folder/key.pem"
)
chown mysql "$folder/cert.pem" "$folder/key.pem"
unset PODNEST_TLS_CERT PODNEST_TLS_KEY
exec docker-entrypoint.sh "$@" --ssl-cert="$folder/cert.pem" --ssl-key="$folder/key.pem"
"#;

impl Server {
    /// The password as the image needs it to make the user.
    fn first_password(&self, password: &Secret) -> Secret {
        if self.escapes_password { password.clone() } else { Secret::from(quoted(password)) }
    }

    /// A bash script that works as the app's user.
    fn script(&self, script: &str, name: &str, db: &DbSpec) -> ContainerCommand {
        let script = format!("{BEGIN}{script}");
        ContainerCommand::new(["bash", "-c", &script, name, &db.username, &db.database])
            .env("MYSQL_PWD", db.password.clone())
            .env("LOCK_LIMIT", LOCK_LIMIT)
    }

    /// The program that writes a copy of everything in the database.
    fn copy(&self) -> String {
        format!(
            "{} -u \"$1\" --single-transaction --routines --events --triggers --hex-blob \
             {LARGEST} --default-character-set=utf8mb4 \"$2\"",
            self.dump
        )
    }

    /// The same without the rows, and without what changes by itself: the next number of a table,
    /// and comments that name the version.
    fn structure_only(&self) -> String {
        format!(
            "set -e\n\
             all=$({} -u \"$1\" --single-transaction --no-data --routines --events --triggers \
             --skip-comments --default-character-set=utf8mb4 \"$2\")\n\
             printf '%s\\n' \"$all\" | sed 's/ AUTO_INCREMENT=[0-9]*//'",
            self.dump
        )
    }

    /// The program that runs SQL. `--binary-mode` stops a copy from running programs through it.
    fn sql(&self) -> String {
        format!(
            "{} -u \"$1\" --binary-mode {LARGEST} {} --default-character-set=utf8mb4 \
             --init-command=\"SET SESSION lock_wait_timeout = $LOCK_LIMIT\"",
            self.client, self.short_errors
        )
    }

    /// Lets the server take the largest rows until the script ends, which also removes `$file`. One
    /// that runs since before `LARGEST` has a lower limit, and so can one with settings of a person.
    /// Only `root` may do this. If somebody gave it a password, the limit stays as it is.
    fn take_large_rows(&self) -> String {
        format!(
            r#"limit=$({sql} -Ne 'SELECT @@global.max_allowed_packet')
set_limit() {{
    MYSQL_PWD= {client} -u root -e "SET GLOBAL max_allowed_packet = $1" 2> /dev/null || true
}}
trap 'rm -f "$file"; set_limit "$limit"' EXIT
set_limit 1073741824
"#,
            sql = self.sql(),
            client = self.client
        )
    }
}

/// For use between `'` in SQL.
fn quoted(text: &Secret) -> String {
    text.expose().replace('\\', "\\\\").replace('\'', "''")
}

impl DatabaseEngine for Server {
    fn versions(&self) -> &'static [&'static str] {
        self.versions
    }

    fn port(&self) -> u16 {
        3306
    }

    fn supports_tls(&self) -> bool {
        true
    }

    fn rules(&self) -> Option<Rules> {
        Some(Rules {
            kept: &[
                "port",
                "bind_address",
                "socket",
                "datadir",
                "basedir",
                "tmpdir",
                // Also the beginnings of their names, which the program takes too.
                "innodb_data_*",
                "innodb_undo_directory",
                "innodb_log_group_home_dir",
                "innodb_doublewrite_dir",
                "innodb_directories",
                "innodb_temp_data_file_path",
                "innodb_temp_tablespaces_dir",
                "innodb_tmpdir",
                "aria_log_dir_path",
                "rocksdb_datadir",
                "rocksdb_wal_dir",
                "binlog_directory",
                "log_bin_index",
                "log_tc",
                "relay_log",
                "relay_log_index",
                "relay_log_info_file",
                "general_log_file",
                "slow_query_log_file",
                "log_slow_query_file",
                "log_basename",
                "log_isam",
                "log_ddl_recovery",
                "master_info_file",
                "wsrep_*",
                "user",
                "chroot",
                "defaults_*",
                "no_defaults",
                "print_defaults",
                "help",
                "version",
                "initialize*",
                "bootstrap",
                "init_file",
                "skip_grant_tables",
                // Podnest's own login and the app's would end after so many days.
                "default_password_lifetime",
                "grant_tables",
                "skip_networking",
                "networking",
                "admin_*",
                "daemonize",
                "log_error",
                "pid_file",
                "plugin_*",
                "ssl_cert",
                "ssl_key",
                "ssl_ca",
                "ssl_capath",
                // Podnest reads names with the usual spelling.
                "lower_case_table_names",
                "log_bin",
            ],
            takes_short_names: true,
            whole: &["general_log", "slow_query_log", "log_slow_query", "innodb_doublewrite"],
            fronts: &["loose_", "skip_", "enable_", "disable_", "maximum_"],
        })
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        let name = |end: &str| format!("{}_{end}", self.prefix);
        let mut env = BTreeMap::from([
            (name("USER"), Secret::from(&*db.username)),
            (name("PASSWORD"), self.first_password(&db.password)),
            (name("DATABASE"), Secret::from(&*db.database)),
            (name("ROOT_HOST"), Secret::from("localhost")),
            (self.allow_no_root_password.to_owned(), Secret::from("yes")),
        ]);
        let own = db.options.iter().map(|(name, value)| format!("--{name}={value}"));
        let start: Vec<String> = [self.daemon]
            .iter()
            .chain(self.options)
            .map(|&word| word.to_owned())
            .chain(own)
            .collect();
        let command = match &db.tls {
            Some(tls) => {
                env.insert("PODNEST_TLS_CERT".into(), Secret::from(&*tls.cert));
                env.insert("PODNEST_TLS_KEY".into(), tls.key.clone());
                let mut command: Vec<String> =
                    ["sh", "-c", START_WITH_TLS, "start"].map(String::from).into();
                command.extend(start);
                Some(command)
            }
            None => (start.len() > 1).then_some(start),
        };
        Ok(ContainerSpec {
            name: db.name.clone(),
            image: format!("{}:{}", self.image, db.version),
            env,
            command,
            environment_id: db.environment_id.clone(),
            mounts: vec![Mount {
                source: db.volume.clone(),
                target: "/var/lib/mysql".into(),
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
        let script =
            format!("exec {} -h 127.0.0.1 --protocol=TCP -e 'SELECT 1' \"$2\"", self.sql());
        self.script(&script, "ready", db)
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        // Compressed, because that also adds a checksum which `restore` can test.
        self.script(&format!("{}{} | gzip", all_open(&self.sql()), self.copy()), "dump", db)
    }

    fn dump_ending(&self) -> &'static str {
        "sql.gz"
    }

    /// The whole copy is tested before anything is removed: its checksum, the line that the dump
    /// program writes last, and whether the server and its memory are large enough for its largest row.
    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        let (sql, take_large_rows) = (self.sql(), self.take_large_rows());
        let script = format!(
            r#"{FITS}
file=$(mktemp)
trap 'rm -f "$file"' EXIT
cat > "$file"
gzip -t "$file"
if [[ "$(gzip -dc "$file" | tail -n 1)" != "-- Dump completed"* ]]; then
    echo "The copy is not complete." >&2
    exit 1
fi
{take_large_rows}
longest=$(longest_line "$file")
most=$({sql} -Ne 'SELECT @@max_allowed_packet')
fits "$longest" "$most" || exit 1
{sql} -e "DROP DATABASE IF EXISTS \`$2\`; CREATE DATABASE \`$2\`"
gzip -dc "$file" | {WITHOUT_OWNERS} | {sql} "$2"
"#
        );
        self.script(&script, "restore", db)
    }

    fn import(&self, db: &DbSpec) -> ContainerCommand {
        let (sql, take_large_rows) = (self.sql(), self.take_large_rows());
        let script = format!(
            r#"file=$(mktemp)
trap 'rm -f "$file"' EXIT
cat > "$file"
fail() {{ printf '%s\n' "$1" >&2; exit 1; }}
names=$({{ LC_ALL=C grep -aoE '^USE [^ ]+;' "$file" || true; }} | sort -u | tr -d '`;' | cut -c 5-)
if [ "$(printf '%s\n' "$names" | wc -l)" != 1 ]; then
    fail "The file holds several databases: ${{names//$'\n'/, }}. Export only the one that you want."
fi
# The dump programs end with this line, unless they were told to leave comments out.
if head -n 5 "$file" | grep -qaE '^-- (MySQL|MariaDB) dump' &&
    ! tail -n 3 "$file" | grep -qa '^-- Dump completed'; then
    fail 'The file is not complete. Its end is missing.'
fi
{take_large_rows}
{WITHOUT_ITS_SERVER} | {sql} "$2"
if [ "$({sql} -Ne 'SHOW TABLES' "$2" | wc -l)" = 0 ]; then
    fail 'There are no tables in this file.'
fi
"#
        );
        self.script(&script, "import", db)
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        self.script(
            &format!("{}exec {} > /dev/null", all_open(&self.sql()), self.copy()),
            "check",
            db,
        )
    }

    fn structure(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(self.script(
            &format!("{}{}", all_open(&self.sql()), self.structure_only()),
            "structure",
            db,
        ))
    }

    fn left_out(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(self.script(&format!("client={}\n{LEFT_OUT}", self.client), "left-out", db))
    }

    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        let new = quoted(new);
        let script = format!("printf '%s' \"$PODNEST_SQL\" | {}", self.sql());
        let [before, after] = self.set_password;
        self.script(&script, "password", db).env("PODNEST_SQL", format!("{before}{new}{after};"))
    }

    fn url(&self, db: &DbSpec) -> Secret {
        // Apps and their libraries use `mysql://` for MariaDB too.
        let mut url = Url::parse("mysql://localhost").expect("this address is right");
        url.set_host(Some(&db.name)).expect("a container's name is a host name");
        url.set_port(Some(self.port())).expect("this address can have a port");
        set_login(&mut url, &db.username, &db.password).expect("this address can have a password");
        url.path_segments_mut().expect("this address can have a path").push(&db.database);
        Secret::from(String::from(url))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{
        process::{Command, Output},
        thread::sleep,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::databases::{Options, Tls, UNCHANGED, sample, soon};

    /// A real database server, removed at the end.
    struct Container<'a>(String, &'a Server);

    fn docker(args: &[&str]) -> Output {
        let out = Command::new("docker").args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        out
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).trim().to_owned()
    }

    impl<'a> Container<'a> {
        /// The data is in a volume, so it is still there after a restart.
        fn start(server: &'a Server, db: &DbSpec) -> Self {
            let spec = server.container(db).unwrap();
            let mut docker = Command::new("docker");
            docker.args(["run", "-d", "-v", &spec.mounts[0].target]);
            // The limit that Podnest would set, so a database that needs more is noticed.
            docker.arg(format!("--memory={}m", spec.memory_mb));
            for (name, value) in &spec.env {
                docker.arg("-e").arg(format!("{name}={}", value.expose()));
            }
            let out = docker.arg(&spec.image).args(spec.command.iter().flatten()).output().unwrap();
            assert!(out.status.success(), "{}", text(&out.stderr));
            let container = Self(text(&out.stdout), server);
            container.wait(db);
            container
        }

        fn wait(&self, db: &DbSpec) {
            for _ in 0..720 {
                if self.run(&self.1.ready(db), b"").status.success() {
                    return;
                }
                sleep(Duration::from_millis(250));
            }
            let logs = Command::new("docker").args(["logs", &self.0]).output().unwrap();
            panic!("it did not start:\n{}", text(&logs.stderr));
        }

        fn run(&self, command: &ContainerCommand, input: &[u8]) -> Output {
            crate::databases::exec(&self.0, command, input)
        }

        fn ok(&self, command: &ContainerCommand, input: &[u8]) -> Vec<u8> {
            let out = self.run(command, input);
            assert!(out.status.success(), "{}", text(&out.stderr));
            out.stdout
        }

        /// Asks over the network with a password, as an app does.
        fn ask(&self, db: &DbSpec, password: &str, ssl: &str, sql: &str) -> Result<String, String> {
            // Not every image has a program that tells its own address.
            let address = "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}";
            let address = text(&docker(&["inspect", "-f", address, &self.0]).stdout);
            assert!(!address.is_empty(), "the container has no address");
            let script = format!(
                r#"exec {} -N -B -h {address} --protocol=TCP --default-character-set=utf8mb4 \
                   {ssl} -u "$1" -e "$3" "$2""#,
                self.1.client
            );
            let password = format!("MYSQL_PWD={password}");
            let out = Command::new("docker")
                .args(["exec", "-e", &password, &self.0, "bash", "-c", &script])
                .args(["query", &db.username, &db.database, sql])
                .output()
                .unwrap();
            if out.status.success() { Ok(text(&out.stdout)) } else { Err(text(&out.stderr)) }
        }
    }

    impl Drop for Container<'_> {
        fn drop(&mut self) {
            Command::new("docker").args(["rm", "-f", "-v", &self.0]).output().ok();
        }
    }

    /// What the tools write on a server with other users and another database.
    pub fn reads_files_from_elsewhere(server: &Server, version: &str) {
        let there = DbSpec { database: "old_shop".into(), ..sample(version) };
        let from = Container::start(server, &there);
        // As the administrator, so that everything belongs to a user that is not there later.
        let programs = format!(
            "sql() {{ {} -u root \"$@\"; }}; dump() {{ {} -u root \"$@\"; }};",
            server.client,
            server.dump.split(' ').next().unwrap()
        );
        let sh = |script: &str| {
            from.ok(&ContainerCommand::new(["bash", "-ec", &format!("{programs}{script}")]), b"")
        };
        sh(r#"sql --default-character-set=utf8mb4 old_shop -e "
            CREATE TABLE orders (id int PRIMARY KEY, note varchar(80), raw blob);
            INSERT INTO orders VALUES (1, 'USE other;\nDEFINER=\`a\`@\`b\` 🚀', x'00ff27'), (2, 'b', NULL);
            CREATE VIEW ids AS SELECT id FROM orders;
            CREATE TRIGGER marks BEFORE INSERT ON orders FOR EACH ROW SET NEW.note = 'new';
            CREATE FUNCTION two() RETURNS int DETERMINISTIC RETURN 2;
            CREATE DATABASE second; CREATE TABLE second.a (id int)""#);

        let here = sample(version);
        let load = |file: &[u8]| {
            let container = Container::start(server, &here);
            let out = container.run(&server.import(&here), file);
            (container, out)
        };
        let all = "--routines --events --default-character-set=utf8mb4";
        for dump in [
            format!("dump {all} old_shop"),
            format!(
                "dump {all} --hex-blob --skip-comments --add-drop-database --databases old_shop"
            ),
        ] {
            let (container, out) = load(&sh(&dump));
            assert!(out.status.success(), "{version}, {dump}: {}", text(&out.stderr));
            let copy = container.ok(&server.dump(&here), b"");
            let real = Container::start(server, &here);
            real.ok(&server.restore(&here), &copy);
            let query = |sql: &str| real.ask(&here, here.password.expose(), "", sql).unwrap();
            assert_eq!(query("SELECT count(*) FROM ids"), "2", "{dump}");
            assert_eq!(
                query("SELECT note, hex(raw) FROM orders WHERE id = 1"),
                "USE other;\\nDEFINER=`a`@`b` 🚀\t00FF27"
            );
            query("INSERT INTO orders (id) VALUES (4)");
            assert_eq!(query("SELECT concat(note, two()) FROM orders WHERE id = 4"), "new2");
        }

        let plain = sh(&format!("dump {all} old_shop"));
        for (file, reason) in [
            (&plain[..plain.len() / 2], "not complete"),
            (&sh("dump --databases old_shop second")[..], "several databases: old_shop, second"),
            (b"CREATE TABLE a (id int); INSERT INTO missing VALUES (1);", "missing"),
            (b"", "no tables"),
            (b"\x89PNG\r\n\x1a\n\0\0", "error in your SQL syntax"),
        ] {
            let (_container, out) = load(file);
            let error = text(&out.stderr);
            assert!(!out.status.success(), "{reason}");
            assert!(error.contains(reason), "{reason}: {error}");
            assert!(!error.contains(here.password.expose()));
            assert!(!error.contains("INSERT"), "only the reason: {error}");
        }
    }

    #[test]
    fn mysql_reads_files_from_elsewhere() {
        reads_files_from_elsewhere(&MYSQL, "8.4");
    }

    /// Start, connect, restart, dump, restore and a new password.
    pub fn works(server: &Server, version: &str) {
        // A name that breaks SQL which is not quoted.
        let db =
            DbSpec { username: "sh-op".into(), database: "my-shop_1".into(), ..sample(version) };
        let password = db.password.expose();
        let container = Container::start(server, &db);
        let query = |sql: &str| container.ask(&db, password, "", sql).unwrap();

        // What apps make: also views, triggers, functions and binary values.
        query(
            "CREATE TABLE orders (id int PRIMARY KEY, note varchar(40), raw blob); \
             INSERT INTO orders VALUES (1, 'héllo 🚀', x'00ff27'), (2, 'b', NULL); \
             CREATE VIEW ids AS SELECT id FROM orders; \
             CREATE TRIGGER marks BEFORE INSERT ON orders FOR EACH ROW SET NEW.note = 'new'; \
             CREATE FUNCTION two() RETURNS int DETERMINISTIC RETURN 2",
        );

        docker(&["restart", "-t", "60", &container.0]);
        container.wait(&db);
        assert_eq!(query("SELECT count(*) FROM orders"), "2", "lost by a restart");

        let copy = container.ok(&server.dump(&db), b"");
        query("INSERT INTO orders (id) VALUES (3); CREATE TABLE newer (id int)");

        // A damaged copy changes nothing.
        let mut flipped = copy.clone();
        flipped[copy.len() / 2] ^= 1;
        let plain =
            container.ok(&ContainerCommand::new(["bash", "-c", "echo 'SELECT 1;' | gzip"]), b"");
        for damaged in [&copy[..copy.len() / 2], &flipped, &plain, b""] {
            assert!(!container.run(&server.restore(&db), damaged).status.success());
            assert_eq!(query("SELECT count(*) FROM orders"), "3");
        }

        // A good one brings back exactly what it holds, also right after a failed one.
        container.ok(&server.restore(&db), &copy);
        assert_eq!(query("SELECT count(*) FROM ids"), "2");
        assert_eq!(query("SELECT note, hex(raw) FROM orders WHERE id = 1"), "héllo 🚀\t00FF27");
        assert_eq!(query("SHOW TABLES LIKE 'newer'"), "");
        assert_eq!(query("SELECT two()"), "2");
        query("INSERT INTO orders (id) VALUES (4)");
        assert_eq!(query("SELECT note FROM orders WHERE id = 4"), "new");
        container.ok(&server.check(&db), b"");

        query("CREATE TABLE numbered (id int AUTO_INCREMENT PRIMARY KEY)");
        let structure = || container.ok(&server.structure(&db).unwrap(), b"");
        let before = structure();
        assert!(text(&before).contains("CREATE TABLE `orders`"), "{}", text(&before));
        query("INSERT INTO numbered VALUES (), (), ()");
        assert_eq!(text(&structure()), text(&before), "only the data changed");
        query("ALTER TABLE orders ADD COLUMN extra int");
        assert_ne!(structure(), before);

        // The administrator has no password, so it must not be reachable from other containers.
        assert!(
            container
                .ask(&DbSpec { username: "root".into(), ..db.clone() }, "", "", "SELECT 1")
                .is_err()
        );

        let new = "n'e\"w\\ $1;`";
        container.ok(&server.set_password(&db, &Secret::from(new)), b"");
        assert!(container.ask(&db, password, "", "SELECT 1").is_err());
        assert_eq!(container.ask(&db, new, "", "SELECT 1").unwrap(), "1");
        let changed = DbSpec { password: Secret::from(new), ..db.clone() };
        docker(&["restart", "-t", "60", &container.0]);
        container.wait(&changed);
    }

    pub fn explains_a_failure(server: &Server, version: &str) {
        let db = sample(version);
        let container = Container::start(server, &db);
        let missing = DbSpec { database: "missing".into(), ..db.clone() };
        for command in [server.dump(&missing), server.check(&missing), server.ready(&missing)] {
            let out = container.run(&command, b"");
            assert!(!out.status.success());
            let error = text(&out.stderr);
            assert!(error.contains("missing"), "{error}");
            assert!(!error.contains(db.password.expose()));
        }
    }

    /// `megabytes` in one row are more than the server takes in one command, because the copy has two
    /// letters for each byte. `own` is the limit that somebody chose, as on a server that still runs
    /// from before Podnest set one.
    pub fn brings_back_a_large_row(server: &Server, version: &str, megabytes: u32, own: &str) {
        let mut db = sample(version);
        db.options.insert("max_allowed_packet".into(), own.into());
        db.memory_mb = 2048;
        let container = Container::start(server, &db);
        let query = |sql: &str| container.ask(&db, db.password.expose(), "", sql).unwrap();
        query(&format!(
            "CREATE TABLE files (id int PRIMARY KEY, raw longblob); \
             INSERT INTO files VALUES (1, repeat(unhex(sha2('a', 512)), {megabytes} * 16384)), (2, 'b')"
        ));
        let state = "SELECT id, length(raw), md5(raw) FROM files ORDER BY id";
        let limit = || query("SELECT @@global.max_allowed_packet");
        let (before, old_limit) = (query(state), limit());
        assert!(before.contains(&(megabytes << 20).to_string()), "{before}");

        let copy = container.ok(&server.dump(&db), b"");
        query("DELETE FROM files");
        container.ok(&server.restore(&db), &copy);
        assert_eq!(query(state), before);
        assert_eq!(limit(), old_limit, "the person's own limit is back");

        // With too little memory for it, Linux would end the server in the middle of the restore.
        query("DELETE FROM files WHERE id = 2");
        let refused = |reason: &str| {
            let error = text(&container.run(&server.restore(&db), &copy).stderr);
            assert!(error.contains(reason) && error.ends_with(UNCHANGED), "{error:.500}");
            assert_eq!(query("SELECT id FROM files"), "1", "nothing was changed");
            assert_eq!(limit(), old_limit);
        };
        let memory = |mb: &str| {
            docker(&["update", "--memory", mb, "--memory-swap", mb, &container.0]);
        };
        let script = "cat /sys/fs/cgroup/memory.stat /sys/fs/cgroup/memory/memory.stat 2> /dev/null \
                      | awk '/^(anon|total_rss) / { print int($2 / 1048576) }'";
        let used = container.ok(&ContainerCommand::new(["bash", "-c", script]), b"");
        // Enough for the server as it is, and for a part of the row.
        memory(&format!("{}m", text(&used).parse::<u32>().unwrap() + megabytes * 10));
        refused("too little memory");
        memory("2048m");

        // If Podnest cannot raise the limit, it says so before anything is removed.
        let root = format!(
            "{} -u root -e \"ALTER USER root@localhost IDENTIFIED BY 'own'\"",
            server.client
        );
        container.ok(&ContainerCommand::new(["bash", "-c", &root]), b"");
        refused("in one command");

        let fresh = Container::start(server, &DbSpec { options: Options::new(), ..db.clone() });
        let limit = fresh.ask(&db, db.password.expose(), "", "SELECT @@max_allowed_packet");
        assert_eq!(limit.unwrap(), (1 << 30).to_string());
        fresh.ok(&server.restore(&db), &copy);
    }

    #[test]
    fn a_line_leaves_room_for_the_beginning_of_its_command() {
        let fits = |longest: u32, most: u32| {
            let script = format!("{FITS}\nfits {longest} {most}");
            Command::new("bash").args(["-c", &script]).output().unwrap().status.success()
        };
        assert!(!fits(16_777_000, 16_777_216));
        // The most that the dump programs put into one command with small rows, and the least limit
        // that servers usually have.
        assert!(fits(1_046_528, 1_048_576));
    }

    #[test]
    fn mysql_brings_back_a_large_row() {
        brings_back_a_large_row(&MYSQL, "8.4", 40, "64M");
    }

    /// As from production into a test database.
    pub fn goes_into_a_database_of_another_user(server: &Server, version: &str) {
        let shop = sample(version);
        let from = Container::start(server, &shop);
        let text_of_a_row = "DEFINER=`shop`@`%`";
        from.ask(
            &shop,
            shop.password.expose(),
            "",
            &format!(
                "CREATE TABLE orders (id int PRIMARY KEY, note varchar(80)); \
                 INSERT INTO orders VALUES (1, '\nCREATE {text_of_a_row} VIEW'); \
                 CREATE VIEW ids AS SELECT id FROM orders; \
                 CREATE TRIGGER marks BEFORE INSERT ON orders FOR EACH ROW SET NEW.note = 'new'; \
                 CREATE FUNCTION two() RETURNS int DETERMINISTIC RETURN 2; \
                 CREATE EVENT later ON SCHEDULE AT '2099-01-01' DO DELETE FROM orders"
            ),
        )
        .unwrap();
        let copy = from.ok(&server.dump(&shop), b"");

        let app = DbSpec { username: "app".into(), database: "test".into(), ..sample(version) };
        let into = Container::start(server, &app);
        into.ok(&server.restore(&app), &copy);
        let query = |sql: &str| into.ask(&app, app.password.expose(), "", sql).unwrap();
        assert_eq!(query("SELECT * FROM ids"), "1");
        query("INSERT INTO orders (id) VALUES (2)");
        assert_eq!(query("SELECT concat(note, two()) FROM orders WHERE id = 2"), "new2");
        assert_eq!(
            query("SELECT note FROM orders WHERE id = 1"),
            format!("\\nCREATE {text_of_a_row} VIEW")
        );
        assert_eq!(
            query(
                "SELECT definer FROM information_schema.views WHERE table_schema = 'test' \
                 UNION SELECT definer FROM information_schema.triggers WHERE trigger_schema = 'test' \
                 UNION SELECT definer FROM information_schema.routines WHERE routine_schema = 'test' \
                 UNION SELECT definer FROM information_schema.events WHERE event_schema = 'test'"
            ),
            "app@%"
        );
        into.ok(&server.check(&app), b"");
    }

    #[test]
    fn mysql_goes_into_a_database_of_another_user() {
        goes_into_a_database_of_another_user(&MYSQL, "8.4");
    }

    pub fn does_not_wait_forever_for_a_locked_table(server: &Server, version: &str) {
        let db = sample(version);
        let container = Container::start(server, &db);
        let query = |sql: &str| container.ask(&db, db.password.expose(), "", sql).unwrap();
        query(
            "CREATE TABLE `a``b` (id int); INSERT INTO `a``b` VALUES (1); CREATE VIEW seen AS SELECT 1",
        );
        let copy = container.ok(&server.dump(&db), b"");
        let password = format!("MYSQL_PWD={}", db.password.expose());
        let sql = "LOCK TABLES `a``b` WRITE; SELECT sleep(25)";
        let client = [server.client, "-u", &db.username, &db.database, "-e", sql];
        docker(&[&["exec", "-d", "-e", &password, &container.0][..], &client].concat());
        sleep(Duration::from_secs(1));
        let commands = [server.dump(&db), server.check(&db), server.structure(&db).unwrap()];
        for command in commands.into_iter().chain([server.restore(&db)]) {
            let start = Instant::now();
            let out = container.run(&soon(command), &copy);
            let error = text(&out.stderr);
            assert!(!out.status.success() && error.contains("Lock wait timeout"), "{error}");
            assert!(!error.contains("DROP"), "only the reason: {error}");
            assert!(start.elapsed() < Duration::from_secs(10));
        }
        assert_eq!(query("SHOW FULL PROCESSLIST").matches("sleep(25)").count(), 1, "still locked");
        // Nothing was changed.
        sleep(Duration::from_secs(25));
        assert_eq!(query("SELECT count(*) FROM `a``b`"), "1");
        container.ok(&server.restore(&db), &copy);
    }

    #[test]
    fn mysql_does_not_wait_forever_for_a_locked_table() {
        does_not_wait_forever_for_a_locked_table(&MYSQL, "8.4");
    }

    /// A certificate that signs itself, only for this test.
    fn certificate() -> Tls {
        let script = "openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=shop-db \
                      -keyout /tmp/key -out /tmp/cert 2>/dev/null && cat /tmp/cert /tmp/key";
        let out = docker(&["run", "--rm", "--entrypoint", "sh", "postgres:17", "-c", script]);
        let text = String::from_utf8(out.stdout).unwrap();
        let (cert, key) = text.split_at(text.rfind("-----BEGIN").unwrap());
        Tls { cert: cert.into(), key: Secret::from(key) }
    }

    /// `secure` and `plain` are the client's words for "with TLS" and "without".
    pub fn answers_with_tls_and_without(server: &Server, version: &str, secure: &str, plain: &str) {
        let tls = certificate();
        let db = DbSpec { tls: Some(tls.clone()), ..sample(version) };
        let container = Container::start(server, &db);
        let cipher = |mode: &str| {
            let sql = "SHOW STATUS LIKE 'Ssl_cipher'";
            let out = container.ask(&db, db.password.expose(), mode, sql).unwrap();
            out.strip_prefix("Ssl_cipher").unwrap().trim().to_owned()
        };
        assert_ne!(cipher(secure), "");
        assert_eq!(cipher(plain), "");

        let show = |script: &str| {
            let command = ContainerCommand::new(["bash", "-c", script]);
            text(&container.ok(&command, b""))
        };
        // The server presents the certificate it was given.
        let served = show(&format!(
            "MYSQL_PWD=x {} -e 'SELECT 1' >/dev/null 2>&1; cat /etc/podnest-tls/cert.pem",
            server.client
        ));
        assert_eq!(served, tls.cert.trim());

        // The start script runs again.
        docker(&["restart", "-t", "60", &container.0]);
        container.wait(&db);
        assert_ne!(cipher(secure), "");

        // Only the database's user can read the key, and the database does not keep it around.
        assert_eq!(show("stat -c '%U %a' /etc/podnest-tls/key.pem"), "mysql 600");
        assert_eq!(show("stat -c '%U %a' /etc/podnest-tls"), "root 755");
        assert_eq!(show("gosu mysql grep -c PODNEST_TLS /proc/1/environ || true"), "0");
    }

    #[test]
    fn mysql_works() {
        works(&MYSQL, "8.4");
    }

    #[test]
    fn mysql_other_versions_work() {
        works(&MYSQL, "9.7");
        works(&MYSQL, "26.10");
    }

    #[test]
    fn mysql_explains_a_failure() {
        explains_a_failure(&MYSQL, "8.4");
    }

    #[test]
    fn mysql_answers_with_tls_and_without() {
        answers_with_tls_and_without(&MYSQL, "8.4", "--ssl-mode=REQUIRED", "--ssl-mode=DISABLED");
    }

    #[test]
    fn the_address_keeps_odd_characters() {
        assert_eq!(
            MYSQL.url(&sample("8.4")).expose(),
            "mysql://shop:p%2541s%27s%22%24w%2F%40%3A%23%3F@shop-db:3306/shop"
        );
    }
}
