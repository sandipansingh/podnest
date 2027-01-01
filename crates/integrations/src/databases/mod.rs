//! Database programs that Podnest can run for an app.

use podnest_core::{ContainerCommand, ContainerSpec, Result, Secret};

automod::dir!("src/databases");
crate::integration!(Databases, DatabaseEngine);

pub use inside::Inside;
pub use options::{Options, Rules};

/// How the error of a `restore` or `load` ends that was refused before it removed anything.
pub const UNCHANGED: &str = "Nothing was changed.";

/// Describes how to run and look after one kind of database. It starts nothing itself.
///
/// The commands run inside the database's own container, and 0 as their exit code means that it
/// worked. Each is a program with its arguments, not a line for a shell. If it needs a shell, use
/// `["sh", "-c", script, name, values...]` and read the values as `"$1"`, so that none of them can
/// break out of the script. Commands can hold passwords: never log them.
pub trait DatabaseEngine: Send + Sync {
    /// The versions a person can pick, the default first.
    fn versions(&self) -> &'static [&'static str];

    fn port(&self) -> u16;

    /// Whether the database is a file that apps open themselves, and not a server. It then has no
    /// port, no password and no connections: apps get its volume as a folder. The container only
    /// looks after the file.
    fn is_file(&self) -> bool {
        false
    }

    /// Where it answers with TLS when `DbSpec::tls` is set. Only this port is ever opened to the
    /// internet for a database with TLS.
    fn tls_port(&self) -> u16 {
        self.port()
    }

    /// Whether a program outside is refused when `DbSpec::tls` is set and it does not use TLS. Apps in
    /// the same environment may always connect without.
    fn refuses_plain(&self) -> bool {
        self.supports_tls() && self.tls_port() != self.port()
    }

    /// Whether apps can connect with TLS when `DbSpec::tls` is set.
    fn supports_tls(&self) -> bool;

    /// Which settings of its program a person may change with `DbSpec::options`. Empty if none.
    fn rules(&self) -> Option<Rules> {
        None
    }

    /// The container to start. It gives `db.options` to the program, which the caller has checked
    /// with `rules`. The caller may still change it, such as its image or labels.
    ///
    /// If `db.tls` is set, connections with TLS work and plain ones of apps in the same environment still
    /// do too. Pass the
    /// certificate and its key as environment values, and let a start script write them to files
    /// that only the database's user can read. Their folder must stay with root and outside the
    /// volume: the script runs as root at every start, and an app can run programs as the database's
    /// user, so it could put a link there that root writes through. An engine without TLS returns an
    /// error instead.
    fn container(&self, db: &DbSpec) -> Result<ContainerSpec>;

    /// The env vars with which an image says where it keeps its data, and its main version. `None` if
    /// all images of this kind use the same folder. `engine` then checks an image before it starts,
    /// because data outside of the volume is lost with the container.
    fn says_data(&self) -> Option<[&'static str; 2]> {
        None
    }

    /// The main version that the name of an image tells, such as 17 in `pgvector/pgvector:pg17`. Only
    /// for kinds where the folder of the data depends on it, and only if there is little doubt.
    fn version_in(&self, _image: &str) -> Option<String> {
        None
    }

    /// Works once the database accepts connections over the network, and not before.
    fn ready(&self, db: &DbSpec) -> ContainerCommand;

    /// Writes a full copy to its standard output while the database stays in use.
    fn dump(&self, db: &DbSpec) -> ContainerCommand;

    /// Reads such a copy from its standard input. Afterwards the database holds exactly what the
    /// copy holds, and nothing newer. If the copy is damaged, the old data stays. The container may
    /// restart while this runs, so check `ready` again afterwards.
    fn restore(&self, db: &DbSpec) -> ContainerCommand;

    /// Reads a file that another program made, such as the database's own tools, from its standard
    /// input. It is unpacked already if it was gzipped. This only ever runs in an empty database that
    /// is thrown away afterwards, so a failure may leave anything behind. It fails if a part of the
    /// file could not be used, and says which.
    fn import(&self, db: &DbSpec) -> ContainerCommand {
        self.restore(db)
    }

    /// How the name of a file with such a copy ends, so that other programs know what it is.
    fn dump_ending(&self) -> &'static str {
        "dump"
    }

    /// Works only if all data can be read. Run on a restored copy to prove that a backup is good.
    fn check(&self, db: &DbSpec) -> ContainerCommand;

    /// Prints the structure of the database, such as its tables and their columns, without any data.
    /// The text must be the same every time, as long as the structure is. Empty if this kind of
    /// database has no structure.
    fn structure(&self, _db: &DbSpec) -> Option<ContainerCommand> {
        None
    }

    /// Prints what the server holds that `dump` leaves out, one thing on each line, such as `the
    /// database "old"`. A copy of the data alone would lose it. Empty if there cannot be anything.
    fn left_out(&self, _db: &DbSpec) -> Option<ContainerCommand> {
        None
    }

    /// Changes the password from `db.password` to `new`.
    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand;

    /// The address for apps in the same environment, with the password in it.
    fn url(&self, db: &DbSpec) -> Secret;
}

/// One database that a person created.
#[derive(Clone, Debug)]
pub struct DbSpec {
    /// The container's name, which is also its address inside the environment.
    pub name: String,
    pub environment_id: String,
    /// One of `versions()`, or another tag of the same image.
    pub version: String,
    /// Only letters, digits, `_` and `-`, because not every database can set up others.
    pub username: String,
    pub password: Secret,
    /// The same characters as in `username`.
    pub database: String,
    /// The volume that keeps the data.
    pub volume: String,
    pub memory_mb: u64,
    pub cpu_milli: Option<u64>,
    /// Empty means only plain connections.
    pub tls: Option<Tls>,
    /// Settings of the database's program that differ from what is usual.
    pub options: Options,
}

/// A certificate for a database, as PEM.
#[derive(Clone, Debug)]
pub struct Tls {
    /// The database's own certificate first, then those between it and the root.
    pub cert: String,
    pub key: Secret,
}

/// A database for the tests of all engines. Its password breaks careless quoting.
/// How many seconds a command waits for a table that an app has locked. Then the database says what is
/// wrong, before `engine` gives up without knowing why.
const LOCK_LIMIT: &str = "600";

#[cfg(test)]
pub(crate) fn sample(version: &str) -> DbSpec {
    DbSpec {
        name: "shop-db".into(),
        environment_id: "env_1".into(),
        version: version.into(),
        username: "shop".into(),
        password: Secret::from("p%41s's\"$w/@:#?"),
        database: "shop".into(),
        volume: "vol_1".into(),
        memory_mb: 512,
        cpu_milli: None,
        tls: None,
        options: Options::new(),
    }
}

/// Runs a command in a container, for the tests of all engines. Without an input it gets none: Docker
/// sometimes loses the end of an empty one, and then the program waits for it. The time limit makes a
/// failed test out of a program that hangs.
#[cfg(test)]
pub(crate) fn exec(
    container: &str,
    command: &ContainerCommand,
    input: &[u8],
) -> std::process::Output {
    use std::{io::Write, process::Stdio};
    let mut docker = std::process::Command::new("timeout");
    docker.args(["300", "docker", "exec"]);
    if !input.is_empty() {
        docker.arg("-i");
    }
    for (name, value) in &command.env {
        docker.arg("-e").arg(format!("{name}={}", value.expose()));
    }
    docker.arg(container).args(&command.args);
    docker.stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() });
    let mut child = docker.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // A command that fails early stops reading, which is not a problem of these tests.
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input).ok();
    }
    child.wait_with_output().unwrap()
}

/// The same command with 2 seconds in place of `LOCK_LIMIT`, so that a test sees its end.
#[cfg(test)]
pub(crate) fn soon(command: ContainerCommand) -> ContainerCommand {
    assert!(command.env.contains_key("LOCK_LIMIT"));
    command.env("LOCK_LIMIT", "2")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers;

    /// Where a database listens, keeps its data and who may log in stay as Podnest set them.
    #[test]
    fn no_kind_lets_go_of_what_podnest_needs() {
        let kept: [(&str, &[&str]); 9] = [
            ("postgres", &["port", "Data_Directory", "hba_file", "ssl", "primary_conninfo"]),
            ("mysql", &["port", "bind-address", "datadir", "init-file", "loose-skip-grant", "ssl"]),
            ("mariadb", &["port", "bind_address", "datadi", "skip-grant-tables", "ssl-key"]),
            ("redis", &["port", "bind", "dir", "requirepass", "user", "include", "appendonly"]),
            ("valkey", &["port", "tls-port", "aclfile", "rename-command", "loadmodule"]),
            ("keydb", &["port", "protected-mode", "masterauth"]),
            ("dragonfly", &["port", "noversion_check", "requirepass", "dir", "flagfile"]),
            ("mongodb", &["net.port", "security.authorization", "storage.dbPath"]),
            ("clickhouse", &["tcp_port", "path", "users.default.password", "listen_host"]),
        ];
        for (id, names) in kept {
            let rules = crate::open::<dyn DatabaseEngine>(id, Default::default()).unwrap().rules();
            let check = |name: &str| {
                rules.as_ref().unwrap().check(&[(name.to_owned(), "1".to_owned())].into())
            };
            for name in names {
                assert!(check(name).is_err(), "{id} {name}");
            }
            check("max_things").unwrap();
        }
    }

    /// They would be lost with the next new container.
    #[test]
    fn no_kind_puts_files_outside_of_its_volume() {
        let places: [(&str, &[&str]); 6] = [
            (
                "mysql",
                &[
                    "innodb_data_home_dir",
                    "innodb-data-home",
                    "innodb_data_file_path",
                    "innodb_undo_directory",
                    "loose_innodb_undo_d",
                    "innodb_log_group_home_dir",
                    "innodb_doublewrite_dir",
                    "innodb_directories",
                    "innodb_redo_log_archive_dirs",
                    "replica_load_tmpdir",
                    "relay_log",
                    "log_bin_index",
                    "slow_query_log_file",
                    "slow_query_log_f",
                    "loose_general_log_file",
                ],
            ),
            (
                "mariadb",
                &[
                    "aria_log_dir_path",
                    "aria-log-d",
                    "innodb_undo_directory",
                    "log_basename",
                    "log_slow_query_file",
                    "wsrep_provider",
                ],
            ),
            ("postgres", &["data_directory", "log_directory", "stats_temp_directory"]),
            ("keydb", &["storage-provider", "dir", "db-s3-object"]),
            ("mongodb", &["storage.dbPath", "systemLog.path"]),
            (
                "clickhouse",
                &["access_control_path", "tmp_path", "format_schema_path", "merge_tree.disk"],
            ),
        ];
        for (id, names) in places {
            let rules = crate::open::<dyn DatabaseEngine>(id, Default::default()).unwrap().rules();
            for name in names {
                let options = [((*name).to_owned(), "/tmp".to_owned())].into();
                assert!(rules.as_ref().unwrap().check(&options).is_err(), "{id} {name}");
            }
            for name in ["search_path", "innodb_log_file_size", "storage.directoryPerDB"] {
                let options = [(name.to_owned(), "1".to_owned())].into();
                rules.as_ref().unwrap().check(&options).unwrap();
            }
        }
    }

    /// They are also the beginnings of names that are refused.
    #[test]
    fn slow_queries_can_be_written_down() {
        let names = [
            "slow_query_log",
            "slow-query-log",
            "general_log",
            "log_slow_query",
            "innodb_doublewrite",
        ];
        for id in ["mysql", "mariadb"] {
            let rules = crate::open::<dyn DatabaseEngine>(id, Default::default()).unwrap().rules();
            for name in names {
                let options = [(name.to_owned(), "1".to_owned())].into();
                rules.as_ref().unwrap().check(&options).unwrap();
            }
        }
    }

    /// Everyone on the server can read the arguments of a program.
    #[test]
    fn no_secret_is_in_the_arguments_of_any_kind() {
        for kind in providers::<dyn DatabaseEngine>() {
            let engine = (kind.open)(Default::default()).unwrap();
            let db = sample(engine.versions()[0]);
            let new = Secret::from("n'e\"w\\ $1&password");
            let changed = DbSpec { password: new.clone(), ..db.clone() };
            let mut secrets = vec![db.password.clone(), new.clone()];
            for db in [&db, &changed] {
                // The password as it is in the address, or the token there.
                let url = url::Url::parse(engine.url(db).expose()).unwrap();
                secrets.extend(url.password().map(Secret::from));
                let token = url.query_pairs().find(|(name, _)| name == "authToken");
                secrets.extend(token.map(|(_, token)| Secret::from(&*token)));
            }
            let commands = [
                (
                    "start",
                    ContainerCommand::new(
                        engine.container(&db).unwrap().command.unwrap_or_default(),
                    ),
                ),
                ("ready", engine.ready(&db)),
                ("dump", engine.dump(&db)),
                ("restore", engine.restore(&db)),
                ("import", engine.import(&db)),
                ("check", engine.check(&db)),
                ("set_password", engine.set_password(&db, &new)),
            ];
            for (name, command) in commands {
                let all = command.args.join("\n");
                for secret in &secrets {
                    // Some programs want the quotes doubled.
                    for text in [secret.expose().to_owned(), secret.expose().replace('\'', "''")] {
                        assert!(!all.contains(&text), "{} shows a secret: {name}", kind.id);
                    }
                }
            }
        }
    }
}
