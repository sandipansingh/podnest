//! The SAML helper's container, with a real Docker. The image is a stand-in that opens the socket;
//! set `PODNEST_TEST_SAML_IMAGE` to use the real one, built from `helpers/saml`.

use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::Once,
    time::{Duration, Instant},
};

use podnest_core::{Config, new_id};
use podnest_db::{
    Db,
    entities::{sso_connections, teams},
    kinds::SsoKind,
    sea_orm::{ActiveModelTrait, EntityTrait, IntoActiveModel, Set, sea_query::Expr},
    testing::both,
};
use podnest_engine::saml::{Helper, socket};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

const STAND_IN: &str = "podnest-test-saml:stand-in";
/// Reads its socket's address as the real one does, and answers every request with "ok".
const DOCKERFILE: &str = r#"FROM node:24-alpine
USER node
CMD ["node", "-e", "const n = process.env.PODNEST_SAML_SOCKET; process.umask(0o117); try { require('fs').unlinkSync(n) } catch {} require('http').createServer((q, r) => r.end('ok')).listen(n); process.on('SIGTERM', () => process.exit())"]
"#;

fn docker(args: &[&str]) -> Result<String, String> {
    let out = Command::new("docker").args(args).output().expect("the docker command");
    match out.status.success() {
        true => Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned()),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
    }
}

fn image() -> String {
    if let Ok(image) = std::env::var("PODNEST_TEST_SAML_IMAGE") {
        return image;
    }
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("Dockerfile"), DOCKERFILE).unwrap();
        docker(&["build", "-q", "-t", STAND_IN, folder.path().to_str().unwrap()]).unwrap();
    });
    STAND_IN.into()
}

/// One install with its own folder and container. Dropping it removes both.
struct Install {
    name: String,
    folder: tempfile::TempDir,
}

impl Install {
    fn new() -> Self {
        let name = new_id("podnest-test-saml").replace('_', "-");
        Self { name, folder: tempfile::tempdir().unwrap() }
    }

    fn config(&self) -> Config {
        let folder = self.folder.path();
        Config {
            data_dir: folder.join("data"),
            database_url: String::new(),
            web_addr: "127.0.0.1:0".parse().unwrap(),
            engine_socket: folder.join("engine.sock"),
            caddy_socket: folder.join("caddy.sock"),
            ..Config::default()
        }
    }

    fn socket(&self) -> PathBuf {
        socket(&self.config())
    }

    fn helper(&self, image: &str) -> Helper {
        Helper::new(&self.name, image, &self.config()).unwrap()
    }

    fn inspect(&self, format: &str) -> Option<String> {
        docker(&["inspect", "--format", format, &self.name]).ok()
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        docker(&["rm", "-fv", &self.name]).ok();
    }
}

async fn connection(db: &Db, kind: SsoKind, enabled: bool) -> String {
    let team = teams::ActiveModel {
        id: Set(new_id("team")),
        name: Set("Team".into()),
        slug: Set(new_id("team")),
        require_sso: Set(false),
        ..Default::default()
    };
    let tx = db.begin_write().await.unwrap();
    let team = team.insert(&*tx).await.unwrap();
    let id = new_id("sso");
    let row = sso_connections::Model {
        id: id.clone(),
        team_id: team.id,
        kind,
        name: "Company".into(),
        settings_sealed: "v1:x".to_owned().into(),
        domains: serde_json::json!([]).into(),
        enabled,
    };
    sso_connections::Entity::insert(row.into_active_model()).exec(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn switch(db: &Db, enabled: bool) {
    let tx = db.begin_write().await.unwrap();
    sso_connections::Entity::update_many()
        .col_expr(sso_connections::Column::Enabled, Expr::value(enabled))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn ask(socket: &Path) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(socket).await?;
    stream.write_all(b"GET /health HTTP/1.0\r\n\r\n").await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    Ok(answer)
}

#[tokio::test]
async fn runs_only_while_a_saml_connection_is_on() {
    both(|db| async move {
        let install = Install::new();
        let helper = install.helper(&image());

        connection(&db, SsoKind::Oidc, true).await;
        connection(&db, SsoKind::Saml, false).await;
        helper.keep(&db).await.unwrap();
        assert_eq!(install.inspect("{{.Id}}"), None, "nobody uses SAML");

        switch(&db, true).await;
        helper.keep(&db).await.unwrap();
        // `keep` returns once it answers.
        assert!(ask(&install.socket()).await.unwrap().contains("200"));
        let first = install.inspect("{{.Id}}").unwrap();
        helper.keep(&db).await.unwrap();
        install.helper(&image()).keep(&db).await.unwrap();
        assert_eq!(install.inspect("{{.Id}}").unwrap(), first, "it is not started again");

        switch(&db, false).await;
        helper.keep(&db).await.unwrap();
        assert_eq!(install.inspect("{{.Id}}"), None);
        assert!(ask(&install.socket()).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn it_can_reach_nothing_but_its_socket() {
    let install = Install::new();
    std::fs::write(install.folder.path().join("engine.sock"), "not for the helper").unwrap();
    install.helper(&image()).start().await.unwrap();

    let is = |format: &str, value: &str| assert_eq!(install.inspect(format).unwrap(), value);
    is("{{.HostConfig.NetworkMode}}", "none");
    is("{{.HostConfig.ReadonlyRootfs}}", "true");
    is("{{.HostConfig.CapDrop}}", "[ALL]");
    is("{{.HostConfig.SecurityOpt}}", "[no-new-privileges]");
    is("{{.HostConfig.Memory}} {{.HostConfig.MemorySwap}}", "134217728 134217728");
    is("{{.HostConfig.RestartPolicy.Name}}", "unless-stopped");
    is("{{index .Config.Labels \"dev.podnest.part\"}}", "saml");
    // Apps carry this one, and repair looks after those.
    is("{{index .Config.Labels \"dev.podnest.managed\"}}", "");
    is("{{len .Mounts}}", "1");
    let seen = docker(&["exec", &install.name, "ls", "-A", "/run/podnest"]).unwrap();
    assert_eq!(seen, "saml.sock", "engine's own socket would give it control of Docker");
    let user = docker(&["exec", &install.name, "id", "-u"]).unwrap();
    assert_ne!(user, "0");
}

#[tokio::test]
async fn only_our_own_group_can_open_the_socket() {
    let install = Install::new();
    install.helper(&image()).start().await.unwrap();
    let socket = std::fs::metadata(install.socket()).unwrap();
    let folder = std::fs::metadata(install.socket().parent().unwrap()).unwrap();
    assert_eq!(socket.permissions().mode() & 0o777, 0o660);
    assert_eq!(folder.permissions().mode() & 0o777, 0o770);
    // web runs without extra rights, so it gets in through the group and not as root.
    let ours = std::fs::metadata(install.folder.path()).unwrap().gid();
    assert_eq!((socket.gid(), folder.gid()), (ours, ours));
}

#[tokio::test]
async fn repairs_what_is_broken() {
    let install = Install::new();
    let helper = install.helper(&image());
    helper.start().await.unwrap();
    let first = install.inspect("{{.Id}}").unwrap();

    // After a reboot, /run is empty and the container cannot start.
    docker(&["stop", "-t", "1", &install.name]).unwrap();
    std::fs::remove_dir_all(install.socket().parent().unwrap()).unwrap();
    helper.start().await.unwrap();
    assert!(ask(&install.socket()).await.is_ok());
    let second = install.inspect("{{.Id}}").unwrap();
    assert_ne!(second, first);

    // Podnest was updated, so the helper is too.
    let next = format!("{}:next", install.name);
    docker(&["tag", &image(), &next]).unwrap();
    install.helper(&next).start().await.unwrap();
    assert_eq!(install.inspect("{{.Config.Image}}").unwrap(), next);
    assert!(ask(&install.socket()).await.is_ok());
    drop(install);
    docker(&["rmi", &next]).unwrap();
}

#[tokio::test]
async fn says_why_it_does_not_start() {
    let install = Install::new();
    let error = install.helper("busybox:1.37").start().await.unwrap_err();
    assert!(format!("{error:?}").contains("SAML helper"), "{error:?}");
    assert_eq!(install.inspect("{{.Id}}"), None, "it does not stay half started");
}

#[tokio::test]
async fn does_not_touch_a_container_of_someone_else() {
    let install = Install::new();
    docker(&["run", "-d", "--name", &install.name, "busybox:1.37", "sleep", "60"]).unwrap();
    let id = install.inspect("{{.Id}}").unwrap();
    let helper = install.helper(&image());
    assert!(helper.start().await.is_err());
    helper.stop().await.unwrap();
    assert_eq!(install.inspect("{{.Id}}").unwrap(), id);
}

#[tokio::test]
async fn looking_returns_at_once_and_works_in_the_background() {
    both(|db| async move {
        let install = Install::new();
        connection(&db, SsoKind::Saml, true).await;
        let helper = install.helper(&image());
        let began = Instant::now();
        for _ in 0..5 {
            helper.look(&db);
        }
        assert!(began.elapsed() < Duration::from_millis(200));
        for _ in 0..100 {
            if ask(&install.socket()).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        panic!("it did not start");
    })
    .await;
}
