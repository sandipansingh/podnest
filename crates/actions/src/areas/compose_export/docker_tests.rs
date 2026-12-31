//! Runs an export with the real `docker compose`, as a person does after leaving Podnest.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread::sleep,
    time::{Duration, Instant},
};

use podnest_core::Secret;
use podnest_db::{Db, sea_orm::EntityTrait};
use podnest_integrations::databases::DatabaseEngine;
use serde_json::json;

use super::{super::databases as database_area, database_rows, services, tests::Shop};

/// It breaks careless quoting.
const PASSWORD: &str = "p%41s \"$w/@:#?";

fn docker(args: &[&str]) {
    let out = Command::new("docker").args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

struct Folder {
    path: PathBuf,
    project: &'static str,
    /// Only on this server, like the ones Podnest builds.
    image: String,
}

impl Folder {
    fn compose(&self, args: &[&str]) -> Output {
        Command::new("docker")
            .args(["compose", "-p", self.project])
            .args(args)
            .current_dir(&self.path)
            .output()
            .unwrap()
    }

    /// Tries for a minute and a half, because a new database needs time.
    fn wait(&self, args: &[&str]) {
        let start = Instant::now();
        let last = loop {
            let out = self.compose(args);
            if out.status.success() {
                return;
            }
            if start.elapsed() > Duration::from_secs(90) {
                break out.stderr;
            }
            sleep(Duration::from_secs(1));
        };
        let logs = self.compose(&["logs", "--tail=20", args[2]]);
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        panic!("{args:?}: {}\n{}", text(&last), text(&logs.stdout));
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        self.compose(&["down", "-v", "--timeout=1"]);
        Command::new("docker").args(["rmi", &self.image]).output().unwrap();
    }
}

fn write(files: &super::Files, to: &Path) {
    for (path, text) in files {
        let path = to.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exported_project_runs_with_plain_docker_compose() {
    let engines =
        ["postgres", "mysql", "mariadb", "mongodb", "redis", "valkey", "keydb", "clickhouse"];
    runs("export-test", &engines).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs ghcr.io and docker.dragonflydb.io, which Podnest's older cloud machines block"]
async fn exported_databases_from_other_registries_run() {
    runs("export-test-others", &["dragonfly", "libsql"]).await;
}

/// Exports an app and these databases, starts them under the name `project`, and uses them.
async fn runs(project: &'static str, engines: &[&str]) {
    let folder = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/podnest.db", folder.path().display());
    let shop = Shop::new(Db::connect(&url).await.unwrap()).await;
    for engine in engines {
        shop.database(&format!("db {engine}"), engine).await;
    }
    let command = "echo \"$TEXT\" > /tmp/index.html && exec httpd -f -p $PORT -h /tmp";
    let settings = json!({ "port": 3000, "start_command": command });
    let image = format!("podnest-app/{project}:1");
    docker(&["pull", "-q", "busybox:1.37"]);
    docker(&["tag", "busybox:1.37", &image]);
    let web = shop.app("Web", Some(&image), settings).await;
    shop.var(super::ScopeType::Service, &web, "TEXT", "one $PORT", true).await;
    // Names that YAML or a terminal could take for something else.
    let odd =
        shop.app("123", Some(&image), json!({ "port": 3000, "start_command": command })).await;
    for name in ["TEXT", "TRUE", "HOME"] {
        shop.var(super::ScopeType::Service, &odd, name, "one $PORT", true).await;
    }

    let files = shop.export().await;
    write(&files, folder.path());
    let folder = Folder { path: folder.path().join("production"), project, image };
    // Without the values it says what is missing.
    let out = folder.compose(&["config"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("in .env"), "{out:?}");

    let value = |key: &str| {
        if !key.ends_with("_PASSWORD") { "'one $PORT'".into() } else { format!("'{PASSWORD}'") }
    };
    let env: String = files["production/.env.example"]
        .lines()
        .map(|line| match line.strip_suffix('=') {
            Some(key) if !line.starts_with('#') => format!("{key}={}\n", value(key)),
            _ => format!("{line}\n"),
        })
        .collect();
    fs::write(folder.path.join(".env"), env).unwrap();
    // The usual port may be taken on the computer of the test, so any free one is used.
    let file = folder.path.join("compose.yaml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        text.replace("127.0.0.1:8080:", "127.0.0.1::").replace("127.0.0.1:8081:", "127.0.0.1::"),
    )
    .unwrap();

    let up = folder.compose(&["up", "-d", "--quiet-pull"]);
    assert!(up.status.success(), "{}", String::from_utf8_lossy(&up.stderr));

    // Programs take the name 123 for an IP address, so that one asks itself.
    for (from, name) in [("123", "web"), ("123", "localhost")] {
        let page = format!("wget -qO- http://{name}:3000 | grep -Fx 'one $PORT'");
        folder.wait(&["exec", "-T", from, "sh", "-c", &page]);
    }
    let home = folder.compose(&["exec", "-T", "123", "sh", "-c", "echo $HOME $TRUE"]);
    assert_eq!(String::from_utf8_lossy(&home.stdout).trim(), "one $PORT one $PORT");

    let db = shop.cx.db.read();
    let mut checks = Vec::new();
    for row in database_rows::Entity::find().all(db).await.unwrap() {
        let service = services::Entity::find_by_id(&row.service_id).one(db).await.unwrap().unwrap();
        let engine =
            podnest_integrations::open::<dyn DatabaseEngine>(&row.engine, Default::default());
        let spec = database_area::spec(&service, &row, "", Secret::from(PASSWORD), None).unwrap();
        // It signs in as the person's user and reads the person's database.
        let check = engine.unwrap().check(&spec);
        let mut args = vec!["exec".to_owned(), "-T".to_owned()];
        for (name, value) in &check.env {
            args.extend(["-e".to_owned(), format!("{name}={}", value.expose())]);
        }
        args.push(service.slug);
        args.extend(check.args);
        checks.push(args);
    }
    assert_eq!(checks.len(), engines.len());
    let check_all = || {
        std::thread::scope(|scope| {
            for args in &checks {
                let args: Vec<_> = args.iter().map(String::as_str).collect();
                let folder = &folder;
                scope.spawn(move || folder.wait(&args));
            }
        });
    };
    check_all();
    // Everything also starts a second time, on the same data.
    assert!(folder.compose(&["restart", "--timeout=5"]).status.success());
    check_all();
}
