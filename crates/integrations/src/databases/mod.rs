//! Database programs that Podnest can run for an app.

use podnest_core::{ContainerSpec, Result, Secret};

automod::dir!("src/databases");
crate::integration!(Databases, DatabaseEngine);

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

    /// Where it answers with TLS when `DbSpec::tls` is set. Only this port is ever opened to the
    /// internet for a database with TLS.
    fn tls_port(&self) -> u16 {
        self.port()
    }

    /// Whether apps can connect with TLS when `DbSpec::tls` is set.
    fn supports_tls(&self) -> bool;

    /// The container to start. The caller may still change it, such as its image or labels.
    ///
    /// If `db.tls` is set, connections with TLS work and plain ones still do too. Pass the
    /// certificate and its key as environment values, and let a start script write them to files
    /// that only the database's user can read. Their folder must stay with root and outside the
    /// volume: the script runs as root at every start, and an app can run programs as the database's
    /// user, so it could put a link there that root writes through. An engine without TLS returns an
    /// error instead.
    fn container(&self, db: &DbSpec) -> Result<ContainerSpec>;

    /// Works once the database accepts connections over the network, and not before.
    fn ready(&self, db: &DbSpec) -> Vec<String>;

    /// Writes a full copy to its standard output while the database stays in use.
    fn dump(&self, db: &DbSpec) -> Vec<String>;

    /// Reads such a copy from its standard input. Afterwards the database holds exactly what the
    /// copy holds, and nothing newer. If the copy is damaged, the old data stays. The container may
    /// restart while this runs, so check `ready` again afterwards.
    fn restore(&self, db: &DbSpec) -> Vec<String>;

    /// Works only if all data can be read. Run on a restored copy to prove that a backup is good.
    fn check(&self, db: &DbSpec) -> Vec<String>;

    /// Prints the structure of the database, such as its tables and their columns, without any data.
    /// The text must be the same every time, as long as the structure is. Empty if this kind of
    /// database has no structure.
    fn structure(&self, _db: &DbSpec) -> Option<Vec<String>> {
        None
    }

    /// Changes the password from `db.password` to `new`.
    fn set_password(&self, db: &DbSpec, new: &Secret) -> Vec<String>;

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
}

/// A certificate for a database, as PEM.
#[derive(Clone, Debug)]
pub struct Tls {
    /// The database's own certificate first, then those between it and the root.
    pub cert: String,
    pub key: Secret,
}

/// A database for the tests of all engines. Its password breaks careless quoting.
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
    }
}
