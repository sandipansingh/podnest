//! SQLite: <https://www.sqlite.org>
//!
//! SQLite is a file and not a server. The apps that use it get the folder with the file as a volume,
//! and open it themselves. The container here only looks after the file. It has the same volume, runs
//! nothing until it is asked, and copies the file with SQLite's own backup function, which is safe
//! while apps write. That works because all of them run on one server, so they see each other's locks.
//!
//! Any app can write anything into the folder, also links. They lead to nothing but the files of this
//! container, which holds no secrets.

use podnest_core::{ContainerCommand, ContainerSpec, Error, Mount, Result, Secret};

use super::{DatabaseEngine, DbSpec};
use crate::{Label, Provider};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "sqlite",
        name: "SQLite",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(Sqlite)),
    }
}

/// Python's official image has SQLite with its backup function, for all kinds of processors.
const IMAGE: &str = "python:3.14-alpine";
const VERSIONS: &[&str] = &["3"];
const FOLDER: &str = "/data";

/// Makes an empty database the first time, and then waits. Apps can run as any user and all of them
/// have to write here, so the file and its folder are open to everyone who has the volume. SQLite
/// gives its helper files the same rights as the file.
const START: &str = r#"
trap 'exit 0' TERM INT
chmod 777 "$(dirname "$2")"
[ -e "$2" ] || python3 -I -c "$1" "$2" || exit 1
while :; do sleep 86400 & wait $!; done"#;

/// With WAL, apps can read and write during a backup. The file gets its name when it is complete.
const NEW: &str = r#"
import os, sqlite3, sys

def new(path):
    unfinished = path + ".new"
    open(unfinished, "wb").close()
    os.chmod(unfinished, 0o666)
    db = sqlite3.connect(unfinished)
    db.execute("PRAGMA journal_mode=WAL")
    db.execute("PRAGMA user_version=0")
    db.close()
    os.rename(unfinished, path)
"#;

const FIRST: &str = "\nnew(sys.argv[1])\n";

/// What all commands share. An app may have put a harmful file there, so SQLite trusts nothing in it.
const OPEN: &str = r#"
import shutil, signal, tempfile

def connect(path):
    db = sqlite3.connect("file:" + path + "?mode=rw", uri=True, timeout=60, autocommit=True)
    db.setconfig(sqlite3.SQLITE_DBCONFIG_DEFENSIVE, True)
    db.setconfig(sqlite3.SQLITE_DBCONFIG_TRUSTED_SCHEMA, False)
    return db

def check(db):
    found = [row[0] for row in db.execute("PRAGMA integrity_check(5)")]
    if found != ["ok"]:
        sys.exit("The file is damaged: " + "; ".join(found))

def copy(source, target):
    # All pages in one step: nobody can change the file in between, so it never has to start again.
    # It waits for a lock without an end, so the clock ends it. An unfinished copy changes nothing.
    signal.alarm(3600)
    source.backup(target, pages=-1)
    signal.alarm(0)

path = sys.argv[1]
"#;

const READY: &str = r#"
connect(path).execute("SELECT count(*) FROM sqlite_schema").fetchone()
"#;

const CHECK: &str = r#"
check(connect(path))
"#;

const DUMP: &str = r#"
with tempfile.TemporaryDirectory() as folder:
    name = folder + "/copy"
    open(name, "xb").close()
    source, target = connect(path), connect(name)
    copy(source, target)
    source.close()
    # One file that needs no helper files next to it.
    target.execute("PRAGMA journal_mode=DELETE")
    target.close()
    with open(name, "rb") as file:
        shutil.copyfileobj(file, sys.stdout.buffer, 1 << 20)
    sys.stdout.buffer.flush()
"#;

const RESTORE: &str = r#"
with tempfile.TemporaryDirectory() as folder:
    name = folder + "/copy"
    with open(name, "xb") as file:
        shutil.copyfileobj(sys.stdin.buffer, file, 1 << 20)
    if os.path.getsize(name) == 0:
        sys.exit("The copy is empty.")
    source = connect(name)
    check(source)
    if not os.path.lexists(path):
        new(path)
    target = connect(path)
    # A database that is in use cannot change the size of its pages, so the copy does.
    size = target.execute("PRAGMA page_size").fetchone()[0]
    if source.execute("PRAGMA page_size").fetchone()[0] != size:
        source.execute("PRAGMA page_size=%d" % size)
        source.execute("VACUUM")
    copy(source, target)
"#;

struct Sqlite;

fn file(db: &DbSpec) -> String {
    format!("{FOLDER}/{}.db", db.database)
}

fn python(script: &str, db: &DbSpec) -> ContainerCommand {
    ContainerCommand::new(["python3", "-I", "-c", &format!("{NEW}{OPEN}{script}"), &file(db)])
}

impl DatabaseEngine for Sqlite {
    fn versions(&self) -> &'static [&'static str] {
        VERSIONS
    }

    /// There is nothing to connect to.
    fn port(&self) -> u16 {
        0
    }

    fn is_file(&self) -> bool {
        true
    }

    fn supports_tls(&self) -> bool {
        false
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        if db.version != VERSIONS[0] {
            return Err(Error::invalid("version", "SQLite only has the version 3."));
        }
        if db.tls.is_some() {
            return Err(Error::invalid("tls", "SQLite is a file, so it has no connections."));
        }
        Ok(ContainerSpec {
            name: db.name.clone(),
            image: IMAGE.to_owned(),
            command: Some(
                ["sh", "-c", START, "sqlite", &format!("{NEW}{FIRST}"), &file(db)]
                    .map(String::from)
                    .into(),
            ),
            environment_id: db.environment_id.clone(),
            mounts: vec![Mount {
                source: db.volume.clone(),
                target: FOLDER.to_owned(),
                read_only: false,
            }],
            memory_mb: db.memory_mb,
            cpu_milli: db.cpu_milli,
            restart: true,
            ..Default::default()
        })
    }

    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        python(READY, db)
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        python(DUMP, db)
    }

    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        python(RESTORE, db)
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        python(CHECK, db)
    }

    /// It has none. The action refuses this before.
    fn set_password(&self, _db: &DbSpec, _new: &Secret) -> ContainerCommand {
        ContainerCommand::new(["false"])
    }

    /// For an app that has the folder at its usual place.
    fn url(&self, db: &DbSpec) -> Secret {
        Secret::from(format!("file:{}", file(db)))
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
    use crate::databases::{
        redis::tests::{Container, damaged, filler},
        sample,
    };

    /// Runs a script as an app does: in its own container, as a user without rights, with only the
    /// folder. `db` is the open database.
    fn app(container: &Container, script: &str) -> Command {
        let mut command = Command::new("docker");
        let volume = format!("{}-data:/srv/db", container.name);
        command.args(["run", "--rm", "--network", "none", "--user", "1234:1234", "-v", &volume]);
        let open = "import sqlite3, time\n\
            db = sqlite3.connect('/srv/db/shop.db', timeout=30, autocommit=True)\n";
        command.args([IMAGE, "python3", "-c", &format!("{open}{script}")]);
        command
    }

    fn text(out: Output) -> String {
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn run(container: &Container, script: &str) -> String {
        text(app(container, script).output().unwrap())
    }

    #[test]
    fn it_keeps_restores_and_checks_the_file_of_an_app() {
        let db = sample("3");
        let container = Container::start(&Sqlite, &db);
        assert_eq!(
            run(&container, "print(db.execute('PRAGMA journal_mode').fetchone()[0])"),
            "wal"
        );
        let filler = filler();
        run(
            &container,
            &format!(
                "db.execute('CREATE TABLE t (v)'); db.execute('INSERT INTO t VALUES (?)', ('{filler}',))"
            ),
        );
        let copy = container.ok(&Sqlite.dump(&db), b"");
        assert!(copy.starts_with(b"SQLite format 3\0"));
        container.ok(&Sqlite.check(&db), b"");

        run(&container, "db.execute('CREATE TABLE newer (v)'); db.execute('DELETE FROM t')");
        for bad in [damaged(&copy), b"", b"no database at all"] {
            assert!(!container.run(&Sqlite.restore(&db), bad).status.success());
        }
        let tables = "print(*[row[0] for row in db.execute('SELECT name FROM sqlite_schema')])";
        assert_eq!(run(&container, tables), "t newer");

        container.ok(&Sqlite.restore(&db), &copy);
        container.ok(&Sqlite.check(&db), b"");
        assert_eq!(run(&container, tables), "t");
        let read = "print(db.execute('SELECT v FROM t').fetchone()[0])";
        assert_eq!(run(&container, read), filler);

        // It stops at once, and keeps the file.
        let start = Instant::now();
        assert!(
            Command::new("docker").args(["restart", &container.name]).status().unwrap().success()
        );
        assert!(start.elapsed() < Duration::from_secs(8));
        container.wait(&db);
        assert_eq!(run(&container, read), filler);
    }

    /// Every write adds one to both tables. A copy that was not made in one moment has them differ.
    const WRITE: &str = "
end = time.time() + 12
while time.time() < end:
    db.execute('BEGIN IMMEDIATE')
    db.execute('INSERT INTO a VALUES (randomblob(500))')
    db.execute('INSERT INTO b VALUES (randomblob(500))')
    db.execute('COMMIT')
print('done')";
    const COUNT: &str = "
print(*db.execute('SELECT (SELECT count(*) FROM a), (SELECT count(*) FROM b)').fetchone())";

    fn while_an_app_writes(mode: &str) {
        let db = sample("3");
        let container = Container::start(&Sqlite, &db);
        run(
            &container,
            &format!(
                "db.execute('PRAGMA journal_mode={mode}')
db.execute('CREATE TABLE a (v)'); db.execute('CREATE TABLE b (v)')
db.execute('BEGIN')
db.executemany('INSERT INTO a VALUES (randomblob(1000))', [()] * 20000)
db.executemany('INSERT INTO b VALUES (randomblob(1000))', [()] * 20000)
db.execute('COMMIT')"
            ),
        );
        let writer = app(&container, WRITE)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let count = || {
            let both = run(&container, COUNT);
            let (a, b) = both.split_once(' ').unwrap();
            assert_eq!(a, b);
            a.parse::<u32>().unwrap()
        };
        while count() == 20_000 {
            sleep(Duration::from_millis(100));
        }
        let copies: Vec<_> = (0..3).map(|_| container.ok(&Sqlite.dump(&db), b"")).collect();
        let before = count();
        // The app goes on with the old data, while it writes.
        container.ok(&Sqlite.restore(&db), &copies[0]);
        assert_eq!(text(writer.wait_with_output().unwrap()), "done");
        container.ok(&Sqlite.check(&db), b"");
        assert!(count() > 20_000 && before > 20_000);
        for copy in &copies {
            container.ok(&Sqlite.restore(&db), copy);
            assert!((20_001..=before).contains(&count()));
        }
    }

    #[test]
    fn copies_are_whole_while_an_app_writes_with_wal() {
        while_an_app_writes("WAL");
    }

    #[test]
    fn copies_are_whole_while_an_app_writes_without_wal() {
        while_an_app_writes("DELETE");
    }

    #[test]
    fn a_copy_with_other_pages_fits() {
        let db = sample("3");
        let first = Container::start(&Sqlite, &db);
        run(
            &first,
            "db.execute('PRAGMA journal_mode=DELETE'); db.execute('PRAGMA page_size=8192')
db.execute('VACUUM'); db.execute('CREATE TABLE t (v)'); db.execute('INSERT INTO t VALUES (7)')",
        );
        let copy = first.ok(&Sqlite.dump(&db), b"");
        let second = Container::start(&Sqlite, &db);
        second.ok(&Sqlite.restore(&db), &copy);
        assert_eq!(run(&second, "print(db.execute('SELECT v FROM t').fetchone()[0])"), "7");
    }

    #[test]
    fn it_has_no_connections() {
        let db = sample("3");
        assert!(Sqlite.container(&DbSpec { version: "4".into(), ..db.clone() }).is_err());
        assert_eq!(Sqlite.url(&db).expose(), "file:/data/shop.db");
        assert!(Sqlite.is_file() && !Sqlite.supports_tls() && !Sqlite.refuses_plain());
    }
}
