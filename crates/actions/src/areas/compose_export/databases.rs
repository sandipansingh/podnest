//! How each kind of database starts from its own image, without Podnest around it.

use podnest_core::Result;
use podnest_integrations::databases::{DatabaseEngine, DbSpec};

pub struct Plain {
    pub image: String,
    /// Where the image keeps its data.
    pub data: String,
    pub env: Vec<(&'static str, Value)>,
    pub command: Vec<String>,
}

pub enum Value {
    Is(String),
    /// The password, which is filled in from `.env`.
    Password,
}

/// Dragonfly needs this for each thread.
const DRAGONFLY_THREAD_MB: u64 = 256;

/// Lets the user in and the user `default` too, as Podnest does. The fingerprint needs no quotes,
/// whatever the password holds. `$1` is the user, and the rest starts the server.
const WITH_USERS: &str = r#"hash=$(printf %s "$PASSWORD" | sha256sum | cut -d ' ' -f 1)
for user in default "$1"; do
  echo "USER $user ON #$hash ~* &* +@all"
done | sort -u > /etc/users.conf
# The server does not run as root, but has to read it.
chmod 644 /etc/users.conf
shift
unset PASSWORD
exec "$@""#;

/// `None` for a kind that is not known here. `db` needs no password.
pub fn plain(id: &str, engine: &dyn DatabaseEngine, db: &DbSpec) -> Result<Option<Plain>> {
    // Only the image and the folder are used. The rest of it is made for Podnest.
    let own = engine.container(db)?;
    let data = own.mounts.first().map(|mount| mount.target.clone()).unwrap_or_default();
    let is = |text: &str| Value::Is(text.to_owned());
    let words = |words: &[&str]| words.iter().map(|&word| word.to_owned()).collect::<Vec<_>>();
    let with_users = |start: Vec<String>| {
        let mut command = words(&["sh", "-c", WITH_USERS, "start", &db.username]);
        command.extend(start);
        (vec![("PASSWORD", Value::Password)], command)
    };
    let (env, command) = match id {
        "postgres" => (
            vec![
                ("POSTGRES_USER", is(&db.username)),
                ("POSTGRES_PASSWORD", Value::Password),
                ("POSTGRES_DB", is(&db.database)),
            ],
            vec![],
        ),
        "mysql" => (
            vec![
                ("MYSQL_USER", is(&db.username)),
                ("MYSQL_PASSWORD", Value::Password),
                ("MYSQL_DATABASE", is(&db.database)),
                ("MYSQL_RANDOM_ROOT_PASSWORD", is("yes")),
            ],
            // Else it fills the disk, and the app's user cannot create triggers.
            words(&["mysqld", "--skip-log-bin"]),
        ),
        "mariadb" => (
            vec![
                ("MARIADB_USER", is(&db.username)),
                ("MARIADB_PASSWORD", Value::Password),
                ("MARIADB_DATABASE", is(&db.database)),
                ("MARIADB_RANDOM_ROOT_PASSWORD", is("yes")),
            ],
            vec![],
        ),
        "mongodb" => (
            vec![
                ("MONGO_INITDB_ROOT_USERNAME", is(&db.username)),
                ("MONGO_INITDB_ROOT_PASSWORD", Value::Password),
            ],
            vec![],
        ),
        "clickhouse" => (
            vec![
                ("CLICKHOUSE_USER", is(&db.username)),
                ("CLICKHOUSE_PASSWORD", Value::Password),
                // The image does not quote the name, and a name can have a `-`.
                ("CLICKHOUSE_DB", is(&format!("`{}`", db.database))),
                ("CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT", is("1")),
            ],
            vec![],
        ),
        "redis" | "valkey" | "keydb" => {
            let memory = format!("{}mb", db.memory_mb * 3 / 4);
            let server = format!("{id}-server");
            with_users(words(&[
                "docker-entrypoint.sh",
                &server,
                "/etc/users.conf",
                "--dir",
                "/data",
                "--appendonly",
                "yes",
                "--maxmemory",
                &memory,
            ]))
        }
        "dragonfly" => {
            let memory = db.memory_mb * 4 / 5;
            let cores = db.cpu_milli.map_or(2, |milli| milli.div_ceil(1000));
            let threads = (memory / DRAGONFLY_THREAD_MB).min(cores).max(1);
            with_users(words(&[
                "entrypoint.sh",
                "dragonfly",
                "--logtostderr",
                "--version_check=false",
                "--aclfile=/etc/users.conf",
                "--dir=/data",
                "--dbfilename=dump",
                "--snapshot_cron=* * * * *",
                &format!("--maxmemory={memory}mb"),
                &format!("--proactor_threads={threads}"),
            ]))
        }
        // It only takes keys, not passwords. Without one it lets in who can reach it.
        "libsql" => (vec![("SQLD_NODE", is("standalone"))], vec![]),
        _ => return Ok(None),
    };
    Ok(Some(Plain { image: own.image, data, env, command }))
}
