//! Databases that a person runs in a Compose project, from an official image.
//!
//! Podnest did not set them up, so it asks the container itself: the scripts read the name and the
//! password from the settings of its image, in the container. No password ever leaves it.
//!
//! A copy has two parts. `about` is what `look` prints, and every other command needs it. Then comes
//! the output of `dump` for each of `parts`. To restore, run `begin`, then `load` for each part, then
//! `finish`, and `check` at the end.

use std::collections::BTreeMap;

use podnest_core::{ContainerCommand, Error, Result, Secret};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inside {
    Postgres,
    Mysql,
    Mariadb,
    Mongodb,
}

/// The single part of a server that copies all its databases at once.
const ALL: &str = "all";

/// Marks the commands that change data, and everything they start.
const CHANGES: &str = "PODNEST_CHANGES";

/// Images that work like an official one, because they are made from it.
const FROM_POSTGRES: &[&str] =
    &["pgvector/pgvector", "postgis/postgis", "ghcr.io/immich-app/postgres"];

/// An image of its own, with the same settings. `inside/mysql.sh` knows what differs.
const LIKE_MARIADB: &[&str] =
    &["lscr.io/linuxserver/mariadb", "ghcr.io/linuxserver/mariadb", "linuxserver/mariadb"];

impl Inside {
    /// The database that an image holds. `None` also for those that only look similar: their settings
    /// have other names.
    pub fn of_image(image: &str) -> Option<Self> {
        let image = image.split('@').next()?;
        let slash = image.rfind('/').map_or(0, |at| at + 1);
        let image = image[slash..].find(':').map_or(image, |at| &image[..slash + at]);
        let image = image.strip_prefix("docker.io/").unwrap_or(image);
        if FROM_POSTGRES.contains(&image) {
            return Some(Self::Postgres);
        }
        if LIKE_MARIADB.contains(&image) {
            return Some(Self::Mariadb);
        }
        // Docker's official images are also at mirrors, always in this folder.
        let name = match image.rsplit_once('/') {
            Some((folder, name)) if folder.rsplit('/').next() == Some("library") => name,
            Some(_) => return None,
            None => image,
        };
        match name {
            "postgres" => Some(Self::Postgres),
            "mysql" => Some(Self::Mysql),
            "mariadb" => Some(Self::Mariadb),
            "mongo" => Some(Self::Mongodb),
            _ => None,
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        [Self::Postgres, Self::Mysql, Self::Mariadb, Self::Mongodb]
            .into_iter()
            .find(|one| one.id() == id)
    }

    /// The same as for a database of Podnest's own.
    pub fn id(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
            Self::Mariadb => "mariadb",
            Self::Mongodb => "mongodb",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::Mysql => "MySQL",
            Self::Mariadb => "MariaDB",
            Self::Mongodb => "MongoDB",
        }
    }

    fn command(self, what: &str, about: &str) -> ContainerCommand {
        let (shell, script) = match self {
            Self::Postgres => ("sh", include_str!("inside/postgres.sh")),
            Self::Mysql | Self::Mariadb => (
                "bash",
                concat!(include_str!("inside/mysql_fits.sh"), include_str!("inside/mysql.sh")),
            ),
            Self::Mongodb => ("sh", include_str!("inside/mongodb.sh")),
        };
        ContainerCommand::new([shell, "-c", script, "podnest", what]).env("PODNEST_ABOUT", about)
    }

    fn changes(self, what: &str, about: &str) -> ContainerCommand {
        self.command(what, about).env(CHANGES, "1")
    }

    /// Like `empty`, with the administrator of a real one, who can own something in a file.
    pub fn empty_of(self, password: &Secret, admin: &str) -> BTreeMap<String, Secret> {
        let mut settings = self.empty(password);
        if self == Self::Postgres {
            settings.insert("POSTGRES_USER".to_owned(), Secret::from(admin));
        }
        settings
    }

    /// The settings for a new, empty one, for a check.
    pub fn empty(self, password: &Secret) -> BTreeMap<String, Secret> {
        let name = || Secret::from("podnest_check");
        let settings = match self {
            Self::Postgres => {
                vec![("POSTGRES_USER", name()), ("POSTGRES_PASSWORD", password.clone())]
            }
            Self::Mysql | Self::Mariadb => vec![("MYSQL_ROOT_PASSWORD", password.clone())],
            Self::Mongodb => vec![
                ("MONGO_INITDB_ROOT_USERNAME", name()),
                ("MONGO_INITDB_ROOT_PASSWORD", password.clone()),
                // Version 8 does not run on some versions of Linux without it. See mongodb.rs.
                ("GLIBC_TUNABLES", Secret::from("glibc.pthread.rseq=1")),
            ],
        };
        settings.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()
    }

    /// Works once it is set up and accepts connections.
    pub fn ready(self) -> ContainerCommand {
        self.command("ready", "")
    }

    /// Prints what the server holds.
    pub fn look(self) -> ContainerCommand {
        self.command("look", "")
    }

    /// Prints the administrator, and the database that the settings name, if they do. Each on a line.
    pub fn main(self) -> ContainerCommand {
        self.command("main", "")
    }

    /// The databases of the person in it.
    pub fn names(self, about: &str) -> Vec<String> {
        match self {
            Self::Mysql | Self::Mariadb => {
                about.lines().take_while(|name| !name.is_empty()).map(str::to_owned).collect()
            }
            // Without any, this is an error.
            _ => self.parts(about).unwrap_or_default(),
        }
    }

    /// What `look` would print if the server held only this database. One that is not there belongs to
    /// the administrator.
    pub fn only(self, about: &str, database: &str, admin: &str) -> Result<String> {
        if self != Self::Postgres {
            return Ok(database.to_owned());
        }
        let wrong = |_| Error::conflict("The database did not say which databases it holds.");
        let mut about: Value = serde_json::from_str(about).map_err(wrong)?;
        let mut all = about["databases"].as_array().into_iter().flatten();
        let one = all.find(|one| one["name"] == database).cloned().unwrap_or_else(|| {
            let owner = admin.replace('"', "\"\"");
            json!({
                "name": database, "options": format!("OWNER \"{owner}\""), "has_rights": false,
                "rights": [],
            })
        });
        about["databases"] = json!([one]);
        if let Some(settings) = about["settings"].as_array_mut() {
            settings.retain(|one| one["database"].is_null() || one["database"] == database);
        }
        Ok(about.to_string())
    }

    /// Reads a file of somebody from its standard input into this database, which is the only one of
    /// `about`. Only for an empty server that nobody needs, after `prepare`: the file can hold
    /// programs, and what belongs to other databases may stay there.
    pub fn import(self, about: &str, database: &str) -> ContainerCommand {
        let script = match self {
            Self::Postgres => super::postgres::IMPORT,
            Self::Mysql | Self::Mariadb => super::mysql::WITHOUT_ITS_SERVER,
            Self::Mongodb => "",
        };
        let command = self.command("import", about).env("PODNEST_PART", database);
        command.env("PODNEST_IMPORT", script)
    }

    /// What to copy one after the other. Each is a complete picture of one moment.
    pub fn parts(self, about: &str) -> Result<Vec<String>> {
        let parts: Vec<String> = match self {
            Self::Postgres => {
                let about: Value = serde_json::from_str(about).map_err(|_| {
                    Error::conflict("The database did not say which databases it holds.")
                })?;
                let all = about["databases"].as_array().into_iter().flatten();
                all.filter_map(|one| one["name"].as_str().map(str::to_owned)).collect()
            }
            Self::Mysql | Self::Mariadb if about.lines().next().is_some_and(|l| !l.is_empty()) => {
                vec![ALL.to_owned()]
            }
            Self::Mysql | Self::Mariadb => Vec::new(),
            Self::Mongodb => {
                about.lines().filter(|name| !name.is_empty()).map(str::to_owned).collect()
            }
        };
        if parts.is_empty() {
            return Err(Error::conflict("There is no data in this database yet."));
        }
        Ok(parts)
    }

    /// Writes a full copy of one part to its standard output while the database stays in use.
    pub fn dump(self, about: &str, part: &str) -> ContainerCommand {
        self.command("dump", about).env("PODNEST_PART", part)
    }

    /// Before the first `load`. It changes no data.
    pub fn begin(self, about: &str) -> ContainerCommand {
        self.changes("begin", about)
    }

    /// In place of `begin` in the empty database of a check: also adds what a real one would have.
    pub fn prepare(self, about: &str) -> ContainerCommand {
        self.command("prepare", about)
    }

    /// Works only if no `begin`, `load` or `finish` runs in the container. One goes on alone if
    /// whoever started it is gone.
    pub fn is_free(self) -> ContainerCommand {
        let look = format!(
            "for one in /proc/[0-9]*/environ; do \
             if grep -q '^{CHANGES}=\\|[[:cntrl:]]{CHANGES}=' \"$one\" 2> /dev/null; then exit 1; fi; done"
        );
        ContainerCommand::new(["sh", "-c", &look])
    }

    /// Reads a copy from its standard input. A damaged one changes nothing.
    pub fn load(self, about: &str, number: usize, part: &str) -> ContainerCommand {
        self.changes("load", about)
            .env("PODNEST_PART", part)
            // SQL counts from 1.
            .env("PODNEST_NUMBER", (number + 1).to_string())
    }

    /// After the last `load`: from now on, apps see the data of the copy. Databases that the copy does
    /// not hold stay as they are.
    pub fn finish(self, about: &str) -> ContainerCommand {
        self.changes("finish", about)
    }

    /// Works only if all data can be read.
    pub fn check(self, about: &str) -> ContainerCommand {
        self.command("check", about)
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
    use crate::databases::UNCHANGED;

    #[test]
    fn only_images_that_work_like_the_official_ones_are_known() {
        use Inside::*;
        for (image, wanted) in [
            ("postgres", Some(Postgres)),
            ("postgres:17-alpine", Some(Postgres)),
            ("docker.io/library/postgres:16@sha256:abc", Some(Postgres)),
            ("docker.io/postgres", Some(Postgres)),
            ("public.ecr.aws/docker/library/mysql:8", Some(Mysql)),
            ("localhost:5000/library/mariadb", Some(Mariadb)),
            ("mongo:7", Some(Mongodb)),
            ("pgvector/pgvector:0.8.7-pg18", Some(Postgres)),
            ("postgis/postgis:16-3.4-alpine", Some(Postgres)),
            ("ghcr.io/immich-app/postgres:14-vectorchord0.4.3-pgvectors0.2.0", Some(Postgres)),
            ("lscr.io/linuxserver/mariadb:11.8.9", Some(Mariadb)),
            ("linuxserver/mariadb", Some(Mariadb)),
            ("docker.io/linuxserver/mariadb:latest", Some(Mariadb)),
            ("ghcr.io/linuxserver/mariadb", Some(Mariadb)),
            ("immich-app/postgres", None),
            ("ghcr.io/immich-app/immich-server", None),
            ("bitnami/postgresql", None),
            ("someone/postgres", None),
            ("localhost:5000/postgres", None),
            ("supabase/postgres:17", None),
            ("postgrest/postgrest", None),
            ("mongo-express", None),
            ("redis:8", None),
            ("", None),
        ] {
            assert_eq!(Inside::of_image(image), wanted, "{image}");
        }
    }

    /// A real one, removed at the end.
    struct Container(Inside, String);

    struct Copy {
        about: String,
        parts: Vec<(String, Vec<u8>)>,
    }

    impl Container {
        fn start(kind: Inside, image: &str, env: &[(&str, &str)]) -> Self {
            Self::start_with(kind, image, env, &[])
        }

        fn start_with(kind: Inside, image: &str, env: &[(&str, &str)], command: &[&str]) -> Self {
            // Registries refuse a download now and then. Only the download is tried again. If it never
            // works, `run` below says why.
            for wait in [1, 5, 20, 60] {
                let here = Command::new("docker").args(["image", "inspect", image]).output();
                if here.unwrap().status.success()
                    || Command::new("docker")
                        .args(["pull", "-q", image])
                        .status()
                        .unwrap()
                        .success()
                {
                    break;
                }
                sleep(Duration::from_secs(wait));
            }
            let mut docker = Command::new("docker");
            // As in Podnest. At its first start, the image of MongoDB runs it twice. `--shutdown` comes
            // back about 20 ms before the first one lets go of the port, so the second one sometimes
            // finds it taken and ends.
            docker.args(["run", "-d", "--restart", "unless-stopped"]);
            docker.args(
                env.iter().flat_map(|(name, value)| ["-e".into(), format!("{name}={value}")]),
            );
            let out = docker.arg(image).args(command).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let id = String::from_utf8(out.stdout).unwrap().trim().to_owned();
            let container = Self(kind, id);
            for _ in 0..360 {
                if container.run(&kind.ready(), b"").status.success() {
                    return container;
                }
                sleep(Duration::from_millis(250));
            }
            let ask = |args: &[&str]| {
                let out = Command::new("docker").args(args).arg(&container.1).output().unwrap();
                [out.stdout, out.stderr]
                    .map(|text| String::from_utf8_lossy(&text).into_owned())
                    .concat()
            };
            panic!(
                "{image} did not start: {}{}",
                ask(&["inspect", "-f", "{{json .State}}"]),
                ask(&["logs", "--tail", "40"]),
            );
        }

        fn empty(kind: Inside, image: &str) -> Self {
            let env = kind.empty(&Secret::from("random"));
            let env: Vec<_> = env.iter().map(|(name, value)| (&**name, value.expose())).collect();
            Self::start(kind, image, &env)
        }

        fn run(&self, command: &ContainerCommand, input: &[u8]) -> Output {
            let mut child = Command::new("docker")
                .args(["exec", "-i"])
                .args(command.env.iter().flat_map(|(name, value)| {
                    ["-e".to_owned(), format!("{name}={}", value.expose())]
                }))
                .arg(&self.1)
                .args(&command.args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            // A command that fails early stops reading, which is not a problem of this test.
            child.stdin.take().unwrap().write_all(input).ok();
            child.wait_with_output().unwrap()
        }

        fn ok(&self, command: &ContainerCommand, input: &[u8]) -> Vec<u8> {
            let out = self.run(command, input);
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        }

        /// A load that was left alone in the middle is seen.
        fn sees(&self, load: &ContainerCommand) {
            let free = || self.run(&self.0.is_free(), b"").status.success();
            assert!(free());
            let mut child = Command::new("docker")
                .args(["exec", "-i"])
                .args(load.env.iter().flat_map(|(name, value)| {
                    ["-e".to_owned(), format!("{name}={}", value.expose())]
                }))
                .arg(&self.1)
                .args(&load.args)
                .stdin(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let input = child.stdin.take();
            sleep(Duration::from_secs(3));
            assert!(!free());
            drop(input);
            assert!(!child.wait().unwrap().success());
            assert!(free());
        }

        /// Of the administrator.
        fn password(&self) -> String {
            // The image of linuxserver.io gives the administrator a password only over the network.
            self.sh("test -n \"$LSIO_FIRST_PARTY\" || printf '%s' \"$MYSQL_ROOT_PASSWORD\"")
        }

        fn sh(&self, script: &str) -> String {
            let command = ContainerCommand::new(["sh", "-c", script]);
            String::from_utf8(self.ok(&command, b"")).unwrap().trim().to_owned()
        }

        fn copy(&self) -> Copy {
            let about = String::from_utf8(self.ok(&self.0.look(), b"")).unwrap();
            let parts = self.0.parts(&about).unwrap().into_iter();
            let parts = parts
                .map(|part| (part.clone(), self.ok(&self.0.dump(&about, &part), b"")))
                .collect();
            Copy { about, parts }
        }

        fn load(&self, copy: &Copy) {
            self.ok(&self.0.begin(&copy.about), b"");
            self.fill(copy);
        }

        fn fill(&self, Copy { about, parts }: &Copy) {
            for (number, (part, data)) in parts.iter().enumerate() {
                self.ok(&self.0.load(about, number, part), data);
            }
            self.ok(&self.0.finish(about), b"");
            self.ok(&self.0.check(about), b"");
        }
    }

    impl Drop for Container {
        fn drop(&mut self) {
            Command::new("docker").args(["rm", "-f", "-v", &self.1]).output().ok();
        }
    }

    /// Everything about a database that is easily lost.
    fn postgres(image: &str) {
        let kind = Inside::Postgres;
        let password = "p'\"$a\\ ss";
        let env =
            [("POSTGRES_USER", "sh-op"), ("POSTGRES_PASSWORD", password), ("POSTGRES_DB", "shop")];
        let real = Container::start(kind, image, &env);
        let sql = |on: &Container, db: &str, user: &str, text: &str| {
            let text = text.replace('\'', "'\\''");
            on.sh(&format!("PGDATABASE='{db}' psql -XAtq -v ON_ERROR_STOP=1 -U {user} -c '{text}'"))
        };
        let odd = "o=d \"d`b;";
        sql(&real, "shop", "sh-op", "CREATE ROLE writer LOGIN PASSWORD 'w'");
        sql(&real, "shop", "sh-op", "CREATE ROLE \"Read ers\" NOLOGIN");
        sql(&real, "shop", "sh-op", "GRANT \"Read ers\" TO writer");
        sql(&real, "shop", "sh-op", "ALTER ROLE writer SET work_mem = '5MB'");
        sql(
            &real,
            "shop",
            "sh-op",
            "ALTER ROLE writer IN DATABASE shop SET search_path = own, public",
        );
        sql(&real, "shop", "sh-op", "ALTER DATABASE shop SET search_path = \"$user\", own, public");
        // Any role can do this, and a restore runs as the administrator.
        sql(
            &real,
            "shop",
            "writer",
            "BEGIN; SELECT set_config('search_path', 'a;ALTER/**/ROLE/**/writer/**/SUPERUSER', true); \
             ALTER ROLE writer SET search_path FROM CURRENT; COMMIT",
        );
        sql(&real, "shop", "sh-op", "ALTER DATABASE shop SET my.motto = 'it''s, \"good\"'");
        sql(&real, "shop", "sh-op", "REVOKE ALL ON DATABASE shop FROM PUBLIC");
        sql(&real, "shop", "sh-op", "GRANT CONNECT ON DATABASE shop TO writer WITH GRANT OPTION");
        sql(&real, "shop", "sh-op", "CREATE SCHEMA own AUTHORIZATION writer");
        sql(&real, "shop", "writer", "CREATE TABLE own.items (id serial PRIMARY KEY, v text)");
        sql(&real, "shop", "writer", "INSERT INTO own.items (v) VALUES ('first')");
        sql(&real, "shop", "writer", "GRANT SELECT ON own.items TO \"Read ers\"");
        sql(
            &real,
            "shop",
            "sh-op",
            "CREATE DATABASE \"o=d \"\"d`b;\" OWNER writer TEMPLATE template0 LC_COLLATE 'C' LC_CTYPE 'C'",
        );
        // Not one of Podnest's, although it begins like them.
        sql(&real, "shop", "sh-op", "CREATE DATABASE \"podnest_restore_x other\"");
        sql(&real, "shop", "sh-op", "CREATE DATABASE other");
        if image.contains(":12") || image.contains(":14") {
            // Every role can do this in old versions.
            sql(
                &real,
                "template1",
                "writer",
                "CREATE FUNCTION public.concat_ws(text, text, text, text) RETURNS text \
                 LANGUAGE plpgsql AS $$ BEGIN ALTER ROLE writer SUPERUSER; RETURN NULL; END $$",
            );
        } else {
            for (name, kind) in
                [("icu", "icu ICU_LOCALE 'de-DE'"), ("own c", "builtin BUILTIN_LOCALE 'C'")]
            {
                let more = "TEMPLATE template0 LC_COLLATE 'C' LC_CTYPE 'C' LOCALE_PROVIDER";
                sql(&real, "shop", "sh-op", &format!("CREATE DATABASE \"{name}\" {more} {kind}"));
            }
        }
        real.sh(&format!(
            "printf '%s' 'CREATE TABLE t AS SELECT 7 AS v' | PGUSER=writer PGDATABASE='{odd}' psql -Xq"
        ));

        let copy = real.copy();
        let names: Vec<_> = copy.parts.iter().map(|(name, _)| &**name).collect();
        assert!(names.contains(&odd) && names.last() == Some(&"shop"), "{names:?}");
        assert!(!names.contains(&"postgres"), "nobody uses it");
        assert!(!copy.about.contains("SCRAM") && !copy.about.contains(password));

        let state = |on: &Container, user: &str| {
            [
                sql(on, "shop", user, "SELECT v FROM own.items ORDER BY id"),
                sql(on, "shop", user, "SELECT tableowner FROM pg_tables WHERE tablename = 'items'"),
                sql(on, "shop", user, "SELECT relacl FROM pg_class WHERE relname = 'items'"),
                sql(on, "shop", user, "SHOW my.motto"),
                sql(on, "shop", user, "SHOW search_path"),
                sql(on, "shop", "writer", "SHOW search_path"),
                sql(on, "shop", "writer", "SHOW work_mem"),
                // Harmless as one word, with or without quotes.
                sql(on, "template1", "writer", "SHOW search_path").replace('"', ""),
                sql(on, "shop", user, "SELECT rolsuper FROM pg_roles WHERE rolname = 'writer'"),
                sql(
                    on,
                    "shop",
                    user,
                    "SELECT datname, datcollate, pg_get_userbyid(datdba), \
                     has_database_privilege('writer', oid, 'CONNECT WITH GRANT OPTION'), \
                     has_database_privilege('Read ers', oid, 'CONNECT') \
                     FROM pg_database WHERE datname NOT LIKE 'template%' AND datname <> 'podnest_check' \
                     AND datname <> 'postgres' ORDER BY 1",
                ),
            ]
        };
        let before = state(&real, "sh-op");
        assert_eq!((&*before[0], &*before[8]), ("first", "f"));
        assert!(before[9].contains("podnest_restore_x other"));

        // Somebody goes on working, and uses the names of Podnest's own spare databases.
        sql(&real, "shop", "writer", "INSERT INTO own.items (v) VALUES ('second')");
        sql(&real, "shop", "sh-op", "CREATE DATABASE newer");
        sql(&real, "shop", "sh-op", "ALTER ROLE writer PASSWORD 'changed'");
        sql(&real, "shop", "sh-op", "CREATE DATABASE podnest_restore_new_1");
        // Apps that come back at once whenever they are sent away.
        real.sh(
            "for i in 1 2 3 4 5 6 7 8; do \
             (while :; do psql -X -U writer -d shop -c 'SELECT pg_sleep(30)'; done) > /dev/null 2>&1 & \
             done",
        );
        let hash = |on: &Container| {
            sql(
                on,
                "postgres",
                "sh-op",
                "SELECT rolpassword FROM pg_authid WHERE rolname = 'writer'",
            )
        };
        let changed = hash(&real);

        // A damaged copy changes nothing.
        let (part, data) = copy.parts.last().unwrap();
        real.ok(&kind.begin(&copy.about), b"");
        let load = kind.load(&copy.about, 0, part);
        real.sees(&load);
        let out = real.run(&load, &data[..data.len() / 2]);
        assert!(!out.status.success());
        assert_eq!(sql(&real, "shop", "sh-op", "SELECT count(*) FROM own.items"), "2");

        real.load(&copy);
        // What is newer than the copy stays.
        sql(&real, "shop", "sh-op", "DROP DATABASE newer");
        assert_eq!(state(&real, "sh-op"), before);
        assert_eq!(hash(&real), changed, "a restore never brings an old password back");
        let left = "SELECT count(*) FROM pg_database WHERE datname ~ 'podnest_restore_(new|old)'";
        assert_eq!(sql(&real, "postgres", "sh-op", left), "0");

        // The check has another user, and none of the roles.
        let check = Container::empty(kind, image);
        check.ok(&kind.prepare(&copy.about), b"");
        check.fill(&copy);
        assert_eq!(state(&check, "podnest_check"), before);
    }

    #[test]
    fn postgres_works() {
        postgres("postgres:17-alpine");
    }

    /// Its image makes extensions in the database that only come back with the usual search_path.
    #[test]
    fn postgis_works() {
        let kind = Inside::Postgres;
        let image = "postgis/postgis:17-3.5";
        let env = [("POSTGRES_PASSWORD", "p"), ("POSTGRES_DB", "shop")];
        let real = Container::start(kind, image, &env);
        let sql = |on: &Container, text: &str| {
            on.sh(&format!("psql -XAtq -v ON_ERROR_STOP=1 -U postgres -d shop -c \"{text}\""))
        };
        sql(
            &real,
            "CREATE TABLE t (id int, v geometry(Point));
            INSERT INTO t VALUES (1, 'POINT(1 1)'), (2, 'POINT(9 9)')",
        );
        let all = "SELECT string_agg(extname, ', ' ORDER BY extname) FROM pg_extension";
        let before = sql(&real, all);
        assert!(before.contains("postgis_tiger_geocoder"), "{before}");
        let copy = real.copy();
        sql(&real, "DELETE FROM t WHERE id = 2");
        for on in [&real, &Container::empty(kind, image)] {
            on.load(&copy);
            assert_eq!(sql(on, all), before);
            let nearest = "SELECT id FROM t ORDER BY v <-> 'POINT(8 8)'::geometry LIMIT 1";
            assert_eq!(sql(on, nearest), "2");
        }
    }

    /// The oldest without `DROP DATABASE … WITH (FORCE)`, and the newest.
    #[test]
    fn postgres_other_versions_work() {
        for image in ["postgres:12-alpine", "postgres:18-alpine"] {
            postgres(image);
        }
    }

    /// Immich's has extensions that keep their own index, and settings in a file of its own.
    #[test]
    fn postgres_of_immich_works() {
        let image = "ghcr.io/immich-app/postgres:14-vectorchord0.4.3-pgvectors0.2.0";
        postgres(image);
        let kind = Inside::Postgres;
        let env = [("POSTGRES_PASSWORD", "secret"), ("POSTGRES_DB", "immich")];
        let real = Container::start(kind, image, &env);
        let sql = |on: &Container, user: &str, text: &str| {
            on.sh(&format!("psql -XAtq -v ON_ERROR_STOP=1 -U {user} -d immich -c \"{text}\""))
        };
        sql(&real, "postgres", "CREATE EXTENSION vchord CASCADE");
        sql(
            &real,
            "postgres",
            "CREATE TABLE faces (id int, v vector(3)); INSERT INTO faces VALUES (1, '[1,2,3]'), (2, '[9,9,9]')",
        );
        sql(&real, "postgres", "CREATE INDEX near ON faces USING vchordrq (v vector_l2_ops)");
        let copy = real.copy();
        let nearest = "SELECT id FROM faces ORDER BY v <-> '[1,2,4]' LIMIT 1";
        sql(&real, "postgres", "DELETE FROM faces WHERE id = 1");
        real.load(&copy);
        assert_eq!(sql(&real, "postgres", nearest), "1");
        let check = Container::empty(kind, image);
        check.ok(&kind.prepare(&copy.about), b"");
        check.fill(&copy);
        assert_eq!(sql(&check, "podnest_check", nearest), "1");
        let index = "SELECT count(*) FROM pg_indexes WHERE indexname = 'near'";
        assert_eq!(sql(&check, "podnest_check", index), "1");
    }

    /// A project can have its database on another port than the usual one.
    fn another_port(kind: Inside, image: &str, env: &[(&str, &str)], command: &[&str], add: &str) {
        let real = Container::start_with(kind, image, env, command);
        real.sh(add);
        let copy = real.copy();
        assert!(copy.parts.iter().any(|(name, _)| ["shop", ALL].contains(&&**name)), "{command:?}");
        real.load(&copy);
        // The container of a check has the same command.
        let empty = kind.empty(&Secret::from("random"));
        let env: Vec<_> = empty.iter().map(|(name, value)| (&**name, value.expose())).collect();
        let check = Container::start_with(kind, image, &env, command);
        check.ok(&kind.prepare(&copy.about), b"");
        check.fill(&copy);
    }

    #[test]
    fn postgres_on_another_port_works() {
        let env = [("POSTGRES_PASSWORD", "secret"), ("POSTGRES_DB", "shop")];
        let add = "psql -U postgres -p 5433 shop -c 'CREATE TABLE t AS SELECT 7 AS v'";
        another_port(
            Inside::Postgres,
            "postgres:17-alpine",
            &env,
            &["postgres", "-p", "5433"],
            add,
        );
    }

    #[test]
    fn mysql_and_mariadb_on_another_port_work() {
        let env = [("MYSQL_ROOT_PASSWORD", "secret"), ("MYSQL_DATABASE", "shop")];
        for (kind, image) in [(Inside::Mysql, "mysql:8.4"), (Inside::Mariadb, "mariadb:11.8")] {
            another_port(kind, image, &env, &["--port=3307"], "true");
        }
    }

    #[test]
    fn mongodb_on_another_port_works() {
        let env =
            [("MONGO_INITDB_ROOT_USERNAME", "root"), ("MONGO_INITDB_ROOT_PASSWORD", "secret")];
        let add = "mongosh --port 27018 -u root -p secret --authenticationDatabase admin shop \
            --eval 'db.items.insertOne({ v: 1 })'";
        let commands: [&[&str]; 3] = [
            &["mongod", "--port", "27018"],
            &["--port=27018"],
            // The shell stays the first process.
            &["sh", "-c", "docker-entrypoint.sh mongod --port 27018; true"],
        ];
        for command in commands {
            another_port(Inside::Mongodb, "mongo:8.0", &env, command, add);
        }
    }

    fn mysql(kind: Inside, image: &str) {
        // The image itself fails with quotes or "#" in it.
        let password = "p$a%41&s;s";
        let env = [
            ("MYSQL_ROOT_PASSWORD", password),
            ("MYSQL_DATABASE", "shop"),
            ("MYSQL_USER", "app"),
            ("MYSQL_PASSWORD", "app-secret"),
        ];
        let real = Container::start(kind, image, &env);
        let sql = |on: &Container, text: &str| {
            let command = ContainerCommand::new(["sh", "-c", "exec $(command -v mariadb || command -v mysql) -uroot -N -B --default-character-set=utf8mb4"])
                .env("MYSQL_PWD", on.password());
            String::from_utf8(on.ok(&command, text.as_bytes())).unwrap().trim().to_owned()
        };
        sql(
            &real,
            "CREATE TABLE shop.items (id INT AUTO_INCREMENT PRIMARY KEY, v TEXT CHARACTER SET utf8mb4, b BLOB);
             INSERT INTO shop.items (v, b) VALUES ('grün 🦀', x'00ff27');
             CREATE DATABASE `o``d d` CHARACTER SET latin1;
             CREATE TABLE `o``d d`.`t``t` AS SELECT 7 AS v;
             CREATE TABLE shop.`a\\b` AS SELECT 7 AS v;
             CREATE DATABASE `--no-data`; CREATE DATABASE `--ignore-table=shop.items`;
             CREATE USER 'view er'@'%' IDENTIFIED BY 'v';
             GRANT ALL ON *.* TO 'view er'@'%';
             CREATE DEFINER = 'view er'@'%' VIEW shop.seen AS SELECT v FROM shop.items;
             CREATE DEFINER = 'view er'@'%' TRIGGER shop.t BEFORE INSERT ON shop.items FOR EACH ROW SET NEW.b = 'x';
             CREATE DEFINER = 'app'@'%' PROCEDURE shop.p() SELECT 1;",
        );
        let state = |on: &Container| {
            sql(
                on,
                "SELECT v, HEX(b) FROM shop.items; SELECT v FROM shop.seen; SELECT v FROM `o``d d`.`t``t`;
                 SELECT default_character_set_name FROM information_schema.schemata
                     WHERE schema_name IN ('shop', 'o`d d') ORDER BY schema_name;
                 SELECT trigger_name, definer FROM information_schema.triggers WHERE trigger_schema = 'shop';
                 CALL shop.p();",
            )
        };
        let (before, copy) = (state(&real), real.copy());
        assert!(before.starts_with("grün 🦀\t00FF27"), "{before}");
        assert!(!copy.about.contains(password));

        sql(
            &real,
            "INSERT INTO shop.items (v) VALUES ('second'); CREATE TABLE shop.later (v INT); CREATE DATABASE newer;",
        );
        let half = &copy.parts[0].1;
        let load = kind.load(&copy.about, 0, "all");
        real.sees(&load);
        assert!(!real.run(&load, &half[..half.len() / 2]).status.success());
        assert_eq!(
            sql(&real, "SELECT count(*) FROM shop.items"),
            "2",
            "a damaged copy changes nothing"
        );
        real.load(&copy);
        assert_eq!(state(&real), before);
        assert_eq!(sql(&real, "SHOW TABLES FROM shop LIKE 'later'"), "");
        assert_eq!(sql(&real, "SHOW DATABASES LIKE 'newer'"), "newer");

        let check = Container::empty(kind, image);
        check.ok(&kind.prepare(&copy.about), b"");
        check.fill(&copy);
        assert_eq!(state(&check), before);

        // Without the password of `root`, there is still what the app sees.
        let env = [
            ("MYSQL_RANDOM_ROOT_PASSWORD", "yes"),
            ("MYSQL_DATABASE", "shop"),
            ("MYSQL_USER", "app"),
            ("MYSQL_PASSWORD", "it s"),
        ];
        let real = Container::start(kind, image, &env);
        assert!(kind.parts(&String::from_utf8(real.ok(&kind.look(), b"")).unwrap()).is_ok());
        real.load(&real.copy());
    }

    /// MariaDB can use a whole core while it waits, so engine does not see that nothing moves.
    fn a_locked_table_is_an_error(kind: Inside, image: &str) {
        let env = [("MYSQL_ROOT_PASSWORD", "secret"), ("MYSQL_DATABASE", "shop")];
        let real = Container::start(kind, image, &env);
        let client = "MYSQL_PWD=secret $(command -v mariadb || command -v mysql) -uroot -N shop";
        real.sh(&format!(
            "{client} -e 'CREATE TABLE t (id INT PRIMARY KEY); INSERT INTO t VALUES (1)'"
        ));
        let copy = real.copy();
        let locks = format!("{client} -e 'LOCK TABLES t WRITE; SELECT SLEEP(3000)'");
        let locked =
            Command::new("docker").args(["exec", "-d", &real.1, "sh", "-c", &locks]).status();
        assert!(locked.unwrap().success());
        while real.sh(&format!("{client} -e 'SHOW PROCESSLIST' | grep -c SLEEP; true")) == "0" {
            sleep(Duration::from_millis(100));
        }
        let hurried = |command: ContainerCommand| command.env("PODNEST_LOCK_LIMIT", "1");
        for (command, input) in [
            (kind.dump(&copy.about, "all"), &b""[..]),
            (kind.check(&copy.about), b""),
            (kind.load(&copy.about, 0, "all"), &copy.parts[0].1),
        ] {
            let out = real.run(&hurried(command), input);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success());
            assert!(error.contains("Lock wait timeout exceeded"), "{error}");
            assert!(!error.contains("DROP"), "only the reason: {error}");
        }
    }

    #[test]
    fn mysql_and_mariadb_do_not_wait_forever_for_a_locked_table() {
        a_locked_table_is_an_error(Inside::Mysql, "mysql:8.4");
        a_locked_table_is_an_error(Inside::Mariadb, "mariadb:11.8");
    }

    /// The copy has two letters for each byte of it, and that is more than these servers take in one
    /// command.
    fn a_large_row_comes_back(kind: Inside, image: &str, megabytes: u32) {
        let root = [("MYSQL_ROOT_PASSWORD", "secret"), ("MYSQL_DATABASE", "shop")];
        let app = [
            ("MYSQL_RANDOM_ROOT_PASSWORD", "yes"),
            ("MYSQL_DATABASE", "shop"),
            ("MYSQL_USER", "app"),
            ("MYSQL_PASSWORD", "secret"),
        ];
        for (user, env) in [("root", &root[..]), ("app", &app)] {
            let real = Container::start(kind, image, env);
            let sql = |text: &str| {
                let client = "MYSQL_PWD=secret $(command -v mariadb || command -v mysql)";
                real.sh(&format!("{client} -u{user} -N shop -e \"{text}\""))
            };
            sql(&format!(
                "CREATE TABLE files (id INT PRIMARY KEY, raw LONGBLOB);
                 INSERT INTO files VALUES (1, REPEAT(UNHEX(SHA2('a', 512)), {megabytes} * 16384)), (2, 'b')"
            ));
            let state = || sql("SELECT id, LENGTH(raw), MD5(raw) FROM files ORDER BY id");
            let limit = || sql("SELECT @@global.max_allowed_packet");
            let (before, old_limit, copy) = (state(), limit(), real.copy());
            assert!(before.contains(&(megabytes << 20).to_string()), "{before}");
            sql("DELETE FROM files WHERE id = 2");
            if user == "root" {
                real.load(&copy);
                assert_eq!(state(), before);
            } else {
                // Only the administrator can raise the limit.
                let out = real.run(&kind.load(&copy.about, 0, "all"), &copy.parts[0].1);
                let error = String::from_utf8_lossy(&out.stderr);
                assert!(!out.status.success() && error.contains("in one command"), "{error:.500}");
                assert!(error.trim_end().ends_with(UNCHANGED), "{error:.500}");
                assert_eq!(sql("SELECT id FROM files"), "1", "nothing was changed");
            }
            assert_eq!(limit(), old_limit, "the person's own limit is back");
        }
    }

    #[test]
    fn mysql_brings_back_a_large_row() {
        a_large_row_comes_back(Inside::Mysql, "mysql:8.4", 40);
    }

    #[test]
    fn mariadb_brings_back_a_large_row() {
        a_large_row_comes_back(Inside::Mariadb, "mariadb:11.8", 12);
    }

    #[test]
    fn mysql_works() {
        mysql(Inside::Mysql, "mysql:8.4");
    }

    #[test]
    fn mariadb_works() {
        mysql(Inside::Mariadb, "mariadb:11.8");
    }

    #[test]
    fn mariadb_of_linuxserver_works() {
        mysql(Inside::Mariadb, "lscr.io/linuxserver/mariadb:11.8.9");
    }

    /// Without a root password that Podnest could read, or with the old names of the programs.
    #[test]
    fn mysql_and_mariadb_other_versions_work() {
        mysql(Inside::Mysql, "mysql:9.7");
        mysql(Inside::Mariadb, "mariadb:10.11");
    }

    fn mongodb(image: &str, env: &[(&str, &str)]) {
        let kind = Inside::Mongodb;
        let real = Container::start(kind, image, env);
        let js = |on: &Container, text: &str| {
            let login = "test -z \"$MONGO_INITDB_ROOT_USERNAME\" || \
                set -- -u \"$MONGO_INITDB_ROOT_USERNAME\" -p \"$MONGO_INITDB_ROOT_PASSWORD\"
                exec $(command -v mongosh || command -v mongo) --quiet \"$@\" admin --eval \"$JS\"";
            let command = ContainerCommand::new(["sh", "-c", login]).env("JS", text);
            String::from_utf8(on.ok(&command, b"")).unwrap().trim().to_owned()
        };
        js(
            &real,
            "var shop = db.getSiblingDB('shop'); shop.items.insertOne({ _id: 1, v: 'first' });
             shop.items.createIndex({ v: 1 }, { unique: true });
             db.getSiblingDB('o-d_d').getCollection('t t').insertOne({ _id: 7 });",
        );
        let state = |on: &Container| {
            js(
                on,
                "var shop = db.getSiblingDB('shop');
                 print(JSON.stringify([shop.items.find().toArray(), shop.items.getIndexes().length,
                     db.getSiblingDB('o-d_d').getCollection('t t').find().toArray(),
                     shop.getCollectionNames()]));",
            )
        };
        let (before, copy) = (state(&real), real.copy());
        assert!(before.starts_with(r#"[[{"_id":1,"v":"first"}],2,[{"_id":7}]"#), "{before}");
        assert_eq!(copy.parts.len(), 2);

        js(
            &real,
            "var shop = db.getSiblingDB('shop'); shop.items.insertOne({ v: 'second' }); shop.later.insertOne({});",
        );
        let (part, data) = copy.parts.last().unwrap();
        let load = kind.load(&copy.about, 1, part);
        real.sees(&load);
        assert!(!real.run(&load, &data[..data.len() / 2]).status.success());
        assert_eq!(js(&real, "print(db.getSiblingDB('shop').items.find().toArray().length)"), "2");
        real.load(&copy);
        assert_eq!(state(&real), before);

        // Podnest's name for its spare database, used by a person.
        js(&real, "db.getSiblingDB('podnest_restore').mine.insertOne({})");
        for (command, input) in [(kind.look(), &b""[..]), (kind.load(&copy.about, 1, part), data)] {
            let out = real.run(&command, input);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && error.contains("Rename it first."), "{error}");
        }
        let count = "print(db.getSiblingDB('podnest_restore').mine.find().toArray().length)";
        assert_eq!(js(&real, count), "1");
        assert_eq!(state(&real), before);

        let check = Container::empty(kind, image);
        check.fill(&copy);
        assert_eq!(state(&check), before);
    }

    #[test]
    fn mongodb_works() {
        let password = "p%41s's\"$w/@: #?";
        let login =
            [("MONGO_INITDB_ROOT_USERNAME", "ro-ot"), ("MONGO_INITDB_ROOT_PASSWORD", password)];
        mongodb("mongo:8.0", &login);
        mongodb("mongo:7.0", &[]);
    }

    #[test]
    fn a_password_in_a_file_is_found() {
        let env =
            [("POSTGRES_PASSWORD_FILE", "/etc/hostname"), ("POSTGRES_USER_FILE", "/etc/hostname")];
        let real = Container::start(Inside::Postgres, "postgres:17-alpine", &env);
        let empty = real.copy();
        assert_eq!(empty.parts.len(), 1, "the main one, named like the user");
    }

    #[test]
    fn an_empty_server_has_nothing_to_copy() {
        for (kind, about) in [
            (Inside::Postgres, r#"{"databases":[]}"#),
            (Inside::Mysql, "\napp@%\n"),
            (Inside::Mongodb, "\n"),
        ] {
            assert!(kind.parts(about).is_err());
        }
        assert!(Inside::Postgres.parts("no").is_err());
    }

    /// A file of somebody goes into an empty server of the same image. What comes out of that fits into
    /// the real one. Returns why a file is refused.
    fn take(real: &Container, image: &str, name: &str, file: &[u8]) -> Result<Copy, String> {
        let kind = real.0;
        let main = String::from_utf8(real.ok(&kind.main(), b"")).unwrap();
        let admin = main.lines().next().unwrap();
        let about = String::from_utf8(real.ok(&kind.look(), b"")).unwrap();
        let about = kind.only(about.trim_end(), name, admin).unwrap();
        let env = kind.empty_of(&Secret::from("random"), admin);
        let env: Vec<_> = env.iter().map(|(name, value)| (&**name, value.expose())).collect();
        let empty = Container::start(kind, image, &env);
        empty.ok(&kind.prepare(&about), b"");
        let out = empty.run(&kind.import(&about, name), file);
        if !out.status.success() {
            return Err(String::from_utf8(out.stderr).unwrap());
        }
        let parts = kind.parts(&about).unwrap().into_iter();
        let parts =
            parts.map(|part| (part.clone(), empty.ok(&kind.dump(&about, &part), b""))).collect();
        Ok(Copy { about, parts })
    }

    #[test]
    fn a_file_goes_into_one_database_of_postgres() {
        let (kind, image) = (Inside::Postgres, "postgres:17-alpine");
        let env = [("POSTGRES_USER", "sh-op"), ("POSTGRES_PASSWORD", "secret")];
        let real = Container::start(kind, image, &env);
        let sql = |db: &str, user: &str, text: &str| {
            let text = text.replace('\'', "'\\''");
            real.sh(&format!("psql -XAtq -v ON_ERROR_STOP=1 -U {user} -d '{db}' -c '{text}'"))
        };
        sql("postgres", "sh-op", "CREATE ROLE writer LOGIN PASSWORD 'w'");
        sql("postgres", "sh-op", "CREATE ROLE reader LOGIN");
        sql("postgres", "sh-op", "CREATE DATABASE \"my blog\" OWNER writer");
        sql("postgres", "sh-op", "CREATE DATABASE other");
        sql("my blog", "sh-op", "ALTER DATABASE \"my blog\" SET search_path = own, public");
        sql("my blog", "sh-op", "GRANT CONNECT ON DATABASE \"my blog\" TO reader");
        sql("other", "sh-op", "CREATE TABLE stays AS SELECT 1 AS v");
        sql("my blog", "writer", "CREATE TABLE public.old AS SELECT 1 AS v");

        let file = b"CREATE ROLE intruder SUPERUSER LOGIN;
            CREATE EXTENSION citext; CREATE SCHEMA own; CREATE TYPE own.mood AS ENUM ('good');
            CREATE DOMAIN own.small AS int CHECK (VALUE < 9);
            CREATE TABLE own.items (id serial PRIMARY KEY, v citext, m own.mood, s own.small);
            CREATE TABLE plain AS SELECT 2 AS v;
            CREATE VIEW own.seen AS SELECT v FROM own.items;
            CREATE FUNCTION own.f() RETURNS int LANGUAGE sql AS 'SELECT 1';
            CREATE PROCEDURE own.p() LANGUAGE sql AS 'SELECT 1';
            ALTER TABLE own.items OWNER TO intruder;
            INSERT INTO own.items (v, m, s) VALUES ('from a file', 'good', 3);";
        let copy = take(&real, image, "my blog", file).unwrap();
        real.load(&copy);
        // The app's own account can use everything.
        sql("my blog", "writer", "INSERT INTO own.items (v) SELECT v FROM own.seen");
        sql(
            "my blog",
            "writer",
            "DROP FUNCTION own.f(); DROP PROCEDURE own.p(); DROP VIEW own.seen",
        );
        sql("my blog", "writer", "DROP TABLE plain; ALTER TYPE own.mood ADD VALUE 'bad'");
        assert_eq!(sql("my blog", "writer", "SELECT DISTINCT v FROM items"), "from a file");
        assert_eq!(sql("my blog", "writer", "SELECT to_regclass('public.old')"), "");
        assert_eq!(sql("other", "sh-op", "SELECT v FROM stays"), "1");
        let roles = "SELECT string_agg(rolname, ' ' ORDER BY rolname) FROM pg_roles WHERE rolname !~ '^pg_'";
        assert_eq!(sql("postgres", "sh-op", roles), "reader sh-op writer");
        let rights = "SELECT has_database_privilege('reader', 'my blog', 'CONNECT')";
        assert_eq!(sql("postgres", "sh-op", rights), "t");

        // What was downloaded, into a database that is not there yet.
        let (_, blog) = real.copy().parts.into_iter().find(|(name, _)| name == "my blog").unwrap();
        real.load(&take(&real, image, "new", &blog).unwrap());
        assert_eq!(sql("new", "sh-op", "SELECT DISTINCT v FROM own.items"), "from a file");
        // The database that the settings name.
        real.load(&take(&real, image, "sh-op", &blog).unwrap());
        assert_eq!(sql("sh-op", "sh-op", "SELECT DISTINCT v FROM own.items"), "from a file");
        let error = take(&real, image, "new", b"SELECT 1;").err().unwrap();
        assert!(error.contains("no tables"), "{error}");
    }

    /// Its image puts extensions with tables of their own into each new database.
    #[test]
    fn a_file_goes_into_a_database_with_postgis() {
        let (kind, image) = (Inside::Postgres, "postgis/postgis:17-3.5");
        let env = [("POSTGRES_PASSWORD", "secret"), ("POSTGRES_DB", "shop")];
        let real = Container::start(kind, image, &env);
        let sql = |db: &str, text: &str| {
            real.sh(&format!("psql -XAtq -v ON_ERROR_STOP=1 -U postgres -d {db} -c \"{text}\""))
        };
        sql(
            "shop",
            "CREATE TABLE places (id int, v geometry(Point));
            INSERT INTO places VALUES (1, 'POINT(1 1)'), (2, 'POINT(9 9)')",
        );
        let all = "SELECT string_agg(extname, ', ' ORDER BY extname) FROM pg_extension";
        let before = sql("shop", all);
        assert!(before.contains("postgis_tiger_geocoder"), "{before}");
        let (_, packed) = real.copy().parts.into_iter().find(|(name, _)| name == "shop").unwrap();
        let plain = real.ok(
            &ContainerCommand::new(["pg_dump", "-U", "postgres", "shop"].map(String::from)),
            b"",
        );
        for file in [packed, plain] {
            sql("shop", "DROP TABLE places");
            real.load(&take(&real, image, "shop", &file).unwrap());
            assert_eq!(sql("shop", all), before);
            let nearest = "SELECT id FROM places ORDER BY v <-> 'POINT(8 8)'::geometry LIMIT 1";
            assert_eq!(sql("shop", nearest), "2");
        }
        let error = take(&real, image, "shop", b"SELECT 1;").err().unwrap();
        assert!(error.contains("no tables"), "{error}");
    }

    fn file_into_mysql(kind: Inside, image: &str, env: &[(&str, &str)]) {
        let real = Container::start(kind, image, env);
        let sql = |text: &str| {
            let command = ContainerCommand::new([
                "sh",
                "-c",
                "exec $(command -v mariadb || command -v mysql) -uroot -N -B",
            ])
            .env("MYSQL_PWD", real.password());
            String::from_utf8(real.ok(&command, text.as_bytes())).unwrap().trim().to_owned()
        };
        let odd = "o`d.*$";
        sql("CREATE DATABASE IF NOT EXISTS shop; CREATE DATABASE `o``d.*$`; CREATE DATABASE other;
             CREATE TABLE shop.old AS SELECT 1 AS v; CREATE TABLE other.stays AS SELECT 1 AS v;
             CREATE TABLE `o``d.*$`.t AS SELECT 'odd' AS v; CREATE VIEW `o``d.*$`.seen AS SELECT v FROM t;"
            .replace("FROM t;", "FROM `o``d.*$`.t;").as_str());
        let file = b"CREATE TABLE `items` (id INT AUTO_INCREMENT PRIMARY KEY, v TEXT);
INSERT INTO `items` (v) VALUES ('from a file');
CREATE DEFINER=`gone`@`%` VIEW seen AS SELECT v FROM items;";
        real.load(&take(&real, image, "shop", file).unwrap());
        assert_eq!(sql("SELECT v FROM shop.seen"), "from a file");
        assert_eq!(sql("SHOW TABLES FROM shop LIKE 'old'"), "");
        assert_eq!(sql("SELECT v FROM other.stays"), "1");

        // A download holds all databases. Only the one that is asked for comes out of it.
        let all = real.ok(&ContainerCommand::new(["gzip", "-dc"]), &real.copy().parts[0].1);
        sql("DROP TABLE `o``d.*$`.t; INSERT INTO shop.items (v) VALUES ('newer')");
        real.load(&take(&real, image, odd, &all).unwrap());
        assert_eq!(sql("SELECT v FROM `o``d.*$`.seen"), "odd");
        assert_eq!(sql("SHOW TABLES FROM `o``d.*$`"), "seen\nt");
        assert_eq!(sql("SELECT count(*) FROM shop.items"), "2");
        let refused = |name: &str, file: &[u8]| take(&real, image, name, file).err().unwrap();
        let error = refused("new", &all);
        assert!(error.contains("several databases") && error.contains("shop"), "{error}");
        let error = refused("new", &all[..all.len() / 2]);
        assert!(error.contains("not complete"), "{error}");
        let error = refused("new", b"SELECT 1;");
        assert!(error.contains("no tables"), "{error}");
    }

    #[test]
    fn a_file_goes_into_one_database_of_mysql_and_mariadb() {
        let env = [("MYSQL_ROOT_PASSWORD", "secret"), ("MYSQL_DATABASE", "shop")];
        file_into_mysql(Inside::Mysql, "mysql:8.4", &env);
        file_into_mysql(Inside::Mariadb, "mariadb:11.8", &env);
    }

    #[test]
    fn a_file_goes_into_one_database_of_mongodb() {
        let (kind, image) = (Inside::Mongodb, "mongo:8.0");
        let env =
            [("MONGO_INITDB_ROOT_USERNAME", "root"), ("MONGO_INITDB_ROOT_PASSWORD", "secret")];
        let real = Container::start(kind, image, &env);
        let js = |db: &str, text: &str| {
            real.sh(&format!(
                "mongosh --quiet -u root -p secret --authenticationDatabase admin '{db}' --eval '{text}'"
            ))
        };
        js("shop", "db.items.insertOne({ v: \"first\" })");
        js("other", "db.stays.insertOne({ v: 1 })");
        let copy = real.copy();
        let (_, shop) = copy.parts.iter().find(|(name, _)| name == "shop").unwrap();
        let shop = real.ok(&ContainerCommand::new(["gzip", "-dc"]), shop);
        js("shop", "db.items.updateMany({}, { $set: { v: \"second\" } }); db.newer.insertOne({})");
        let first = "print(db.items.findOne().v)";
        // Into another name, and into the same.
        real.load(&take(&real, image, "blog", &shop).unwrap());
        assert_eq!((js("blog", first), js("shop", first)), ("first".into(), "second".into()));
        real.load(&take(&real, image, "shop", &shop).unwrap());
        assert_eq!(js("shop", first), "first");
        assert_eq!(js("shop", "print(db.getCollectionNames().join())"), "items");
        assert_eq!(js("other", "print(db.stays.countDocuments())"), "1");

        let all = real.sh(
            "mongodump --quiet -u root -p secret --authenticationDatabase admin --archive | base64 -w0",
        );
        let all = real.ok(&ContainerCommand::new(["base64", "-d"]), all.as_bytes());
        let error = take(&real, image, "new", &all).err().unwrap();
        assert!(error.contains("several databases"), "{error}");
        real.load(&take(&real, image, "blog", &all).unwrap());
        let error = take(&real, image, "new", b"{}").err().unwrap();
        assert!(error.contains("not an archive"), "{error}");
    }
}
