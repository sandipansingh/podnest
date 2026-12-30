//! PostgreSQL, from its official image: <https://hub.docker.com/_/postgres>
//!
//! Inside the container, the image lets every user in without a password over the local socket. So
//! only `set_password` has a password in its command.

use std::collections::BTreeMap;

use podnest_core::{ContainerSpec, Mount, Secret};
use url::Url;

use super::{DatabaseEngine, DbSpec};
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

/// Reads every row, and throws the result away.
const CHECK: &str = r#"exec pg_dump -U "$1" -d "$2" > /dev/null"#;

impl Postgres {
    fn script(script: &str, name: &str, db: &DbSpec) -> Vec<String> {
        ["sh", "-c", script, name, &db.username, &db.database].map(String::from).into()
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

    fn container(&self, db: &DbSpec) -> ContainerSpec {
        ContainerSpec {
            name: db.name.clone(),
            image: format!("postgres:{}", db.version),
            env: BTreeMap::from([
                ("POSTGRES_USER".into(), Secret::from(&*db.username)),
                ("POSTGRES_PASSWORD".into(), db.password.clone()),
                ("POSTGRES_DB".into(), Secret::from(&*db.database)),
            ]),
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
        }
    }

    fn ready(&self, db: &DbSpec) -> Vec<String> {
        // While the image sets itself up, it answers on its socket only, so this asks over TCP.
        ["pg_isready", "-q", "-h", "127.0.0.1", "-U", &db.username, "-d", &db.database]
            .map(String::from)
            .into()
    }

    fn dump(&self, db: &DbSpec) -> Vec<String> {
        ["pg_dump", "--format=custom", "-U", &db.username, "-d", &db.database]
            .map(String::from)
            .into()
    }

    fn restore(&self, db: &DbSpec) -> Vec<String> {
        Self::script(RESTORE, "restore", db)
    }

    fn check(&self, db: &DbSpec) -> Vec<String> {
        Self::script(CHECK, "check", db)
    }

    fn set_password(&self, db: &DbSpec, new: &Secret) -> Vec<String> {
        let sql = format!(
            "ALTER ROLE \"{}\" PASSWORD '{}'",
            db.username.replace('"', "\"\""),
            new.expose().replace('\'', "''")
        );
        ["psql", "-Xq", "-U", &db.username, "-d", "template1", "-c", &sql].map(String::from).into()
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
        io::Write,
        process::{Command, Output, Stdio},
        thread::sleep,
        time::Duration,
    };

    use super::*;
    use crate::databases::sample;

    #[test]
    fn the_data_is_kept_where_each_version_puts_it() {
        for (version, target) in [
            ("17", "/var/lib/postgresql/data"),
            ("17.5-alpine", "/var/lib/postgresql/data"),
            ("18", "/var/lib/postgresql"),
            ("19-alpine", "/var/lib/postgresql"),
        ] {
            let spec = Postgres.container(&sample(version));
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
            let spec = Postgres.container(db);
            let mut docker = Command::new("docker");
            docker.args(["run", "-d", "--rm", "--tmpfs", &spec.mounts[0].target]);
            for (name, value) in &spec.env {
                docker.arg("-e").arg(format!("{name}={}", value.expose()));
            }
            let out = docker.arg(&spec.image).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let container = Self(String::from_utf8(out.stdout).unwrap().trim().to_owned());
            for _ in 0..120 {
                if container.run(&Postgres.ready(db), b"").status.success() {
                    return container;
                }
                sleep(Duration::from_millis(250));
            }
            panic!("PostgreSQL did not start");
        }

        fn run(&self, command: &[String], input: &[u8]) -> Output {
            let mut child = Command::new("docker")
                .args(["exec", "-i", &self.0])
                .args(command)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            // A command that fails early stops reading, which is not a problem of this test.
            child.stdin.take().unwrap().write_all(input).ok();
            child.wait_with_output().unwrap()
        }

        fn ok(&self, command: &[String], input: &[u8]) -> Vec<u8> {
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
}
