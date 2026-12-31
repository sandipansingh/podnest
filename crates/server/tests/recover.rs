//! `admin recovery-file` and `admin restore-server`, run as a real program: a server is lost, and
//! a new one gets everything back.

use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

use podnest_actions::{
    Action, Actor, Cx, Outcome,
    areas::{
        backups::{CreateBackup, CreatePlan, CreateStore, Fields, PODNEST},
        projects::CreateProject,
    },
    run,
    testing::Team,
};
use podnest_core::{Config, Secret, SecretBox};
use podnest_db::{
    Db, entities::projects, kinds::StoreKind, sea_orm::EntityTrait, testing::both_urls,
};
use podnest_engine::{Engine, backups::Backups, build::Builder, host::LocalHost, routes::Caddy};
use tokio_util::sync::CancellationToken;

struct Done {
    ok: bool,
    out: String,
    errors: String,
}

fn install(folder: &Path, url: Option<String>) -> Config {
    let data_dir = folder.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    Config {
        database_url: url.unwrap_or_else(|| format!("sqlite://{}/podnest.db", data_dir.display())),
        data_dir,
        caddy_socket: folder.join("caddy.sock"),
        ..Config::default()
    }
}

fn admin(config: &Config, command: &str, input: &str) -> Done {
    let mut program = Command::new(env!("CARGO_BIN_EXE_podnest-server"))
        .args(["admin", command])
        .env("PODNEST_DATA_DIR", &config.data_dir)
        .env("PODNEST_DATABASE_URL", &config.database_url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The program may end without reading it.
    program.stdin.take().unwrap().write_all(input.as_bytes()).ok();
    let done = program.wait_with_output().unwrap();
    Done {
        ok: done.status.success(),
        out: String::from_utf8(done.stdout).unwrap(),
        errors: String::from_utf8(done.stderr).unwrap(),
    }
}

async fn change<A: Action>(cx: &Cx, actor: &Actor, action: A) -> A::Output {
    match run(cx, actor, action).await.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn store(cx: &Cx, team: &Team, kind: StoreKind, settings: &[(&str, &str)]) -> String {
    let settings: Fields =
        settings.iter().map(|(name, text)| ((*name).into(), Some(Secret::from(*text)))).collect();
    let new = CreateStore::new(team.id.clone(), kind, "Far".into(), settings);
    change(cx, &team.owner, new).await.id
}

#[tokio::test]
async fn a_lost_server_comes_back() {
    both_urls(|url| async move {
        let folder = tempfile::tempdir().unwrap();
        let old = install(folder.path(), Some(url));
        let (mut cx, team) = Team::new(Db::connect(&old.database_url).await.unwrap()).await;
        cx.secrets = Arc::new(SecretBox::load_or_create(&old.key_file()).unwrap());

        let none = admin(&old, "recovery-file", "");
        assert!(!none.ok && none.out.is_empty(), "{}", none.out);
        assert!(none.errors.contains("outside this server"), "{}", none.errors);

        let s3 = [
            ("url", "https://s3.example.com"),
            ("bucket", "copies"),
            ("region", "eu"),
            ("access_key", "id"),
            ("secret_key", "very-secret"),
        ];
        let far = store(&cx, &team, StoreKind::S3, &s3).await;
        let plan = CreatePlan::new(PODNEST.into(), far, "0 3 * * *".into(), None, None, None);
        change(&cx, &team.owner, plan).await;
        change(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await;
        // The output is saved as a file, so nothing else may be in it.
        let made = admin(&old, "recovery-file", "");
        assert!(made.ok, "{}", made.errors);
        assert!(made.out.starts_with("# Podnest recovery file of "), "{}", made.out);
        assert!(made.out.trim_end().ends_with('}'), "{}", made.out);
        assert!(!made.errors.contains("very-secret"));

        // A real backup, in a folder that stands for the place far away.
        let places = folder.path().join("places");
        fs::create_dir_all(&places).unwrap();
        let near = [("folder", places.to_str().unwrap())];
        let near = store(&cx, &team, StoreKind::Local, &near).await;
        let backup = change(&cx, &team.owner, CreateBackup::new(PODNEST, &near)).await.id;
        let host = Arc::new(LocalHost::new("/var/run/docker.sock".into(), &old));
        let builder = Builder::new("podnest-test-recover", Duration::from_secs(1)).unwrap();
        let caddy = Caddy::new(old.caddy_socket.clone());
        let engine = Arc::new(Engine::new(cx, old.clone(), host, caddy, Arc::new(builder)));
        Backups::new(&engine).make(&backup, &CancellationToken::new()).await.unwrap();
        let start = made.out.find('{').unwrap();
        let mut file: serde_json::Value = serde_json::from_str(&made.out[start..]).unwrap();
        file["place"] = "local".into();
        file["settings"] = serde_json::json!({ "folder": places });
        let file = file.to_string();

        let used = admin(&old, "restore-server", &file);
        assert!(!used.ok, "{}", used.out);

        let folder = tempfile::tempdir().unwrap();
        let new = install(folder.path(), None);
        drop(Db::connect(&new.database_url).await.unwrap());
        let wrong = admin(&new, "restore-server", "hello");
        assert!(!wrong.ok && wrong.errors.contains("not a complete recovery file"));
        let done = admin(&new, "restore-server", &file);
        assert!(done.ok, "{}", done.errors);
        assert!(done.out.contains("Podnest has its data of "), "{}", done.out);
        let db = Db::connect(&new.database_url).await.unwrap();
        let rows = projects::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(rows.iter().map(|row| &*row.name).collect::<Vec<_>>(), ["Shop"]);
    })
    .await;
}
