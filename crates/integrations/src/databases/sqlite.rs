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
/// gives its helper files the same rights as the file. An app may have made the file itself, with
/// rights only for its own user. Copies that were cut off, for example by a restart, go away.
const START: &str = r#"
trap 'exit 0' TERM INT
chmod 777 "$(dirname "$2")"
rm -rf /tmp/copy-*
[ -e "$2" ] || python3 -I -c "$1" "$2" || exit 1
for file in "$2" "$2-wal" "$2-shm"; do [ ! -e "$file" ] || chmod 666 "$file"; done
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
import contextlib, fcntl, shutil, tempfile, time

# How many seconds an app may keep the file locked. Other databases wait for their backup meanwhile.
PATIENCE = 300
LOCKED = (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED)

def connect(path):
    db = sqlite3.connect("file:" + path + "?mode=rw", uri=True, timeout=60, autocommit=True)
    db.setconfig(sqlite3.SQLITE_DBCONFIG_DEFENSIVE, True)
    db.setconfig(sqlite3.SQLITE_DBCONFIG_TRUSTED_SCHEMA, False)
    return db

def explain(kind, error, trace):
    if getattr(error, "sqlite_errorcode", 0) & 0xff in LOCKED or kind is TimeoutError:
        print("An app keeps the file locked. Try again later.", file=sys.stderr)
    else:
        sys.__excepthook__(kind, error, trace)

sys.excepthook = explain

def check(db):
    found = [row[0] for row in db.execute("PRAGMA integrity_check(5)")]
    if found != ["ok"]:
        sys.exit("The file is damaged: " + "; ".join(found))

def copy(source, target):
    # All pages in one step: nobody can change the file in between, so it never has to start again.
    # Only the wait for a lock has an end. An unfinished copy changes nothing.
    end = time.monotonic() + PATIENCE
    def step(status, remaining, total):
        if status in LOCKED and time.monotonic() > end:
            raise TimeoutError
    source.backup(target, pages=-1, progress=step)

def size_of(db):
    return db.execute("PRAGMA page_count").fetchone()[0] * db.execute("PRAGMA page_size").fetchone()[0]

def free(folder):
    return shutil.disk_usage(folder).free

def need(folder, size):
    # All apps share the disk, so some of it stays free.
    if free(folder) < size + min(size, 1 << 30):
        sys.exit("The server has not enough free space for a copy of this database.")

def lock(path):
    # It ends with this program, however that ends.
    found = os.open(path, os.O_RDONLY)
    try:
        fcntl.flock(found, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return found
    except BlockingIOError:
        os.close(found)

@contextlib.contextmanager
def place():
    # A place for a copy. First it removes those of programs that were cut off.
    parent = tempfile.gettempdir()
    door = os.open(parent, os.O_RDONLY)
    fcntl.flock(door, fcntl.LOCK_EX)
    for name in os.listdir(parent):
        old = parent + "/" + name
        # One that is just ending removes its own.
        with contextlib.suppress(FileNotFoundError):
            if name.startswith("copy-") and (found := lock(old)) is not None:
                shutil.rmtree(old, ignore_errors=True)
                os.close(found)
    with tempfile.TemporaryDirectory(prefix="copy-") as folder:
        held = lock(folder)
        os.close(door)
        yield folder
        os.close(held)

path = sys.argv[1]
"#;

/// Also with a damaged file, which must not stop a restore.
const READY: &str = r#"
os.stat(path)
"#;

const CHECK: &str = r#"
check(connect(path))
"#;

/// Without what SQLite makes by itself, such as the numbers of ANALYZE. Every deploy asks for it, so
/// it does not wait long for an app that keeps the file locked.
const STRUCTURE: &str = r#"
db = connect(path)
db.execute("PRAGMA busy_timeout=3000")
for row in db.execute(
    "SELECT type, name, sql FROM sqlite_schema"
    " WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite!_%' ESCAPE '!' ORDER BY type, name"
):
    print(ascii(row))
"#;

const DUMP: &str = r#"
with place() as folder:
    name = folder + "/copy"
    open(name, "xb").close()
    source, target = connect(path), connect(name)
    need(folder, size_of(source))
    copy(source, target)
    source.close()
    # One file that needs no helper files next to it.
    target.execute("PRAGMA journal_mode=DELETE")
    target.close()
    with open(name, "rb") as file:
        shutil.copyfileobj(file, sys.stdout.buffer, 1 << 20)
    sys.stdout.buffer.flush()
"#;

/// The database never gets another file while an app may have it open. The only exception is a file
/// that SQLite cannot read at all. No app can use that one either, and it stays next to the new one.
/// An app that still has the old one open must restart.
const RESTORE: &str = r#"
def put_aside():
    ends = ("-wal", "-shm", "-journal", "")
    for end in ends:
        with contextlib.suppress(FileNotFoundError):
            os.remove(path + ".damaged" + end)
    # The file itself comes last: a new one must never find the helper files of the old one.
    for end in ends:
        with contextlib.suppress(FileNotFoundError):
            os.rename(path + end, path + ".damaged" + end)

def open_target():
    if not os.path.lexists(path):
        new(path)
    target = connect(path)
    try:
        # This reads the start of the file.
        target.execute("PRAGMA schema_version").fetchone()
        return target
    except sqlite3.DatabaseError as error:
        # The second one is for a file that was cut short.
        if error.sqlite_errorcode & 0xff not in (sqlite3.SQLITE_NOTADB, sqlite3.SQLITE_CORRUPT):
            raise
    target.close()
    put_aside()
    new(path)
    return connect(path)

with place() as folder:
    name = folder + "/copy"
    size = 0
    with open(name, "xb") as file:
        while piece := sys.stdin.buffer.read(1 << 20):
            size += file.write(piece)
            # For the file and for the changes that SQLite writes down first.
            need(folder, 2 * size)
    if size == 0:
        sys.exit("The copy is empty.")
    source = connect(name)
    check(source)
    target = open_target()
    page = target.execute("PRAGMA page_size").fetchone()[0]
    # A database that is in use cannot change the size of its pages, so the copy does.
    if source.execute("PRAGMA page_size").fetchone()[0] != page:
        source.execute("PRAGMA page_size=%d" % page)
        source.execute("VACUUM")
        need(folder, 2 * size_of(source))
    copy(source, target)
"#;

/// Also takes the text that `.dump` of the `sqlite3` program writes.
const IMPORT: &str = r#"
def run(db, lines):
    db.setconfig(sqlite3.SQLITE_DBCONFIG_DEFENSIVE, False)
    waiting = ""
    for line in lines:
        waiting += line
        if line.rstrip().endswith(";") and sqlite3.complete_statement(waiting):
            db.execute(waiting)
            waiting = ""
    if waiting.strip() or db.in_transaction:
        sys.exit("The file is not complete. Its end is missing.")

with place() as folder:
    name = folder + "/file"
    with open(name, "xb") as file:
        shutil.copyfileobj(sys.stdin.buffer, file, 1 << 20)
    with open(name, "rb") as file:
        real = file.read(16) == b"SQLite format 3\0"
    target = connect(path)
    if real:
        source = connect(name)
        try:
            check(source)
        except sqlite3.DatabaseError as error:
            sys.exit("The file is damaged: %s" % error)
        page = source.execute("PRAGMA page_size").fetchone()[0]
        if page != target.execute("PRAGMA page_size").fetchone()[0]:
            target.execute("PRAGMA journal_mode=DELETE")
            target.execute("PRAGMA page_size=%d" % page)
            target.execute("VACUUM")
            target.execute("PRAGMA journal_mode=WAL")
        copy(source, target)
    else:
        try:
            with open(name, encoding="utf-8", newline="") as file:
                run(target, file)
        except (UnicodeDecodeError, sqlite3.Error) as error:
            sys.exit("This is neither a SQLite file nor its SQL: %s" % error)
    if target.execute("SELECT count(*) FROM sqlite_schema").fetchone()[0] == 0:
        sys.exit("There are no tables in this file.")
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

    fn dump_ending(&self) -> &'static str {
        "db"
    }

    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        python(RESTORE, db)
    }

    fn import(&self, db: &DbSpec) -> ContainerCommand {
        python(IMPORT, db)
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        python(CHECK, db)
    }

    fn structure(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(python(STRUCTURE, db))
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

        let structure = || text(container.run(&Sqlite.structure(&db).unwrap(), b""));
        let before = structure();
        assert!(before.contains("CREATE TABLE t"), "{before}");
        run(&container, "db.execute('INSERT INTO t VALUES (7)'); db.execute('ANALYZE')");
        assert_eq!(structure(), before, "only the data changed");
        run(&container, "db.execute('DROP TABLE sqlite_stat1')");

        run(&container, "db.execute('CREATE TABLE newer (v)'); db.execute('DELETE FROM t')");
        assert_ne!(structure(), before);
        for bad in [damaged(&copy), b"", b"no database at all"] {
            assert!(!container.run(&Sqlite.restore(&db), bad).status.success());
        }
        let tables = "print(*[row[0] for row in db.execute('SELECT name FROM sqlite_schema')])";
        assert_eq!(run(&container, tables), "t newer");

        container.ok(&Sqlite.restore(&db), &copy);
        container.ok(&Sqlite.check(&db), b"");
        assert_eq!(run(&container, tables), "t");
        assert_eq!(structure(), before);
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

    #[test]
    fn it_reads_files_and_sql_from_elsewhere() {
        let db = sample("3");
        let read = "print(db.execute('SELECT count(*), max(v) FROM t').fetchone(), \
                    db.execute('PRAGMA journal_mode').fetchone()[0])";
        let make = "import sqlite3, sys, os
db = sqlite3.connect('/tmp/a.db', isolation_level=None)
db.executescript('''PRAGMA page_size=8192; VACUUM; CREATE TABLE t (v);
INSERT INTO t VALUES (1), ('a;\n b');
CREATE TRIGGER x AFTER INSERT ON t BEGIN UPDATE t SET v = 1; SELECT 1; END;''')
";
        let made = |end: &str| {
            let script = format!("{make}{end}");
            let out = Command::new("docker")
                .args(["run", "--rm", IMAGE, "python3", "-c", &script])
                .output();
            let out = out.unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        };
        let file = made("sys.stdout.buffer.write(open('/tmp/a.db', 'rb').read())");
        let sql = made("print('PRAGMA foreign_keys=OFF;'); print('\\n'.join(db.iterdump()))");
        for good in [&file, &sql] {
            let container = Container::start(&Sqlite, &db);
            container.ok(&Sqlite.import(&db), good);
            assert_eq!(run(&container, read), "(2, 'a;\\n b') wal");
        }
        for (bad, reason) in [
            (damaged(&file), "damaged"),
            (&sql[..sql.len() - 20], "not complete"),
            (b"", "no tables"),
            (b"\x89PNG\r\n", "neither"),
            (b"CREATE TABLE a (b);\nINSERT INTO c VALUES (1);\n", "no such table: c"),
        ] {
            let container = Container::start(&Sqlite, &db);
            let out = container.run(&Sqlite.import(&db), bad);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && error.contains(reason), "{reason}: {error}");
        }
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

    /// The same command with a change in its script.
    fn changed(mut command: ContainerCommand, from: &str, to: &str) -> ContainerCommand {
        assert!(command.args[3].contains(from), "{from}");
        command.args[3] = command.args[3].replace(from, to);
        command
    }

    /// Runs something in the container itself.
    fn inside(container: &Container, script: &str) -> String {
        text(
            Command::new("docker")
                .args(["exec", &container.name, "sh", "-c", script])
                .output()
                .unwrap(),
        )
    }

    fn with_a_row(container: &Container) {
        run(container, "db.execute('CREATE TABLE t (v)'); db.execute('INSERT INTO t VALUES (7)')");
    }

    const READ: &str = "print(db.execute('SELECT v FROM t').fetchone()[0])";

    #[test]
    fn a_file_with_a_broken_start_is_restored() {
        let db = sample("3");
        let container = Container::start(&Sqlite, &db);
        with_a_row(&container);
        let copy = container.ok(&Sqlite.dump(&db), b"");
        let broken = inside(
            &container,
            "dd if=/dev/urandom of=/data/shop.db bs=100 count=1 conv=notrunc 2>/dev/null
             echo old > /data/shop.db-wal; sha256sum < /data/shop.db",
        );
        assert!(!container.run(&Sqlite.check(&db), b"").status.success());
        assert!(!container.run(&Sqlite.restore(&db), b"no database at all").status.success());
        assert_eq!(inside(&container, "ls /data | grep -c damaged || true"), "0");

        container.ok(&Sqlite.restore(&db), &copy);
        container.ok(&Sqlite.check(&db), b"");
        assert_eq!(run(&container, READ), "7");
        // Somebody may still get something out of the old one.
        assert_eq!(inside(&container, "sha256sum < /data/shop.db.damaged"), broken);
    }

    #[test]
    fn unfinished_copies_are_removed() {
        let db = sample("3");
        let container = Container::start(&Sqlite, &db);
        let make = "mkdir -p /tmp/copy-old && echo half > /tmp/copy-old/copy";
        for command in [Sqlite.dump(&db), Sqlite.restore(&db)] {
            inside(&container, make);
            container.run(&command, b"");
            assert_eq!(inside(&container, "ls /tmp"), "");
        }
        // Not the one of a backup that still runs.
        inside(
            &container,
            &format!("{make}; flock /tmp/copy-old sleep 30 >/dev/null 2>&1 & sleep 1"),
        );
        container.ok(&Sqlite.dump(&db), b"");
        assert_eq!(inside(&container, "ls /tmp"), "copy-old");
        assert!(
            Command::new("docker").args(["restart", &container.name]).status().unwrap().success()
        );
        container.wait(&db);
        assert_eq!(inside(&container, "ls /tmp"), "");
    }

    #[test]
    fn a_copy_does_not_fill_the_disk() {
        let db = sample("3");
        let container = Container::start(&Sqlite, &db);
        with_a_row(&container);
        let copy = container.ok(&Sqlite.dump(&db), b"");
        let free = |bytes: usize, command| {
            let little = format!("path = sys.argv[1]\nfree = lambda folder: {bytes}\n");
            changed(command, "path = sys.argv[1]\n", &little)
        };
        let size = copy.len();
        for (command, input, enough) in
            [(Sqlite.dump(&db), &b""[..], 2 * size), (Sqlite.restore(&db), &copy, 4 * size)]
        {
            let out = container.run(&free(enough - 1, command.clone()), input);
            assert!(!out.status.success());
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(said.contains("not enough free space"), "{said}");
            container.ok(&free(enough, command), input);
        }
        assert_eq!(inside(&container, "ls /tmp"), "");
        assert_eq!(run(&container, READ), "7");
    }

    #[test]
    fn an_app_that_locks_the_file_does_not_hold_up_others_for_long() {
        let db = sample("3");
        let container = Container::start(&Sqlite, &db);
        with_a_row(&container);
        let copy = container.ok(&Sqlite.dump(&db), b"");
        run(&container, "db.execute('PRAGMA journal_mode=DELETE')");
        let lock = "db.execute('BEGIN EXCLUSIVE'); print('locked', flush=True); time.sleep(35)";
        let mut app = app(&container, lock).stdout(std::process::Stdio::piped()).spawn().unwrap();
        std::io::Read::read_exact(app.stdout.as_mut().unwrap(), &mut [0; 6]).unwrap();
        let start = Instant::now();
        for (command, input) in [(Sqlite.dump(&db), &b""[..]), (Sqlite.restore(&db), &copy)] {
            let command = changed(command, "PATIENCE = 300", "PATIENCE = 2");
            let out = container.run(&changed(command, "timeout=60", "timeout=1"), input);
            assert!(!out.status.success());
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(said.contains("An app keeps the file locked"), "{said}");
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        // Every deploy asks for this, so it does not wait as long as a copy.
        let start = Instant::now();
        assert!(!container.run(&Sqlite.structure(&db).unwrap(), b"").status.success());
        assert!(start.elapsed() < Duration::from_secs(8));
        assert_eq!(inside(&container, "ls /tmp"), "");
        app.wait().unwrap();
        assert_eq!(run(&container, READ), "7");
    }

    #[test]
    fn a_file_that_an_app_made_is_open_to_the_others() {
        let db = sample("3");
        let container = Container::start(&Sqlite, &db);
        inside(&container, "rm /data/shop.db*; touch /data/shop.db; chmod 600 /data/shop.db");
        assert!(
            Command::new("docker").args(["restart", &container.name]).status().unwrap().success()
        );
        container.wait(&db);
        with_a_row(&container);
        assert_eq!(run(&container, READ), "7");
    }

    #[test]
    fn a_file_is_restored_whatever_is_wrong_with_it() {
        let db = sample("3");
        let container = Container::start(&Sqlite, &db);
        with_a_row(&container);
        run(
            &container,
            "db.execute('CREATE TABLE big (v)')
db.executemany('INSERT INTO big VALUES (?)', [('x' * 1000,)] * 500)
db.execute('PRAGMA wal_checkpoint(TRUNCATE)')",
        );
        let copy = container.ok(&Sqlite.dump(&db), b"");
        let write = "dd of=/data/shop.db conv=notrunc bs=1 2>/dev/null";
        for harm in [
            // Cut in half, and inside a page.
            "truncate -s 200000 /data/shop.db".to_owned(),
            "truncate -s 200001 /data/shop.db".to_owned(),
            "truncate -s 50 /data/shop.db".to_owned(),
            "dd if=/dev/zero of=/data/shop.db bs=4096 count=10 2>/dev/null".to_owned(),
            // Another size of its pages, more pages than there are, and a newer format.
            format!(r"printf '\002\000' | {write} seek=16"),
            format!(r"printf '\177' | {write} seek=28"),
            format!(r"printf '\011\011' | {write} seek=18"),
            // The first page after its header.
            format!("head -c 3000 /dev/urandom | {write} seek=100"),
        ] {
            inside(&container, &format!("rm -f /data/shop.db-wal /data/shop.db-shm; {harm}"));
            let out = container.run(&Sqlite.restore(&db), &copy);
            assert!(out.status.success(), "{harm}: {}", String::from_utf8_lossy(&out.stderr));
            container.ok(&Sqlite.check(&db), b"");
            assert_eq!(run(&container, READ), "7", "{harm}");
        }
    }

    #[test]
    fn it_has_no_connections() {
        let db = sample("3");
        assert!(Sqlite.container(&DbSpec { version: "4".into(), ..db.clone() }).is_err());
        assert_eq!(Sqlite.url(&db).expose(), "file:/data/shop.db");
        assert!(Sqlite.is_file() && !Sqlite.supports_tls() && !Sqlite.refuses_plain());
    }
}
