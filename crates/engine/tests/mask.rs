//! Hides the data of real databases. Everything a test makes is removed when it ends.

use std::{process::Command, sync::Arc, time::Duration};

use podnest_core::{Config, ContainerCommand, Secret, new_id};
use podnest_engine::{
    backups::Source,
    databases::OpenDatabase,
    host::{Host, LocalHost},
    previews::mask::{Rules, hide, size},
};
use podnest_integrations::{
    databases::{DatabaseEngine, DbSpec},
    open,
};
use tokio::time::sleep;

/// All that Podnest offers. Each has its own way to describe columns.
fn versions(engine: &str) -> &'static [&'static str] {
    open::<dyn DatabaseEngine>(engine, Default::default()).unwrap().versions()
}

struct Copy {
    source: Source,
    engine: &'static str,
}

impl Drop for Copy {
    fn drop(&mut self) {
        let name = &self.source.database.spec.name;
        let _ = Command::new("docker").args(["rm", "-f", "-v", name]).output();
        let _ = Command::new("docker").args(["volume", "rm", name]).output();
    }
}

impl Copy {
    async fn new(engine: &'static str, version: &str, sql: &str) -> Self {
        let open = open::<dyn DatabaseEngine>(engine, Default::default()).unwrap();
        let name = new_id("mask").replace('_', "-");
        let spec = DbSpec {
            environment_id: new_id("env"),
            version: version.into(),
            username: "shop_owner".into(),
            password: Secret::from("p%41s's\"$w"),
            database: "shop".into(),
            volume: name.clone(),
            name,
            memory_mb: 768,
            cpu_milli: None,
            tls: None,
            options: Default::default(),
        };
        let host = LocalHost::new("/var/run/docker.sock".into(), &Config::default());
        let mut container = open.container(&spec).unwrap();
        container.offline = true;
        host.pull_image(&container.image).await.unwrap();
        let ready = open.ready(&spec);
        let source = Source { host: Arc::new(host), database: OpenDatabase { engine: open, spec } };
        let copy = Self { source, engine };
        copy.source.host.start(&container).await.unwrap();
        for _ in 0..240 {
            let spec = &copy.source.database.spec;
            if copy.source.host.exec_with(&spec.name, &ready).await.is_ok_and(|o| o.exit_code == 0)
            {
                break;
            }
            sleep(Duration::from_millis(500)).await;
        }
        copy.sql(sql).await.unwrap();
        copy
    }

    async fn sql(&self, sql: &str) -> Result<String, String> {
        let spec = &self.source.database.spec;
        let args = match self.engine {
            "postgres" => {
                vec![
                    "psql",
                    "-XqAt",
                    "-v",
                    "ON_ERROR_STOP=1",
                    "-U",
                    "shop_owner",
                    "-c",
                    sql,
                    "shop",
                ]
            }
            client => vec![client, "-ushop_owner", "-N", "-B", "-e", sql, "shop"],
        };
        let command = ContainerCommand::new(args).env("MYSQL_PWD", spec.password.clone());
        let out = self.source.host.exec_with(&spec.name, &command).await.unwrap();
        let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
        if out.exit_code == 0 { Ok(text(&out.out)) } else { Err(text(&out.err)) }
    }

    async fn get(&self, sql: &str) -> String {
        self.sql(sql).await.unwrap()
    }

    async fn hide(&self, keep: &[&str], hidden: &[&str]) -> Result<(), String> {
        let [keep, hidden] =
            [keep, hidden].map(|list| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        let rules = Rules { keep: &keep, hide: &hidden };
        hide(&self.source, self.engine, rules).await.map_err(|error| error.public_message())
    }

    /// Removes them, because a number looked for later can stand in one by chance.
    async fn has_only_new_ids(&self) {
        let text = if self.engine == "postgres" { "id::text" } else { "CAST(id AS CHAR)" };
        let new = format!("SELECT count(DISTINCT id) FROM ids WHERE {text} NOT LIKE 'deadbeef%'");
        assert_eq!(self.get(&new).await, MANY.to_string());
        self.get("DROP TABLE ids").await;
    }

    /// Everything in it, to be read by people.
    async fn dump(&self) -> String {
        let spec = &self.source.database.spec;
        let args = match self.engine {
            "postgres" => {
                vec!["pg_dump", "-U", "shop_owner", "--inserts", "-b", "shop"]
            }
            "mysql" => vec!["mysqldump", "--no-tablespaces", "--hex-blob", "-ushop_owner", "shop"],
            _ => vec!["mariadb-dump", "--hex-blob", "-ushop_owner", "shop"],
        };
        let command = ContainerCommand::new(args).env("MYSQL_PWD", spec.password.clone());
        let out = self.source.host.exec_with(&spec.name, &command).await.unwrap();
        assert_eq!(out.exit_code, 0, "{}", String::from_utf8_lossy(&out.err));
        String::from_utf8(out.out).unwrap()
    }
}

/// Many, because a new one is random, and not every database takes each.
const MANY: usize = 300;

fn many_ids(kind: &str) -> String {
    let ids: Vec<_> = (0..MANY).map(|n| format!("('deadbeef-dead-4ead-8ead-{n:012}')")).collect();
    format!("CREATE TABLE ids (id {kind} PRIMARY KEY); INSERT INTO ids VALUES {};", ids.join(","))
}

const POSTGRES: &str = r#"
CREATE TYPE size AS ENUM ('small', 'large');
CREATE DOMAIN mail AS varchar(60) CHECK (VALUE <> 'x');
CREATE SCHEMA "odd ""one";
CREATE TABLE people (id bigserial PRIMARY KEY, mail mail NOT NULL UNIQUE, name varchar(8) NOT NULL,
    note text, more jsonb NOT NULL DEFAULT '{}', logs json[], extra json, born date, size size, tags text[], sizes size[],
    numbers int[], ip inet, photo bytea NOT NULL DEFAULT '', pay int, plan text, ok bool,
    made timestamptz DEFAULT '2026-05-04', small text GENERATED ALWAYS AS (lower(note)) STORED);
CREATE TABLE posts (id int, owner text REFERENCES people (mail), "Ti""tle" text);
CREATE TABLE "odd ""one"."t'able" (v text);
CREATE TABLE days (day date, v text) PARTITION BY RANGE (day);
CREATE TABLE days_all PARTITION OF days FOR VALUES FROM ('2020-01-01') TO ('2030-01-01');
CREATE TABLE elders (years int) INHERITS (people);
CREATE TABLE schema_migrations (version text); INSERT INTO schema_migrations VALUES ('Zebra0');
CREATE TABLE history (old text);
CREATE FUNCTION keep_old() RETURNS trigger LANGUAGE plpgsql AS
    'BEGIN INSERT INTO history VALUES (OLD.name); RETURN NEW; END';
CREATE TRIGGER keep_old AFTER UPDATE ON people FOR EACH ROW EXECUTE FUNCTION keep_old();
ALTER TABLE people ENABLE ALWAYS TRIGGER keep_old;
CREATE MATERIALIZED VIEW names AS SELECT name FROM people;
CREATE TYPE "odd ""one".uuid AS (word text);
CREATE TABLE links (token uuid PRIMARY KEY, sms_code int NOT NULL, pin numeric, mood "odd ""one".uuid);
CREATE TABLE clicks (link uuid REFERENCES links, others uuid[]);
INSERT INTO links VALUES ('deadbeef-dead-4ead-8ead-deadbeefdead', 868686, 4343, ROW('Zebra13'));
INSERT INTO clicks SELECT token, ARRAY[token] FROM links;
INSERT INTO people (mail, name, note, more, logs, extra, born, size, tags, sizes, numbers, ip, photo, pay, plan, ok)
    VALUES ('zebra1@shop.dev', 'Zebra2', 'Zebra3', '{"a": "Zebra4"}', '{"[7]"}', '"Zebra"', '1990-07-08', 'large',
    '{Zebra5}', '{small}', '{1,2}', '10.9.8.7', 'Zebra6', 4711, 'pro', true),
    ('b@c.de', '', NULL, '[]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '', 1, 'free', false);
INSERT INTO posts VALUES (1, 'zebra1@shop.dev', 'Zebra7'), (2, NULL, 'Zebra7');
INSERT INTO "odd ""one"."t'able" VALUES ('Zebra8');
INSERT INTO days VALUES ('2026-01-01', 'Zebra9');
INSERT INTO elders (mail, name, years) VALUES ('zebra10@shop.dev', 'Zebra11', 90);
SELECT lo_from_bytea(0, 'Zebra12');
"#;

#[tokio::test]
async fn nothing_personal_is_left_in_postgres() {
    for version in versions("postgres") {
        println!("postgres {version}");
        nothing_is_left_in_postgres(version).await;
    }
}

async fn nothing_is_left_in_postgres(version: &str) {
    let copy = Copy::new("postgres", version, &format!("{POSTGRES}{}", many_ids("uuid"))).await;
    assert!(size(&copy.source, "postgres").await.unwrap() > 1 << 20);
    copy.hide(&["people.plan"], &["people.pay"]).await.unwrap();
    copy.has_only_new_ids().await;
    let dump = copy.dump().await;
    // Only the kept list of migrations may hold one.
    assert_eq!(dump.to_lowercase().matches("zebra").count(), 1, "{dump}");
    assert!(
        !holds(&dump, "4711") && !dump.contains("10.9.8.7") && !dump.contains("1990-07"),
        "{dump}"
    );
    let rest =
        "SELECT id, size, sizes, numbers, plan, ok, more, born, tags, made::date, pay, name = ''
        FROM ONLY people ORDER BY id";
    assert_eq!(
        copy.get(rest).await,
        "1|large|{small}|{1,2}|pro|t|{}|1990-01-01|{}|2026-05-04||f\n\
         2||||free|f|{}|||2026-05-04||t"
    );
    assert!(
        !dump.contains("deadbeef") && !holds(&dump, "868686") && !holds(&dump, "4343"),
        "{dump}"
    );
    assert_eq!(copy.get("SELECT count(*) FROM links JOIN clicks ON link = token").await, "1");
    // What belonged together still does.
    let joined =
        "SELECT count(*) FROM posts JOIN people ON owner = mail WHERE mail LIKE 'x%@example.com'";
    assert_eq!(copy.get(joined).await, "1");
    assert_eq!(copy.get("SELECT count(DISTINCT \"Ti\"\"tle\") FROM posts").await, "1");
}

#[tokio::test]
async fn postgres_says_why_there_is_no_copy() {
    let copy = Copy::new(
        "postgres",
        versions("postgres")[0],
        "CREATE TABLE t (kind text CHECK (kind IN ('Zebra', 'b')));
        INSERT INTO t VALUES ('Zebra'); CREATE TABLE u (at point NOT NULL)",
    )
    .await;
    let error = copy.hide(&[], &[]).await.unwrap_err();
    assert!(error.contains("column u.at,"), "{error}");
    let error = copy.hide(&["u.*"], &[]).await.unwrap_err();
    assert!(error.contains("The table t ") && !error.contains("Zebra"), "{error}");
    copy.hide(&["u.*", "t.kind"], &[]).await.unwrap();
    copy.get("CREATE EXTENSION postgres_fdw; CREATE SERVER far FOREIGN DATA WRAPPER postgres_fdw")
        .await;
    let error = copy.hide(&["*"], &[]).await.unwrap_err();
    assert!(error.contains("another database"), "{error}");
}

/// Whether the number is in the dump as a value of its own. A new random ID can have it as a part.
fn holds(dump: &str, number: &str) -> bool {
    dump.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').any(|value| value == number)
}

const MYSQL: &str = r#"
CREATE TABLE people (id bigint AUTO_INCREMENT PRIMARY KEY, mail varchar(60) NOT NULL UNIQUE,
    name varchar(8) NOT NULL, note text, more json NOT NULL, extra json, thumb blob, born date, size enum('small', 'large'),
    code binary(16) UNIQUE, photo blob NOT NULL, place point, pay int, plan varchar(10), ok bool,
    old varchar(60) CHARACTER SET latin1,
    made datetime DEFAULT '2026-05-04', changed timestamp DEFAULT '2026-05-04' ON UPDATE CURRENT_TIMESTAMP,
    small varchar(80) GENERATED ALWAYS AS (lower(mail)) STORED);
CREATE TABLE posts (id int, owner varchar(60), `Ti``tle` text, FOREIGN KEY (owner) REFERENCES people (mail));
CREATE TABLE history (old text);
CREATE TRIGGER keep_old AFTER UPDATE ON people FOR EACH ROW INSERT INTO history VALUES (OLD.name);
CREATE TABLE schema_migrations (version text); INSERT INTO schema_migrations VALUES ('Zebra0');
CREATE VIEW names AS SELECT name FROM people;
INSERT INTO people (mail, name, note, more, extra, thumb, born, size, code, photo, place, pay, plan, ok, old) VALUES
    ('zebra1@shop.dev', 'Zebra2', 'Zebra3', '{"a": "Zebra4"}', '"Zebra"', 'Zebra', '1990-07-08', 'large', 'Zebra5',
    'Zebra6', POINT(1, 2), 4711, 'pro', true, 'Zebra9é'),
    ('b@c.de', '', NULL, '[]', NULL, NULL, NULL, NULL, NULL, '', NULL, 1, 'free', false, NULL);
INSERT INTO posts VALUES (1, 'zebra1@shop.dev', 'Zebra7'), (2, NULL, 'Zebra7');
"#;

async fn nothing_personal_is_left(engine: &'static str) {
    for version in versions(engine) {
        println!("{engine} {version}");
        nothing_is_left_in(engine, version).await;
    }
}

async fn nothing_is_left_in(engine: &'static str, version: &str) {
    let id = if engine == "mariadb" { "uuid" } else { "char(36)" };
    let links = format!(
        "CREATE TABLE links (token {id} PRIMARY KEY, sms_code int NOT NULL, pin bit(8), code int);
         CREATE TABLE clicks (link {id}, FOREIGN KEY (link) REFERENCES links (token));
         INSERT INTO links VALUES ('deadbeef-dead-4ead-8ead-deadbeefdead', 868686, 7, 4343);
         INSERT INTO clicks SELECT token FROM links;"
    );
    let copy = Copy::new(engine, version, &format!("{MYSQL}{links}{}", many_ids(id))).await;
    assert!(size(&copy.source, engine).await.unwrap() > 0);
    copy.hide(&["people.plan"], &["people.pay"]).await.unwrap();
    copy.has_only_new_ids().await;
    let dump = copy.dump().await;
    let hex = |text: &str| text.bytes().map(|b| format!("{b:02X}")).collect::<String>();
    assert_eq!(dump.to_lowercase().matches("zebra").count(), 1, "{dump}");
    assert!(
        !holds(&dump, "4711") && !dump.contains(&hex("Zebra")) && !dump.contains("1990-07"),
        "{dump}"
    );
    assert!(
        !dump.contains("deadbeef") && !holds(&dump, "868686") && !holds(&dump, "4343"),
        "{dump}"
    );
    assert_eq!(copy.get("SELECT count(*) FROM links JOIN clicks ON link = token").await, "1");
    assert_eq!(copy.get("SELECT sms_code, pin IS NULL, code FROM links").await, "0\t1\tNULL");
    let rest =
        "SELECT id, size, plan, ok, more, born, DATE(made), DATE(changed), pay, place, name = ''
        FROM people ORDER BY id";
    assert_eq!(
        copy.get(rest).await,
        "1\tlarge\tpro\t1\t{}\t1990-01-01\t2026-05-04\t2026-05-04\tNULL\tNULL\t0\n\
         2\tNULL\tfree\t0\t{}\tNULL\t2026-05-04\t2026-05-04\tNULL\tNULL\t1"
    );
    let joined =
        "SELECT count(*) FROM posts JOIN people ON owner = mail WHERE mail LIKE 'x%@example.com'";
    assert_eq!(copy.get(joined).await, "1");

    copy.get("CREATE TABLE t (kind text, CHECK (kind IN ('Zebra', 'b'))); INSERT INTO t VALUES ('Zebra')")
        .await;
    let error = copy.hide(&[], &[]).await.unwrap_err();
    assert!(error.contains("The table t ") && !error.contains("Zebra"), "{error}");
}

#[tokio::test]
async fn nothing_personal_is_left_in_mysql() {
    nothing_personal_is_left("mysql").await;
}

#[tokio::test]
async fn nothing_personal_is_left_in_mariadb() {
    nothing_personal_is_left("mariadb").await;
}
