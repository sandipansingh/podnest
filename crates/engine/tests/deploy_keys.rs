//! Private code over SSH, with a deploy key. They need Docker, Git and the program `ssh`.

mod ssh_git;
mod world;

use std::{fs, path::Path, time::Duration};

use podnest_actions::areas::{
    deploy_keys::{CreateDeployKey, DeployKey, ForgetHostKey, of},
    servers::Credentials,
    services::{ChangeService, SourceSpec},
};
use podnest_core::{Result, Secret};
use podnest_db::{
    entities::deploys,
    kinds::{DeployState, SourceKind},
    testing::both,
};
use podnest_engine::build::{Repository, SshKey, fetch, host_key, newest};
use podnest_integrations::network::{Reach, allow_this_machine};
use ssh_git::{SILENT, SshGit};
use world::{App, World, git, run};

/// A key and its public half.
fn new_key(server: &SshGit) -> (SshKey, String) {
    let Credentials { private_key, public_key, .. } = Credentials::generate().unwrap();
    (SshKey { private: private_key, host_key: server.host_key() }, public_key)
}

fn at(url: String, key: &SshKey) -> Repository {
    Repository { url: url.into(), key: Some(key.clone()) }
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> String {
    let error = result.unwrap_err();
    assert_eq!(error.code(), "invalid", "{error:?}");
    error.public_message()
}

/// A repository with two commits. Gives the older and the newer one.
fn repository(folder: &Path) -> (String, String) {
    fs::create_dir(folder).unwrap();
    git(folder, &["init", "-q", "-b", "main"]);
    let commit = |text: &str| {
        fs::write(folder.join("version"), text).unwrap();
        git(folder, &["add", "."]);
        git(folder, &["commit", "-q", "-m", text]);
        git(folder, &["rev-parse", "HEAD"])
    };
    (commit("one"), commit("two"))
}

#[test]
fn a_key_opens_a_repository_only_where_it_was_added() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let (first, latest) = repository(&dir.path().join("shop"));
        let server = SshGit::start(dir.path()).await;
        let (key, public) = new_key(&server);
        let shop = at(server.url("shop"), &key);
        let reach = Reach::new(true);

        let message = refused(newest(&shop, None, reach).await);
        assert!(message.contains("Add the public key"), "{message}");

        server.allow(&public);
        let found = newest(&shop, None, reach).await.unwrap();
        assert_eq!((&found.id, &*found.branch), (&latest, "main"));
        for (commit, version) in [(&latest, "two"), (&first, "one")] {
            let into = tempfile::tempdir().unwrap();
            fetch(&shop, commit, into.path(), reach, &[]).await.unwrap();
            assert_eq!(fs::read_to_string(into.path().join("version")).unwrap(), version);
            assert_eq!(fs::read_dir(into.path()).unwrap().count(), 1);
        }
        // No other key of this computer was shown to it.
        let public: String = public.split(' ').take(2).collect::<Vec<_>>().join(" ");
        assert_eq!(server.seen().keys.into_iter().collect::<Vec<_>>(), [public]);

        let missing = refused(newest(&at(server.url("other"), &key), None, reach).await);
        assert!(missing.contains("check the address"), "{missing}");
        let none = refused(newest(&Secret::from(server.url("shop")), None, reach).await);
        assert!(none.contains("needs a deploy key"), "{none}");
    });
}

#[test]
fn another_server_at_the_same_address_gets_nothing() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        repository(&dir.path().join("shop"));
        let server = SshGit::start(dir.path()).await;
        let (key, public) = new_key(&server);
        server.allow(&public);
        let url = server.url("shop").into();
        assert_eq!(host_key(&url, Reach::new(true)).await.unwrap(), server.host_key());
        // Asking for it signs in nowhere.
        assert!(server.seen().keys.is_empty());

        server.change_host_key(2);
        for reach in [Reach::new(true), Reach::new(false)] {
            let message = refused(newest(&at(server.url("shop"), &key), None, reach).await);
            assert!(message.contains("another key than before"), "{message}");
        }
        let seen = server.seen();
        assert!(seen.keys.is_empty() && seen.commands.is_empty(), "{:?}", seen.keys);
    });
}

#[test]
fn a_first_look_stays_out_of_the_servers_own_network() {
    run(async {
        for (url, first_team, because) in [
            ("git@0.0.0.0:a/b.git", true, "leads to this server itself"),
            ("ssh://git@169.254.169.254/a.git", true, "leads to this server itself"),
            ("git@10.0.0.5:a/b.git", false, "private network"),
        ] {
            let message = refused(host_key(&url.into(), Reach::new(first_team)).await);
            assert!(message.contains(because), "{url}: {message}");
        }
        // Something answers there, but it is no SSH server.
        allow_this_machine();
        let web = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = web.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = web.accept().await {
                let answer = b"HTTP/1.1 400 No\r\nConnection: close\r\n\r\n";
                let _ = tokio::io::AsyncWriteExt::write_all(&mut stream, answer).await;
            }
        });
        let url = format!("ssh://git@127.0.0.1:{port}/a.git").into();
        let message = refused(host_key(&url, Reach::new(true)).await);
        assert!(message.contains("does not speak SSH"), "{message}");
        assert!(!message.contains("HTTP"), "{message}");
    });
}

/// The programs that still talk to this server, with their numbers.
fn left(server: &SshGit) -> Vec<String> {
    let port = format!("Port={}", server.port);
    let all = fs::read_dir("/proc").unwrap().flatten().filter_map(|entry| {
        let line = fs::read(entry.path().join("cmdline")).ok()?;
        let line = String::from_utf8_lossy(&line).replace('\0', " ");
        line.contains(&port).then(|| format!("{}: {line}", entry.file_name().display()))
    });
    all.collect()
}

/// Git starts `ssh` through `sh`. Both would stay for as long as the server wants.
#[test]
fn no_ssh_is_left_when_the_time_is_over() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let server = SshGit::start(dir.path()).await;
        let (key, public) = new_key(&server);
        server.allow(&public);
        let shop = at(server.url(SILENT), &key);
        let commit = "a".repeat(40);
        let into = tempfile::tempdir().unwrap();
        for what in ["list", "fetch"] {
            let reach = Reach::new(true);
            let asked = async {
                if what == "list" {
                    newest(&shop, None, reach).await.map(drop)
                } else {
                    fetch(&shop, &commit, into.path(), reach, &[]).await.map(drop)
                }
            };
            let waits = async {
                while server.seen().commands.is_empty() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                assert!(!left(&server).is_empty(), "{what} uses another ssh");
            };
            tokio::select! {
                done = asked => panic!("{what} ended: {done:?}"),
                () = waits => {}
            }
            for _ in 0..50 {
                if left(&server).is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(left(&server), Vec::<String>::new(), "after {what}");
        }
    });
}

/// Whoever can push chooses these addresses.
#[test]
fn a_submodule_never_gets_the_key() {
    run(async {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = repository(&dir.path().join("secret"));
        let shop = dir.path().join("shop");
        repository(&shop);
        let (server, other) = (SshGit::start(dir.path()).await, SshGit::start(dir.path()).await);
        let (key, public) = new_key(&server);
        // As if the key opened more than the one repository.
        server.allow(&public);
        other.allow(&public);
        for url in [server.url("secret"), other.url("secret"), "../secret".to_owned()] {
            fs::write(
                shop.join(".gitmodules"),
                format!("[submodule \"lib\"]\n\tpath = lib\n\turl = {url}\n"),
            )
            .unwrap();
            git(&shop, &["add", ".gitmodules"]);
            let link = format!("160000,{first},lib");
            git(&shop, &["update-index", "--add", "--cacheinfo", &link]);
            git(&shop, &["commit", "-q", "--allow-empty", "-m", "lib"]);
            let commit = git(&shop, &["rev-parse", "HEAD"]);
            let into = tempfile::tempdir().unwrap();
            let shop = at(server.url("shop"), &key);
            let got = fetch(&shop, &commit, into.path(), Reach::new(true), &[]).await;
            let message = refused(got);
            assert!(message.contains("\"lib\""), "{url}: {message}");
            let commands = server.seen().commands;
            assert!(!commands.is_empty() && commands.iter().all(|one| one.contains("/shop'")));
            assert_eq!(other.seen().connections, 0, "{url}");
        }
    });
}

async fn source_to(world: &World, app: &App<'_>, repo: &str) {
    let mut source = SourceSpec::of(SourceKind::Git);
    source.repo = Some(repo.into());
    let mut change = ChangeService::new(&app.id);
    change.source = Some(source);
    world.act(change).await;
}

async fn key_of(world: &World, app: &App<'_>) -> DeployKey {
    of(world.cx.db.read(), &app.id).await.unwrap().unwrap()
}

fn why(deploy: &deploys::Model) -> &str {
    assert_eq!(deploy.state, DeployState::Failed, "{deploy:?}");
    deploy.reason.as_deref().unwrap_or_default()
}

#[test]
fn an_app_deploys_private_code_with_its_own_key() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.push_text("private");
        let server = SshGit::start(app.folder.parent().unwrap()).await;
        source_to(&world, &app, &server.url("shop")).await;

        let deploy = app.deploy().await;
        assert!(why(&deploy).contains("Make one in the settings"), "{deploy:?}");

        let made = world.act(CreateDeployKey { service_id: app.id.clone() }).await;
        let deploy = app.deploy().await;
        assert!(why(&deploy).contains("Add the public key"), "{deploy:?}");
        // It met the server already.
        assert_eq!(key_of(&world, &app).await.host_key, Some(server.host_key()));

        server.allow(&made.public_key);
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Ready, "{deploy:?}");
        assert_eq!(app.visit("/").await, (200, "private".to_owned()));
        let private = key_of(&world, &app).await.private(&world.cx, &app.id).unwrap();
        let secret = private.expose().lines().nth(1).unwrap();
        let log = world.log(&deploy.id).await.join("\n");
        assert!(!log.contains(secret) && !log.contains("PRIVATE KEY"), "{log}");

        // A new deploy, a day later, at a server that only looks the same.
        server.change_host_key(2);
        server.seen();
        let deploy = app.deploy().await;
        assert!(why(&deploy).contains("another key than before"), "{deploy:?}");
        assert!(server.seen().keys.is_empty());
        assert_eq!(app.visit("/").await.1, "private");
        world.act(ForgetHostKey { service_id: app.id.clone() }).await;
        assert_eq!(app.deploy().await.state, DeployState::Ready);

        // The key is not for what somebody else names later, even at the same host.
        source_to(&world, &app, &server.url("other")).await;
        server.seen();
        let deploy = app.deploy().await;
        assert!(why(&deploy).contains("has another address now"), "{deploy:?}");
        assert_eq!(server.seen().connections, 0);
    }));
}
