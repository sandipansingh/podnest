//! libSQL, a fork of SQLite that answers over HTTP, from the server image of its makers:
//! <https://github.com/tursodatabase/libsql/blob/main/docs/DOCKER.md>
//!
//! Its official clients sign in with a token and not with a name and password, so the address holds
//! a token. The server only holds the public half of a key that is made from the password. A new
//! password makes a new key, and the old token stops working. libSQL reads the key when it starts,
//! so a new password counts from the next start, which `engine` does right after `set_password`.
//! It has one database and no users, so `DbSpec::username` and `DbSpec::database` are not used.
//!
//! A restore needs about twice the size of the copy in memory, on top of what the server uses. With
//! less it fails and changes nothing.

use std::collections::BTreeMap;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use podnest_core::{ContainerCommand, ContainerSpec, Error, Mount, Result, Secret};
use sha2::{Digest, Sha256};
use url::Url;

use super::{DatabaseEngine, DbSpec};
use crate::{Label, Provider};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "libsql",
        name: "libSQL",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(LibSql)),
    }
}

struct LibSql;

const IMAGE: &str = "ghcr.io/tursodatabase/libsql-server";
const PORT: u16 = 8080;
/// The volume. The image's own user owns it.
const DATA: &str = "/var/lib/sqld";

/// The image's own start runs this as the database's user, never as root. It puts a restored copy
/// in place and starts the server.
const START: &str = r#"
set -e
cd /var/lib/sqld
if [ -d podnest-restore/ready ]; then
    rm -rf iku.db
    mv podnest-restore/ready iku.db
fi
rm -rf podnest-restore
exec docker-entrypoint.sh /bin/sqld
"#;

/// Sends one request to the server, with the arguments address, method, path and body, and the
/// token from `PODNEST_TOKEN`. The image has no curl. It prints the answer, and fails unless the server said 200.
const REQUEST: &str = r#"
use IO::Socket::INET;
my ($address, $method, $path, $body) = @ARGV;
my $token = $ENV{PODNEST_TOKEN} // "none";
$body //= "";
my $server = IO::Socket::INET->new(PeerAddr => $address) or die "The database does not answer.\n";
binmode $server;
binmode STDOUT;
print $server "$method $path HTTP/1.0\r\nHost: db\r\nAuthorization: Bearer $token\r\n",
    "Content-Type: application/json\r\nContent-Length: ", length($body), "\r\n\r\n", $body;
my $status = <$server> // "";
while (defined(my $line = <$server>)) { last if $line eq "\r\n" }
if ($status !~ m{^HTTP/\S+ 200 }) {
    print STDERR $status, <$server>;
    exit 1;
}
my $last = "";
while (my $line = <$server>) {
    print $line or die "The answer could not be written.\n";
    $last = $line;
}
close STDOUT or die "The answer could not be written.\n";
# A copy that was cut off does not end like this.
die "The copy is not whole.\n" if $path eq "/dump" && $last ne "COMMIT;\n";
"#;

/// The argument is the request's program. A restored copy that waits for the next
/// start counts as not ready.
const READY: &str = r#"
[ ! -d /var/lib/sqld/podnest-restore/ready ] || exit 1
exec perl -e "$1" 127.0.0.2:8080 POST /v2/pipeline \
    '{"requests":[{"type":"execute","stmt":{"sql":"SELECT 1"}},{"type":"close"}]}' > /dev/null
"#;

/// The argument is the request's program.
const DUMP: &str = r#"exec perl -e "$1" 127.0.0.1:8080 GET /dump"#;

/// Reads every row, and throws the result away.
const CHECK: &str = r#"exec perl -e "$1" 127.0.0.1:8080 GET /dump > /dev/null"#;

/// Loads the copy into a new database with a second server, which only this container can reach.
/// That takes memory, about twice the size of the copy. The old data is not touched until that
/// worked. Then it stops the server, Docker starts it again, and `START` puts the new database in
/// place. The stop waits a moment, so that this command ends before the container does. The
/// argument is the request's program.
const RESTORE: &str = r#"
exec gosu sqld bash -c '
    set -e
    folder=/var/lib/sqld/podnest-restore
    rm -rf "$folder"
    mkdir "$folder"
    cd "$folder"
    server=
    trap "[ -z \"\$server\" ] || kill \$server 2> /dev/null; rm -rf $folder/db $folder/dump.sql $folder/log" EXIT
    cat > dump.sql
    if [ "$(tail -n 1 dump.sql)" != "COMMIT;" ]; then
        echo "The copy is not whole." >&2
        exit 1
    fi
    sqld --db-path db --http-listen-addr 127.0.0.1:18080 --admin-listen-addr 127.0.0.1:19090 \
        --enable-namespaces --disable-default-namespace --disable-metrics > log 2>&1 &
    server=$!
    for attempt in $(seq 300); do
        (exec 3<> /dev/tcp/127.0.0.1/19090) 2> /dev/null && break
        kill -0 $server 2> /dev/null || { tail -n 5 log >&2; exit 1; }
        sleep 0.1
    done
    perl -e "$1" 127.0.0.1:19090 POST /v1/namespaces/default/create \
        "{\"dump_url\":\"file:$folder/dump.sql\"}" > /dev/null || {
        kill -0 $server 2> /dev/null ||
            echo "Loading the copy needs more memory than the database may use." >&2
        exit 1
    }
    kill $server
    wait $server || true
    server=
    mv db ready
    (sleep 1; kill 1) < /dev/null > /dev/null 2>&1 &
' restore "$1"
"#;

/// The key that signs this database's token.
fn key(db: &DbSpec) -> Ed25519KeyPair {
    let seed = Sha256::new()
        .chain_update(b"podnest-libsql\0")
        .chain_update(&db.name)
        .chain_update(b"\0")
        .chain_update(db.password.expose())
        .finalize();
    Ed25519KeyPair::from_seed_unchecked(&seed).expect("a SHA-256 is as long as a seed")
}

/// Lets its holder read and write. It does not end, but stops working with a new password.
fn token(db: &DbSpec) -> String {
    let part = |json: &str| BASE64_URL_SAFE_NO_PAD.encode(json);
    let signed = format!("{}.{}", part(r#"{"alg":"EdDSA","typ":"JWT"}"#), part(r#"{"a":"rw"}"#));
    let signature = key(db).sign(signed.as_bytes());
    format!("{signed}.{}", BASE64_URL_SAFE_NO_PAD.encode(signature))
}

fn script(script: &str, args: &[&str]) -> Vec<String> {
    ["sh", "-c", script, "podnest"].iter().chain(args).map(|&arg| arg.to_owned()).collect()
}

/// A script that sends requests with the token.
fn request(body: &str, db: &DbSpec) -> ContainerCommand {
    ContainerCommand::new(script(body, &[REQUEST])).env("PODNEST_TOKEN", token(db))
}

impl DatabaseEngine for LibSql {
    fn versions(&self) -> &'static [&'static str] {
        &["v0.24.33", "v0.24.32"]
    }

    fn port(&self) -> u16 {
        PORT
    }

    fn supports_tls(&self) -> bool {
        false
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        if db.tls.is_some() {
            return Err(Error::invalid("tls", "libSQL cannot answer with TLS."));
        }
        let public_key = BASE64_URL_SAFE_NO_PAD.encode(key(db).public_key());
        let env = BTreeMap::from([
            // Without this it also listens for copies of itself, and asks nobody who they are.
            ("SQLD_NODE".into(), Secret::from("standalone")),
            ("SQLD_AUTH_JWT_KEY".into(), Secret::from(public_key)),
        ]);
        Ok(ContainerSpec {
            name: db.name.clone(),
            image: format!("{IMAGE}:{}", db.version),
            env,
            command: Some(script(START, &[])),
            environment_id: db.environment_id.clone(),
            mounts: vec![Mount {
                source: db.volume.clone(),
                target: DATA.into(),
                read_only: false,
            }],
            memory_mb: db.memory_mb,
            cpu_milli: db.cpu_milli,
            restart: true,
            ..Default::default()
        })
    }

    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        request(READY, db)
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        request(DUMP, db)
    }

    fn dump_ending(&self) -> &'static str {
        "sql"
    }

    fn restore(&self, _: &DbSpec) -> ContainerCommand {
        ContainerCommand::new(script(RESTORE, &[REQUEST]))
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        request(CHECK, db)
    }

    /// Nothing in the running database changes: the next start reads the new key.
    fn set_password(&self, _: &DbSpec, _: &Secret) -> ContainerCommand {
        ContainerCommand::new(["true"])
    }

    fn url(&self, db: &DbSpec) -> Secret {
        let mut url = Url::parse("http://localhost").expect("this address is right");
        url.set_host(Some(&db.name)).expect("a container's name is a host name");
        url.set_port(Some(PORT)).expect("this address can have a port");
        url.query_pairs_mut().append_pair("authToken", &token(db));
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
    use crate::databases::{Tls, sample};

    fn db() -> DbSpec {
        sample("v0.24.33")
    }

    fn docker(args: &[&str]) -> Output {
        Command::new("docker").args(args).output().unwrap()
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).trim().to_owned()
    }

    /// A real libSQL with its own volume, both removed at the end.
    struct Container(String);

    impl Container {
        fn start(test: &str, db: &DbSpec) -> Self {
            let container = Self(format!("podnest-test-libsql-{}-{test}", std::process::id()));
            container.run_as(db);
            container
        }

        /// Starts it as Podnest does, on the volume that is already there, if any.
        fn run_as(&self, db: &DbSpec) {
            docker(&["rm", "-f", &self.0]);
            let spec = LibSql.container(db).unwrap();
            let mount = format!("{}-data:{}", self.0, spec.mounts[0].target);
            let memory = format!("{}m", spec.memory_mb);
            let mut command = Command::new("docker");
            command.args(["run", "-d", "--restart", "unless-stopped", "--name", &self.0]);
            command.args(["--memory", &memory, "-v", &mount]);
            command.args(["--security-opt", "no-new-privileges"]);
            command.args(["--cap-drop", "NET_RAW", "--cap-drop", "MKNOD"]);
            for (key, value) in &spec.env {
                command.arg("-e").arg(format!("{key}={}", value.expose()));
            }
            let out =
                command.arg(&spec.image).args(spec.command.iter().flatten()).output().unwrap();
            assert!(out.status.success(), "{}", text(&out.stderr));
            self.wait(db);
        }

        fn wait(&self, db: &DbSpec) {
            for _ in 0..240 {
                if self.run(&LibSql.ready(db), b"").status.success() {
                    return;
                }
                sleep(Duration::from_millis(250));
            }
            let out = docker(&["logs", &self.0]);
            panic!("it did not start:\n{}\n{}", text(&out.stdout), text(&out.stderr));
        }

        fn run(&self, command: &ContainerCommand, input: &[u8]) -> Output {
            let mut child = Command::new("docker")
                .args(["exec", "-i"])
                .args(command.env.iter().flat_map(|(name, value)| {
                    ["-e".to_owned(), format!("{name}={}", value.expose())]
                }))
                .arg(&self.0)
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
            assert!(out.status.success(), "{}", text(&out.stderr));
            out.stdout
        }

        /// Asks over the network with the token from an address, as an app does.
        fn ask(&self, url: &Secret, sql: &str) -> Result<String, String> {
            let url = Url::parse(url.expose()).unwrap();
            let token = url.query_pairs().find(|(name, _)| name == "authToken").unwrap().1;
            let body = serde_json::json!({"requests": [
                {"type": "execute", "stmt": {"sql": sql}},
                {"type": "close"},
            ]});
            let script = r#"exec perl -e "$1" "$(hostname -i):8080" POST /v2/pipeline "$2""#;
            let command =
                ContainerCommand::new(super::script(script, &[REQUEST, &body.to_string()]))
                    .env("PODNEST_TOKEN", &*token);
            let out = self.run(&command, b"");
            if !out.status.success() {
                return Err(text(&out.stderr));
            }
            let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let first = &answer["results"][0];
            if first["type"] != "ok" {
                return Err(first["error"]["message"].as_str().unwrap().to_owned());
            }
            let rows = &first["response"]["result"]["rows"];
            Ok(rows[0][0]["value"].as_str().unwrap_or_default().to_owned())
        }
    }

    impl Drop for Container {
        fn drop(&mut self) {
            docker(&["rm", "-f", "-v", &self.0]);
            docker(&["volume", "rm", "-f", &format!("{}-data", self.0)]);
        }
    }

    #[test]
    #[ignore = "needs ghcr.io, which Podnest's older cloud machines block"]
    fn libsql_works() {
        let db = db();
        let container = Container::start("works", &db);
        let url = LibSql.url(&db);
        let query = |sql: &str| container.ask(&url, sql).unwrap();

        query("CREATE TABLE orders (id integer PRIMARY KEY AUTOINCREMENT, note text, raw blob)");
        query("CREATE TABLE log (id int)");
        query("CREATE TRIGGER t AFTER INSERT ON orders BEGIN INSERT INTO log VALUES (new.id); END");
        query("CREATE VIEW notes AS SELECT note FROM orders");
        query("CREATE INDEX by_note ON orders (note)");
        query("CREATE VIRTUAL TABLE search USING fts5(body)");
        query("INSERT INTO search VALUES ('hello world')");
        let odd = "a'; b\n\"é😀\r\t\\ COMMIT;";
        let note = format!(
            "INSERT INTO orders (note, raw) VALUES ('{}', x'0001ff')",
            odd.replace('\'', "''")
        );
        query(&note);
        // Enough rows that the copy does not fit in one request or buffer.
        query(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30000) \
             INSERT INTO orders (note) SELECT hex(randomblob(100)) FROM n",
        );

        // The data is still there after a restart.
        docker(&["restart", "-t", "10", &container.0]);
        container.wait(&db);
        assert_eq!(query("SELECT count(*) FROM orders"), "30001");

        let copy = container.ok(&LibSql.dump(&db), b"");
        assert!(copy.len() > 5 << 20, "{}", copy.len());
        query("DELETE FROM orders WHERE id > 1");
        query("CREATE TABLE newer (id int)");

        // A damaged or empty copy changes nothing.
        for damaged in [&copy[..copy.len() / 2], b"", b"nonsense;\nCOMMIT;\n"] {
            let out = container.run(&LibSql.restore(&db), damaged);
            assert!(!out.status.success());
            assert_eq!(query("SELECT count(*) FROM orders"), "1");
        }

        // A good one brings back exactly what it holds.
        container.ok(&LibSql.restore(&db), &copy);
        container.wait(&db);
        assert_eq!(query("SELECT count(*) FROM orders"), "30001");
        assert_eq!(query("SELECT count(*) FROM sqlite_master WHERE name = 'newer'"), "0");
        assert_eq!(query("SELECT note FROM orders WHERE id = 1"), odd);
        assert_eq!(query("SELECT hex(raw) FROM orders WHERE id = 1"), "0001FF");
        assert_eq!(query("SELECT count(*) FROM search WHERE search MATCH 'hello'"), "1");
        // The trigger, the view and the numbering came along.
        query("INSERT INTO orders (note) VALUES ('new')");
        assert_eq!(query("SELECT count(*) FROM log"), "30002");
        assert_eq!(query("SELECT max(id) FROM orders"), "30002");
        assert_eq!(query("SELECT count(*) FROM notes"), "30002");
        container.ok(&LibSql.check(&db), b"");

        // It also survives the next start.
        docker(&["restart", "-t", "10", &container.0]);
        container.wait(&db);
        assert_eq!(query("SELECT count(*) FROM orders"), "30002");

        // A new password, as `engine` gives it: the command, then a new container.
        let new = Secret::from("n'e\"w\\ $1");
        container.ok(&LibSql.set_password(&db, &new), b"");
        let changed = DbSpec { password: new, ..db.clone() };
        container.run_as(&changed);
        assert!(container.ask(&url, "SELECT 1").is_err(), "the old token still works");
        let count = container.ask(&LibSql.url(&changed), "SELECT count(*) FROM orders");
        assert_eq!(count.unwrap(), "30002");
    }

    #[test]
    #[ignore = "needs ghcr.io, which Podnest's older cloud machines block"]
    fn libsql_explains_a_failure() {
        let db = db();
        let container = Container::start("fails", &db);
        let wrong = DbSpec { password: Secret::from("not-it"), ..db.clone() };
        for command in [LibSql.ready(&wrong), LibSql.dump(&wrong), LibSql.check(&wrong)] {
            let out = container.run(&command, b"");
            assert!(!out.status.success());
            let said = text(&out.stderr);
            assert!(said.contains("401"), "{said}");
            assert!(!said.contains(&token(&wrong)), "{said}");
        }
    }

    #[test]
    fn no_secret_is_in_the_container() {
        let db = db();
        let spec = LibSql.container(&db).unwrap();
        assert_eq!(spec.image, "ghcr.io/tursodatabase/libsql-server:v0.24.33");
        assert_eq!(spec.mounts[0].source, "vol_1");
        assert!(spec.restart);
        let all = format!(
            "{}{}",
            spec.command.unwrap().join(" "),
            spec.env.values().map(|value| value.expose()).collect::<String>()
        );
        assert!(!all.contains(db.password.expose()));
        assert!(!all.contains(&token(&db)));
    }

    #[test]
    fn tls_is_refused() {
        let tls = Tls { cert: "CERT".into(), key: "KEY".into() };
        let error = LibSql.container(&DbSpec { tls: Some(tls), ..db() }).unwrap_err();
        assert!(matches!(error, Error::Invalid { .. }), "{error}");
        assert!(!LibSql.supports_tls());
    }

    #[test]
    fn the_address_holds_a_token_and_no_password() {
        let url = LibSql.url(&db());
        let url = url.expose();
        assert!(url.starts_with("http://shop-db:8080/?authToken=ey"), "{url}");
        assert!(!url.contains("p%41s"));
        assert_eq!(url, LibSql.url(&db()).expose(), "the same every time");
        let other = DbSpec { password: Secret::from("other"), ..db() };
        assert_ne!(url, LibSql.url(&other).expose());
    }
}
