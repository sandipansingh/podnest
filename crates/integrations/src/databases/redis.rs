//! Redis, from its official image: <https://hub.docker.com/_/redis>
//!
//! Valkey and KeyDB speak the same language and keep their data in the same way, so they use this
//! code with their own names. Dragonfly shares the parts marked `pub(super)`.
//!
//! The data is saved in an append-only file, so a crash loses at most the last second. Every
//! connection gives a password: as the user the person picked, or as `default`, which is what a
//! program uses when it only knows the password.

use std::collections::BTreeMap;

use podnest_core::{ContainerCommand, ContainerSpec, Mount, Result, Secret};
use sha2::{Digest, Sha256};
use url::Url;

use super::{DatabaseEngine, DbSpec, Rules};
use crate::{Label, Provider, http::set_login};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "redis",
        name: "Redis",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(REDIS)),
    }
}

/// The port for connections with TLS. Plain ones stay on `PORT`.
pub(super) const TLS_PORT: u16 = 6380;
pub(super) const PORT: u16 = 6379;

/// What differs between Redis and its relatives.
#[derive(Clone, Copy)]
pub(super) struct Flavor {
    pub image: &'static str,
    pub versions: &'static [&'static str],
    /// The user inside the image that runs the server.
    pub user: &'static str,
    pub server: &'static str,
    /// Checks that a copy of the data is whole.
    pub checker: &'static str,
}

const REDIS: Flavor = Flavor {
    image: "redis",
    versions: &["8", "7.4", "7.2"],
    user: "redis",
    server: "redis-server",
    checker: "redis-check-rdb",
};

/// Where the configuration is written at every start. The folder stays with root and is outside the
/// volume, so a program that runs as the database's user cannot put a link there.
const CONFIG_FOLDER: &str = "/etc/podnest";

/// Runs as root before the image's own start, which then changes to the database's user. Its
/// arguments are that user, the file that holds the data, and the program to start with its
/// arguments.
///
/// It writes the files that `PODNEST_FILE_*` hold, readable by the database's user but not
/// writable. It puts a restored copy in place as the database's user, never as root.
pub(super) const START: &str = r#"
set -e
user=$1 data=$2
shift 2
folder=/etc/podnest
mkdir -p "$folder"
chmod 755 "$folder"
(
    umask 027
    printf '%s\n' "$PODNEST_FILE_CONFIG" > "$folder/database.conf"
    if [ -n "$PODNEST_FILE_CERT" ]; then
        printf '%s\n' "$PODNEST_FILE_CERT" > "$folder/cert.pem"
        printf '%s\n' "$PODNEST_FILE_KEY" > "$folder/key.pem"
    fi
)
chgrp "$user" "$folder"/*
unset PODNEST_FILE_CONFIG PODNEST_FILE_CERT PODNEST_FILE_KEY
if [ -e /data/podnest-restore.rdb ]; then
    setpriv --reuid="$user" --regid="$user" --clear-groups sh -c '
        set -e
        cd /data
        rm -rf appendonlydir appendonly.aof dump.rdb
        mv podnest-restore.rdb "$1"
    ' swap "$data"
fi
exec "$@"
"#;

/// Takes the copy from standard input, and stops the server only if the copy is whole. Docker then
/// starts it again, and `START` puts the copy in place. The stop waits a moment, so that this
/// command ends before the container does.
///
/// Its arguments are the database's user and the program that checks the copy.
const RESTORE: &str = r#"
set -e
exec setpriv --reuid="$1" --regid="$1" --clear-groups sh -c '
    set -e
    cat > /data/podnest-restore.tmp
    if ! "$1" /data/podnest-restore.tmp > /tmp/podnest-check 2>&1; then
        tail -n 5 /tmp/podnest-check >&2
        rm -f /data/podnest-restore.tmp
        exit 1
    fi
    mv /data/podnest-restore.tmp /data/podnest-restore.rdb
    (sleep 1; redis-cli shutdown nosave) < /dev/null > /dev/null 2>&1 &
' restore "$2"
"#;

/// `redis-cli` reads the password from `REDISCLI_AUTH`, here and in all other commands. A restored copy that waits for the next start, "not yet" and a
/// wrong password all count as not ready.
pub(super) const READY: &str = r#"
[ ! -e /data/podnest-restore.rdb ] || exit 1
keys=$(redis-cli -h 127.0.0.1 dbsize 2>/dev/null)
case "$keys" in
    '' | *[!0-9]*) exit 1 ;;
esac
"#;

/// The copy goes to a file first. Sent straight to the output, it would end with the marker of the
/// transfer, which the server refuses to load.
const DUMP: &str = r#"
set -e
copy=$(mktemp)
trap 'rm -f "$copy"' EXIT
redis-cli --rdb "$copy" > /dev/null
cat "$copy"
"#;

/// The argument is the program that checks the copy.
const CHECK: &str = r#"
set -e
copy=$(mktemp)
trap 'rm -f "$copy" "$copy.log"' EXIT
redis-cli --rdb "$copy" > /dev/null
if ! "$1" "$copy" > "$copy.log" 2>&1; then
    tail -n 5 "$copy.log" >&2
    exit 1
fi
"#;

/// The argument is the user. The user's own password
/// changes first: if this stops in between, the old password still works for `default`.
const SET_PASSWORD: &str = r#"
change() {
    # `-x` reads the last argument from the input, where nobody else sees it.
    reply=$(printf '>%s' "$PODNEST_NEW_PASSWORD" | redis-cli -x acl setuser "$1" resetpass)
    if [ "$reply" != OK ]; then
        echo "$reply" >&2
        exit 1
    fi
}
[ "$1" = default ] || change "$1"
change default
"#;

fn script(script: &str, args: &[&str]) -> Vec<String> {
    ["sh", "-c", script, "podnest"].iter().chain(args).map(|&arg| arg.to_owned()).collect()
}

/// A script that `redis-cli` can sign in from.
pub(super) fn signed_in(body: &str, db: &DbSpec, args: &[&str]) -> ContainerCommand {
    ContainerCommand::new(script(body, args)).env("REDISCLI_AUTH", db.password.clone())
}

/// The users of the database, as lines of a configuration. They hold only a fingerprint of the
/// password, so no character in it can change their meaning.
pub(super) fn users(db: &DbSpec) -> String {
    let hash = hex::encode(Sha256::digest(db.password.expose()));
    let user = |name: &str| format!("user {name} on #{hash} ~* &* +@all");
    if db.username == "default" {
        user("default")
    } else {
        format!("{}\n{}", user("default"), user(&db.username))
    }
}

/// A container that runs `START` first. `command` is the image's own start, `files` are the values
/// that `START` writes to files.
pub(super) fn container(
    db: &DbSpec,
    image: String,
    user: &str,
    data: &str,
    command: Vec<String>,
    files: BTreeMap<String, Secret>,
) -> ContainerSpec {
    let mut start = script(START, &[user, data]);
    start.extend(command);
    ContainerSpec {
        name: db.name.clone(),
        image,
        env: files,
        command: Some(start),
        environment_id: db.environment_id.clone(),
        mounts: vec![Mount { source: db.volume.clone(), target: "/data".into(), read_only: false }],
        memory_mb: db.memory_mb,
        cpu_milli: db.cpu_milli,
        restart: true,
        ..Default::default()
    }
}

pub(super) fn url(db: &DbSpec) -> Secret {
    let mut url = Url::parse("redis://localhost").expect("this address is right");
    url.set_host(Some(&db.name)).expect("a container's name is a host name");
    url.set_port(Some(PORT)).expect("this address can have a port");
    set_login(&mut url, &db.username, &db.password).expect("this address can have a password");
    Secret::from(String::from(url))
}

pub(super) fn set_password(db: &DbSpec, new: &Secret) -> ContainerCommand {
    signed_in(SET_PASSWORD, db, &[&db.username]).env("PODNEST_NEW_PASSWORD", new.clone())
}

impl DatabaseEngine for Flavor {
    fn versions(&self) -> &'static [&'static str] {
        self.versions
    }

    fn port(&self) -> u16 {
        PORT
    }

    fn tls_port(&self) -> u16 {
        TLS_PORT
    }

    fn supports_tls(&self) -> bool {
        true
    }

    fn rules(&self) -> Option<Rules> {
        Some(Rules {
            kept: &[
                "port",
                "bind*",
                "protected_mode",
                "unixsocket*",
                "tls_*",
                "requirepass",
                "user",
                "aclfile",
                "rename_command",
                "include",
                "loadmodule",
                "dir",
                "dbfilename",
                "db_s3_object",
                "storage_provider",
                // Without it, a restart would lose the data, and so would a restore.
                "append_only",
                "appendonly",
                "appendfilename",
                "appenddirname",
                "daemonize",
                "supervised",
                "pidfile",
                "logfile",
                "syslog_*",
                "replicaof",
                "slaveof",
                "cluster_*",
            ],
            takes_short_names: false,
            whole: &[],
            fronts: &[],
        })
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        // The rest of the memory is for copies, which the server makes while it runs. Without a
        // limit of its own it would be killed instead of refusing new data.
        let mut config = format!(
            "port {PORT}\ndir /data\nappendonly yes\nappendfsync everysec\nsave \"\"\n\
             repl-diskless-sync-delay 0\nmaxmemory {}mb\n{}",
            db.memory_mb * 3 / 4,
            users(db),
        );
        let mut files = BTreeMap::new();
        if let Some(tls) = &db.tls {
            config.push_str(&format!(
                "\ntls-port {TLS_PORT}\ntls-auth-clients no\n\
                 tls-cert-file {CONFIG_FOLDER}/cert.pem\n\
                 tls-key-file {CONFIG_FOLDER}/key.pem\n\
                 tls-ca-cert-file {CONFIG_FOLDER}/cert.pem"
            ));
            files.insert("PODNEST_FILE_CERT".into(), Secret::from(&*tls.cert));
            files.insert("PODNEST_FILE_KEY".into(), tls.key.clone());
        }
        // The last one counts.
        for (name, value) in &db.options {
            config.push_str(&format!("\n{name} {value}"));
        }
        files.insert("PODNEST_FILE_CONFIG".into(), Secret::from(config));
        let command =
            ["docker-entrypoint.sh", self.server, &format!("{CONFIG_FOLDER}/database.conf")]
                .map(String::from)
                .into();
        let image = format!("{}:{}", self.image, db.version);
        Ok(container(db, image, self.user, "appendonly.aof", command, files))
    }

    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        signed_in(READY, db, &[])
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        signed_in(DUMP, db, &[])
    }

    fn dump_ending(&self) -> &'static str {
        "rdb"
    }

    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        signed_in(RESTORE, db, &[self.user, self.checker])
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        signed_in(CHECK, db, &[self.checker])
    }

    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        set_password(db, new)
    }

    fn url(&self, db: &DbSpec) -> Secret {
        url(db)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::{
        process::{Command, Output},
        sync::atomic::{AtomicU32, Ordering},
        thread::sleep,
        time::Duration,
    };

    use super::*;
    use crate::databases::{Tls, sample};

    pub fn docker(args: &[&str]) -> Output {
        Command::new("docker").args(args).output().unwrap()
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).trim().to_owned()
    }

    /// A real database with its own volume, both removed at the end. It restarts as Podnest's
    /// containers do.
    pub(in crate::databases) struct Container<'a> {
        engine: &'a dyn DatabaseEngine,
        pub name: String,
        volume: String,
    }

    impl<'a> Container<'a> {
        pub fn start(engine: &'a dyn DatabaseEngine, db: &DbSpec) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let next = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("podnest-test-db-{}-{next}", std::process::id());
            let volume = format!("{name}-data");
            let spec = engine.container(db).unwrap();
            let memory = format!("{}m", spec.memory_mb);
            let mut command = Command::new("docker");
            command.args(["run", "-d", "--restart", "unless-stopped", "--name", &name]);
            command.args(["--memory", &memory, "-v", &format!("{volume}:/data")]);
            command.args(["--security-opt", "no-new-privileges"]);
            command.args(["--cap-drop", "NET_RAW", "--cap-drop", "MKNOD"]);
            for (key, value) in &spec.env {
                command.arg("-e").arg(format!("{key}={}", value.expose()));
            }
            command.arg(&spec.image).args(spec.command.iter().flatten());
            let container = Self { engine, name, volume };
            let out = command.output().unwrap();
            assert!(out.status.success(), "{}", text(&out.stderr));
            container.wait(db);
            container
        }

        pub fn wait(&self, db: &DbSpec) {
            for _ in 0..240 {
                if self.run(&self.engine.ready(db), b"").status.success() {
                    return;
                }
                sleep(Duration::from_millis(250));
            }
            panic!("it did not start:\n{}", text(&docker(&["logs", &self.name]).stdout));
        }

        pub fn run(&self, command: &ContainerCommand, input: &[u8]) -> Output {
            crate::databases::exec(&self.name, command, input)
        }

        pub fn ok(&self, command: &ContainerCommand, input: &[u8]) -> Vec<u8> {
            let out = self.run(command, input);
            assert!(out.status.success(), "{}", text(&out.stderr));
            out.stdout
        }

        /// Asks over the network, as an app does. `login` is the arguments that say who asks.
        fn ask_as(&self, login: &[&str], words: &[&str]) -> String {
            let script = r#"exec redis-cli --no-auth-warning -h "$(hostname -i)" "$@""#;
            let mut command = vec!["exec", &self.name, "sh", "-c", script, "ask"];
            command.extend(login);
            command.extend(words);
            let out = docker(&command);
            text(&[out.stdout, out.stderr].concat())
        }

        pub fn ask(&self, password: &str, words: &[&str]) -> String {
            self.ask_as(&["-a", password], words)
        }

        /// What a shell script prints inside the container.
        fn shell(&self, script: &str) -> String {
            text(&docker(&["exec", &self.name, "sh", "-c", script]).stdout)
        }
    }

    impl Drop for Container<'_> {
        fn drop(&mut self) {
            docker(&["rm", "-f", "-v", &self.name]);
            docker(&["volume", "rm", "-f", &self.volume]);
        }
    }

    /// Text that does not get much smaller when compressed, so that it fills most of a copy.
    pub(in crate::databases) fn filler() -> String {
        (0..80_u32).map(|n| hex::encode(Sha256::digest(n.to_le_bytes()))).collect()
    }

    /// Cuts a copy off in the middle of the data.
    pub(in crate::databases) fn damaged(copy: &[u8]) -> &[u8] {
        &copy[..1000]
    }

    /// Everything Podnest does with a database: start, connect, restart, back up, restore, check
    /// and change the password.
    pub(in crate::databases) fn works(engine: &dyn DatabaseEngine, db: &DbSpec) {
        let password = db.password.expose();
        let container = Container::start(engine, db);
        let ask = |words: &[&str]| container.ask(password, words);

        // Apps connect with the picked username, or with the password alone.
        assert_eq!(ask(&["set", "order:1", "paid"]), "OK");
        let as_user = ["--user", db.username.as_str(), "--pass", password];
        assert_eq!(container.ask_as(&as_user, &["get", "order:1"]), "paid");
        assert!(container.ask_as(&[], &["get", "order:1"]).contains("NOAUTH"));
        // Kinds of data that are saved in their own ways.
        for words in [
            &["hset", "user:1", "name", "Ada"][..],
            &["rpush", "queue", "a", "b"],
            &["sadd", "tags", "x"],
            &["zadd", "board", "1", "ada"],
            &["xadd", "events", "*", "kind", "signup"],
            &["set", "session", "abc", "ex", "3600"],
            &["set", "big", &filler()],
        ] {
            ask(words);
        }
        assert_eq!(ask(&["dbsize"]), "8");

        // The data is still there after a restart, and after being killed.
        docker(&["restart", "-t", "10", &container.name]);
        container.wait(db);
        assert_eq!(ask(&["get", "order:1"]), "paid");
        sleep(Duration::from_millis(1500));
        docker(&["kill", &container.name]);
        docker(&["start", &container.name]);
        container.wait(db);
        if engine.supports_tls() {
            // Dragonfly, the only one without, saves once a minute instead.
            assert_eq!(ask(&["dbsize"]), "8");
        }

        let copy = container.ok(&engine.dump(db), b"");
        container.ok(&engine.check(db), b"");
        assert_eq!(ask(&["set", "order:1", "refunded"]), "OK");
        assert_eq!(ask(&["set", "newer", "1"]), "OK");

        // A damaged copy changes nothing.
        let damaged = container.run(&engine.restore(db), damaged(&copy));
        assert!(!damaged.status.success());
        assert_eq!(ask(&["get", "order:1"]), "refunded");

        // A good one brings back exactly what it holds, also right after a failed one.
        container.ok(&engine.restore(db), &copy);
        container.wait(db);
        assert_eq!(ask(&["get", "order:1"]), "paid");
        assert_eq!(ask(&["get", "newer"]), "");
        assert_eq!(ask(&["dbsize"]), "8");
        assert_eq!(ask(&["hget", "user:1", "name"]), "Ada");
        container.ok(&engine.check(db), b"");

        // The restored data is the saved data from now on.
        assert_eq!(ask(&["set", "after", "restore"]), "OK");
        docker(&["restart", "-t", "10", &container.name]);
        container.wait(db);
        assert_eq!(ask(&["dbsize"]), "9");

        let new = "n'e\"w \\ $1 %41";
        container.ok(&engine.set_password(db, &Secret::from(new)), b"");
        assert!(ask(&["dbsize"]).contains("AUTH"), "the old one is refused");
        assert_eq!(container.ask(new, &["dbsize"]), "9");
        let as_user = ["--user", db.username.as_str(), "--pass", new];
        assert_eq!(container.ask_as(&as_user, &["dbsize"]), "9");
        // Nothing but the new password counts as ready.
        assert!(!container.run(&engine.ready(db), b"").status.success());
        let changed = DbSpec { password: Secret::from(new), ..db.clone() };
        assert!(container.run(&engine.ready(&changed), b"").status.success());

        // The configuration cannot be changed by the database's user, and the server does not keep
        // the values it was written from.
        assert_eq!(container.shell("stat -c '%U %a' /etc/podnest"), "root 755");
        assert_eq!(container.shell("stat -c '%U %a' /etc/podnest/database.conf"), "root 640");
        let pid = container.ask(new, &["info", "server"]);
        let pid = pid.lines().find_map(|line| line.strip_prefix("process_id:")).unwrap().trim();
        let user = container.shell(&format!("stat -c %U /proc/{pid}"));
        let kept = format!(
            "setpriv --reuid={user} --regid={user} --clear-groups grep -c PODNEST /proc/{pid}/environ"
        );
        assert_eq!(container.shell(&kept), "0");
    }

    /// A failure says why, and never shows the password.
    pub(in crate::databases) fn explains_a_failure(engine: &dyn DatabaseEngine, db: &DbSpec) {
        let container = Container::start(engine, db);
        let wrong = DbSpec { password: Secret::from("not-the-password"), ..db.clone() };
        for command in [
            engine.dump(&wrong),
            engine.check(&wrong),
            engine.set_password(&wrong, &Secret::from("another-password")),
        ] {
            let out = container.run(&command, b"");
            assert!(!out.status.success());
            let said = format!("{}{}", text(&out.stdout), text(&out.stderr));
            assert!(said.contains("AUTH"), "{said}");
            assert!(!said.contains("not-the-password"), "{said}");
        }
    }

    /// A certificate that signs itself, only for these tests.
    fn certificate() -> Tls {
        let out = docker(&[
            "run",
            "--rm",
            "--entrypoint",
            "sh",
            "valkey/valkey:9-alpine",
            "-c",
            "openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=shop-db \
             -keyout /tmp/key -out /tmp/cert 2>/dev/null && cat /tmp/cert /tmp/key",
        ]);
        assert!(out.status.success(), "{}", text(&out.stderr));
        let both = String::from_utf8(out.stdout).unwrap();
        let (cert, key) = both.split_at(both.rfind("-----BEGIN").unwrap());
        Tls { cert: cert.into(), key: Secret::from(key) }
    }

    pub(in crate::databases) fn answers_with_tls_and_without(
        engine: &dyn DatabaseEngine,
        db: &DbSpec,
    ) {
        let db = DbSpec { tls: Some(certificate()), ..db.clone() };
        let password = db.password.expose();
        let container = Container::start(engine, &db);
        let tls_port = TLS_PORT.to_string();
        let secure = |words: &[&str]| {
            let login = ["-p", &tls_port, "--tls", "--insecure", "-a", password];
            container.ask_as(&login, words)
        };
        // The second round runs the start script again.
        for round in ["first", "after a restart"] {
            assert_eq!(secure(&["ping"]), "PONG", "{round}");
            assert_eq!(container.ask(password, &["ping"]), "PONG", "{round}");
            docker(&["restart", "-t", "10", &container.name]);
            container.wait(&db);
        }
        assert_eq!(container.shell("stat -c '%U %a' /etc/podnest/key.pem"), "root 640");
    }

    #[test]
    fn redis_works() {
        works(&REDIS, &DbSpec { username: "sh-op".into(), ..sample("8") });
    }

    #[test]
    fn older_redis_works_with_the_default_user() {
        works(&REDIS, &DbSpec { username: "default".into(), ..sample("7.2") });
    }

    #[test]
    fn redis_explains_a_failure() {
        explains_a_failure(&REDIS, &sample("8"));
    }

    #[test]
    fn redis_answers_with_tls_and_without() {
        answers_with_tls_and_without(&REDIS, &sample("8"));
    }

    #[test]
    fn no_secret_is_in_the_start_command() {
        let db =
            DbSpec { tls: Some(Tls { cert: "CERT".into(), key: "KEY".into() }), ..sample("8") };
        let spec = REDIS.container(&db).unwrap();
        assert_eq!(spec.image, "redis:8");
        assert_eq!(spec.mounts[0].source, "vol_1");
        assert_eq!(spec.mounts[0].target, "/data");
        assert!(spec.restart);
        let command = spec.command.unwrap().join(" ");
        assert!(!command.contains(db.password.expose()));
        let config = spec.env["PODNEST_FILE_CONFIG"].expose();
        assert!(!config.contains(db.password.expose()), "it holds a fingerprint only");
        assert!(config.contains("maxmemory 384mb"));
    }

    #[test]
    fn the_address_keeps_odd_characters() {
        assert_eq!(
            REDIS.url(&sample("8")).expose(),
            "redis://shop:p%2541s%27s%22%24w%2F%40%3A%23%3F@shop-db:6379"
        );
    }
}
