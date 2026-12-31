//! A push deploys: from the message of a Git host, through `web` and the queue, to a visitor's
//! answer. A stand-in takes the place of each host, and only gives out code for the right token.
//! They need Docker.

mod world;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rsa::KeySize,
    signature::RsaKeyPair,
};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, Method, Request, StatusCode, Uri, header::AUTHORIZATION},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use podnest_actions::areas::{
    deploys::Rollback,
    services::{ChangeService, SourceSpec},
};
use podnest_api::EngineClient;
use podnest_core::new_id;
use podnest_db::{
    entities::{audit_events, connections, deploys, jobs},
    kinds::{ConnectionKind, DeployState, DeployTrigger, SourceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::{io::AsyncWriteExt, net::TcpListener, process::Command};
use tower::ServiceExt;
use world::{App, World, docker, git, run};

/// What the stand-in wants to see before it gives out code.
const TOKEN: &str = "ghs-Token_4711";
const HOOK_SECRET: &str = "s3cret-of-the-hook";

static KEY: LazyLock<String> = LazyLock::new(|| {
    let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
    let der = AsDer::<Pkcs8V1Der>::as_der(&key).unwrap();
    let text = BASE64_STANDARD.encode(der.as_ref());
    format!("-----BEGIN PRIVATE KEY-----\n{text}\n-----END PRIVATE KEY-----\n")
});

/// A Git host with one private repository, whose name there is `acme/<folder>`.
struct Host {
    address: String,
    down: Arc<AtomicBool>,
}

#[derive(Clone)]
struct Serves {
    root: PathBuf,
    down: Arc<AtomicBool>,
}

impl Host {
    async fn start(app: &App<'_>) -> Self {
        podnest_integrations::network::allow_this_machine();
        let down = Arc::new(AtomicBool::new(false));
        let root = app.folder.parent().unwrap().to_owned();
        let router = Router::new().fallback(answer).with_state(Serves { root, down: down.clone() });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { address, down }
    }
}

async fn answer(
    State(serves): State<Serves>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if serves.down.load(Ordering::Relaxed) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    // What GitHub needs before it gives out a token. All other hosts have one from the start.
    let path = uri.path();
    if path.starts_with("/api/v3/repos/") && path.ends_with("/installation") {
        return axum::Json(json!({ "id": 7 })).into_response();
    }
    if path == "/api/v3/app/installations/7/access_tokens" {
        return axum::Json(json!({ "token": TOKEN })).into_response();
    }
    let login = headers.get(AUTHORIZATION).and_then(|value| value.to_str().ok());
    let login = login.and_then(|login| BASE64_STANDARD.decode(login.strip_prefix("Basic ")?).ok());
    let known = login.is_some_and(|login| login.ends_with(format!(":{TOKEN}").as_bytes()));
    if !known && !path.starts_with("/public/") {
        let ask = [("www-authenticate", "Basic realm=\"private\"")];
        return (StatusCode::UNAUTHORIZED, ask).into_response();
    }
    // `/acme/shop.git/info/refs`, or `/acme/_git/shop/info/refs` at Azure DevOps.
    let path = path
        .trim_start_matches("/public/")
        .trim_start_matches("/acme/")
        .trim_start_matches("_git/");
    let (name, rest) = path.split_once('/').unwrap();
    let folder = format!("/{}/.git/{rest}", name.trim_end_matches(".git"));
    backend(&serves.root, &folder, method, &uri, &headers, &body).await
}

/// The program that Git ships for serving repositories over HTTP.
async fn backend(
    root: &Path,
    path: &str,
    method: Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Response {
    let header = |name: &str| headers.get(name).map_or("", |value| value.to_str().unwrap());
    let mut program = Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REQUEST_METHOD", method.as_str())
        .env("PATH_INFO", path)
        .env("QUERY_STRING", uri.query().unwrap_or_default())
        .env("CONTENT_TYPE", header("content-type"))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
        .env("GIT_PROTOCOL", header("git-protocol"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    program.stdin.take().unwrap().write_all(body).await.unwrap();
    let out = program.wait_with_output().await.unwrap().stdout;
    let end = out.windows(4).position(|part| part == b"\r\n\r\n").unwrap();
    let mut answer = Response::builder();
    for line in std::str::from_utf8(&out[..end]).unwrap().lines() {
        let (name, value) = line.split_once(": ").unwrap();
        answer = match name {
            "Status" => answer.status(&value[..3]),
            _ => answer.header(name, value),
        };
    }
    answer.body(Body::from(out[end + 4..].to_vec())).unwrap()
}

fn sign(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// The settings of a connection to the stand-in.
fn settings(provider: &str, host: &Host, repo: &str) -> Value {
    let url = &host.address;
    let mut settings = match provider {
        "github" => json!({ "url": url, "app_id": "4711", "private_key": *KEY }),
        "plain" => json!({ "url": format!("{url}/{repo}.git"), "password": TOKEN }),
        "gitlab" | "gitea" | "forgejo" => json!({ "url": url, "token": TOKEN }),
        "azure_devops" => json!({ "url": url, "token": TOKEN }),
        "bitbucket" => json!({ "url": url, "email": "ada@acme.test", "api_token": TOKEN }),
        _ => panic!("no stand-in for {provider}"),
    };
    settings["hook_secret"] = json!(HOOK_SECRET);
    settings
}

/// The message of each host, cut to what counts, as in their own docs.
fn message(provider: &str, secret: &str, repo: &str, branch: &str, commit: &str) -> Sent {
    let name = format!("refs/heads/{branch}");
    let head = json!({ "id": commit, "message": "from the push", "author": { "name": "Ada" } });
    let common = json!({
        "ref": name, "after": commit, "repository": { "full_name": repo }, "head_commit": head,
    });
    let body = match provider {
        "github" | "plain" | "gitea" | "forgejo" => common,
        "gitlab" => json!({
            "object_kind": "push", "ref": name, "checkout_sha": commit,
            "project": { "path_with_namespace": repo }, "commits": [head],
        }),
        "azure_devops" => {
            let (project, repo) = repo.split_once('/').unwrap();
            json!({ "eventType": "git.push", "resource": {
                "refUpdates": [{ "name": name, "newObjectId": commit }],
                "repository": { "name": repo, "project": { "name": project } },
                "commits": [{ "commitId": commit, "comment": "from the push" }],
            }})
        }
        "bitbucket" => json!({
            "repository": { "full_name": repo },
            "push": { "changes": [{ "new": {
                "type": "branch", "name": branch,
                "target": { "hash": commit, "message": "from the push\n" },
            }}]},
        }),
        _ => panic!("no message of {provider}"),
    };
    let body = body.to_string();
    let signature = sign(secret, &body);
    let headers = match provider {
        "github" => vec![
            ("x-github-event", "push".to_owned()),
            ("x-github-hook-installation-target-id", "4711".to_owned()),
            ("x-hub-signature-256", format!("sha256={signature}")),
        ],
        "plain" => vec![("x-hub-signature-256", format!("sha256={signature}"))],
        "gitlab" => vec![("x-gitlab-token", secret.to_owned())],
        "gitea" => vec![("x-gitea-event", "push".into()), ("x-gitea-signature", signature)],
        "forgejo" => vec![("x-forgejo-event", "push".into()), ("x-forgejo-signature", signature)],
        "azure_devops" => {
            let login = BASE64_STANDARD.encode(format!("podnest:{secret}"));
            vec![("authorization", format!("Basic {login}"))]
        }
        "bitbucket" => vec![
            ("x-event-key", "repo:push".to_owned()),
            ("x-hub-signature", format!("sha256={signature}")),
        ],
        _ => panic!("no message of {provider}"),
    };
    Sent { headers, body }
}

struct Sent {
    headers: Vec<(&'static str, String)>,
    body: String,
}

/// An app whose private code is at the stand-in of a Git host.
struct Shop<'a> {
    world: &'a World,
    app: App<'a>,
    host: Host,
    provider: &'static str,
    connection: String,
    repo: String,
}

impl<'a> Shop<'a> {
    async fn new(world: &'a World, provider: &'static str) -> Self {
        let app = world.app("shop").await;
        let repo = "acme/shop".to_owned();
        let host = Host::start(&app).await;
        // Not with the action, because that refuses the address of this machine.
        let connection = new_id("con");
        let plain = settings(provider, &host, &repo).to_string();
        let place = format!("connections:{connection}");
        let row = connections::ActiveModel {
            id: Set(connection.clone()),
            team_id: Set(world.team.id.clone()),
            kind: Set(ConnectionKind::Git),
            provider: Set(provider.into()),
            name: Set(provider.into()),
            settings_sealed: Set(world.cx.secrets.seal(plain.as_bytes(), &place).unwrap().into()),
            status: Set("unchecked".into()),
        };
        let tx = world.cx.db.begin_write().await.unwrap();
        connections::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let kind = if provider == "github" { SourceKind::Github } else { SourceKind::Git };
        let mut source = SourceSpec::of(kind);
        source.connection_id = Some(connection.clone());
        source.repo = Some(repo.clone());
        source.branch = Some("main".into());
        let mut change = ChangeService::new(&app.id);
        change.source = Some(source);
        world.act(change).await;
        // So that the images are removed with the world.
        let images = app.folder.parent().unwrap().join("images").join(&app.id);
        fs::create_dir_all(images).unwrap();
        Self { world, app, host, provider, connection, repo }
    }

    fn message(&self, branch: &str, commit: &str) -> Sent {
        message(self.provider, HOOK_SECRET, &self.repo, branch, commit)
    }

    /// Sends a message to `web`, and gives its answer.
    async fn send(&self, message: Sent) -> (u16, Value) {
        let path = match self.provider {
            "github" => "github".to_owned(),
            _ => format!("git/{}", self.connection),
        };
        let mut request = Request::post(format!("/api/v1/hooks/{path}"))
            .header("content-type", "application/json");
        for (name, value) in message.headers {
            request = request.header(name, value);
        }
        // Nobody listens at this address. The test does the work of `engine` itself.
        let engine = EngineClient::new(&self.world.config.engine_socket);
        let web = podnest_api::app(self.world.cx.clone(), engine, &self.world.config).0;
        let answer = web.oneshot(request.body(Body::from(message.body)).unwrap()).await.unwrap();
        let status = answer.status().as_u16();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    /// The host tells about a commit, and all work that is due gets done.
    async fn pushed(&self, commit: &str) {
        let answer = self.send(self.message("main", commit)).await;
        assert_eq!(answer, (200, json!({ "accepted": true })));
        self.world.finish().await;
    }

    async fn deploys(&self) -> Vec<deploys::Model> {
        deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&self.app.id))
            .order_by_asc(deploys::Column::Number)
            .all(self.world.cx.db.read())
            .await
            .unwrap()
    }

    /// Waits until visitors get this. Right after a change, Caddy may still be making the
    /// certificate of a new site, or answer once more with the old version.
    async fn shows(&self, path: &str, text: &str) {
        let (start, host) = (std::time::Instant::now(), "shop.apps.test");
        loop {
            let answer = self.world.visit(host, path).await;
            if answer.as_ref().is_ok_and(|answer| *answer == (200, text.to_owned())) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "not {text}: {answer:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Lets all the time pass in which Podnest looks again.
    async fn wait(&self) {
        for _ in 0..6 {
            self.world.team.clock.advance(Duration::from_secs(300));
            self.world.finish().await;
        }
    }
}

async fn deploys_a_push(provider: &'static str) {
    let world = World::new().await;
    let shop = Shop::new(&world, provider).await;
    let commit = shop.app.push_text("version one");
    // The same message twice, as hosts do when an answer got lost.
    for _ in 0..2 {
        let answer = shop.send(shop.message("main", &commit)).await;
        assert_eq!(answer, (200, json!({ "accepted": true })));
    }
    world.finish().await;
    let all = shop.deploys().await;
    let [deploy] = &all[..] else { panic!("not one deploy: {all:?}") };
    let log = world.log(&deploy.id).await.join("\n");
    assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{log}", deploy.reason);
    assert_eq!(deploy.trigger, DeployTrigger::Push);
    assert_eq!(deploy.commit_sha.as_deref(), Some(&*commit));
    shop.shows("/", "version one").await;

    // It also counts once if it comes again after the deploy.
    shop.pushed(&commit).await;
    assert_eq!(shop.deploys().await.len(), 1);

    // The token is nowhere to be seen.
    let kept = format!(
        "{log}\n{deploy:?}\n{}\n{}\n{}\n{:?}\n{:?}",
        docker(&["inspect", &deploy.id]),
        docker(&["history", "--no-trunc", &image_of(&deploy.id)]),
        docker(&["exec", &deploy.id, "sh", "-c", "env; ls -aR /app; cat /app/Dockerfile"]),
        jobs::Entity::find().all(world.cx.db.read()).await.unwrap(),
        audit_events::Entity::find().all(world.cx.db.read()).await.unwrap(),
    );
    let encoded = BASE64_STANDARD.encode(format!("git:{TOKEN}"));
    for secret in [TOKEN, HOOK_SECRET, &encoded] {
        assert!(!kept.contains(secret), "{secret} is in: {kept}");
    }

    // Someone else's message changes nothing.
    let next = shop.app.push_text("version two");
    let forged = message(provider, "a guess", &shop.repo, "main", &next);
    let (status, answer) = shop.send(forged).await;
    assert_eq!((status, &answer["error"]["code"]), (400, &json!("invalid")), "{answer}");
    world.finish().await;
    assert_eq!(shop.deploys().await.len(), 1);
    // A push to another branch neither. Two hosts tell about several branches in one message, so
    // there Podnest looks at the service's own branch as well.
    let several = ["azure_devops", "bitbucket"].contains(&provider);
    let (status, answer) = shop.send(shop.message("next", &next)).await;
    assert_eq!((status, answer), (200, json!({ "accepted": several })));

    shop.pushed(&next).await;
    let all = shop.deploys().await;
    let last = all.last().unwrap();
    let log = world.log(&last.id).await.join("\n");
    assert_eq!((all.len(), last.state), (2, DeployState::Ready), "{all:?}\n{log}");
    shop.shows("/", "version two").await;
}

fn image_of(container: &str) -> String {
    docker(&["inspect", "-f", "{{.Image}}", container])
}

#[test]
fn github_deploys_a_push() {
    run(deploys_a_push("github"));
}

#[test]
fn any_git_address_deploys_a_push() {
    run(deploys_a_push("plain"));
}

#[test]
fn gitlab_deploys_a_push() {
    run(deploys_a_push("gitlab"));
}

#[test]
fn gitea_deploys_a_push() {
    run(deploys_a_push("gitea"));
}

#[test]
fn forgejo_deploys_a_push() {
    run(deploys_a_push("forgejo"));
}

#[test]
fn azure_devops_deploys_a_push() {
    run(deploys_a_push("azure_devops"));
}

#[test]
fn bitbucket_deploys_a_push() {
    run(deploys_a_push("bitbucket"));
}

/// So that a new Git host cannot come without its own test here.
#[test]
fn every_git_host_is_tested() {
    let mut all: Vec<_> = podnest_integrations::all()
        .into_iter()
        .filter(|provider| provider.kind == podnest_integrations::Kind::Git)
        .map(|provider| provider.id)
        .collect();
    all.sort_unstable();
    let tested = ["azure_devops", "bitbucket", "forgejo", "gitea", "github", "gitlab", "plain"];
    assert_eq!(all, tested);
}

#[test]
fn a_commit_that_is_not_on_the_branch_is_never_deployed() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = Shop::new(&world, "github").await;
        let good = shop.app.push_text("good");
        shop.pushed(&good).await;
        git(&shop.app.folder, &["checkout", "-q", "-b", "next"]);
        let other = shop.app.push_text("not on main");
        // The signature is right, but the message says something that the host does not.
        shop.pushed(&other).await;
        shop.wait().await;
        let all: Vec<_> = shop.deploys().await.into_iter().filter_map(|d| d.commit_sha).collect();
        assert_eq!(all, [good]);
        shop.shows("/", "good").await;
    }));
}

#[test]
fn messages_in_the_wrong_order_end_with_the_newest_commit() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let one = shop.app.push_text("one");
        let two = shop.app.push_text("two");
        shop.pushed(&two).await;
        shop.pushed(&one).await;
        shop.wait().await;
        shop.shows("/", "two").await;
        assert_eq!(shop.deploys().await.len(), 1);
    });
}

#[test]
fn a_message_that_comes_again_does_not_undo_a_rollback() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let one = shop.app.push_text("one");
        shop.pushed(&one).await;
        let first = shop.deploys().await[0].id.clone();
        let two = shop.app.push_text("two");
        shop.pushed(&two).await;
        world.act(Rollback { deploy_id: first }).await;
        world.finish().await;
        shop.shows("/", "one").await;
        shop.pushed(&two).await;
        assert_eq!(shop.deploys().await.len(), 2);
        shop.shows("/", "one").await;
    });
}

#[test]
fn a_host_that_is_down_is_asked_again() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let commit = shop.app.push_text("one");
        shop.host.down.store(true, Ordering::Relaxed);
        shop.pushed(&commit).await;
        assert_eq!(shop.deploys().await.len(), 0);
        shop.host.down.store(false, Ordering::Relaxed);
        shop.wait().await;
        shop.shows("/", "one").await;

        // If it stays down, the person sees a failed deploy with the reason.
        let commit = shop.app.push_text("two");
        shop.host.down.store(true, Ordering::Relaxed);
        shop.pushed(&commit).await;
        shop.wait().await;
        let all = shop.deploys().await;
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[1].state, DeployState::Failed);
        assert_eq!(all[1].commit_sha, Some(commit));
        let reason = all[1].reason.as_deref().unwrap();
        assert!(reason.contains("GitHub") && !reason.contains(TOKEN), "{reason}");
        shop.shows("/", "one").await;
    });
}

#[test]
fn a_push_while_podnest_was_off_is_found() {
    run(async {
        let mut world = World::new().await;
        let (id, folder) = {
            let shop = Shop::new(&world, "github").await;
            shop.app.push_text("one");
            // Nobody has deployed it yet, so Podnest does not start by itself.
            world.finish().await;
            assert_eq!(shop.deploys().await.len(), 0);
            shop.app.deploy().await;
            shop.shows("/", "one").await;
            (shop.app.id.clone(), shop.app.folder.clone())
        };
        fs::write(folder.join("www/index.html"), "two").unwrap();
        git(&folder, &["commit", "-qam", "while it was off"]);
        world.restart_engine();
        // The look itself only saves jobs, so wait for them.
        for _ in 0..100 {
            world.finish().await;
            if world.visit("shop.apps.test", "/").await.unwrap().1 == "two" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap(), (200, "two".into()));
        let rows = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(id));
        let rows = rows.order_by_desc(deploys::Column::Number).all(world.cx.db.read()).await;
        let rows = rows.unwrap();
        assert_eq!((rows.len(), rows[0].trigger), (2, DeployTrigger::Push));
    });
}

#[test]
fn a_message_that_comes_again_does_not_undo_what_a_person_chose() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let one = shop.app.push_text("one");
        shop.app.deploy().await;
        let two = shop.app.push_text("two");
        shop.app.deploy().await;
        shop.app.deploy_commit(&one).await;
        shop.pushed(&two).await;
        assert_eq!(shop.deploys().await.len(), 3);
        shop.shows("/", "one").await;

        // A forced push back to an earlier commit is a new choice, though.
        let three = shop.app.push_text("three");
        shop.pushed(&three).await;
        shop.shows("/", "three").await;
        git(&shop.app.folder, &["reset", "-q", "--hard", &two]);
        shop.pushed(&two).await;
        shop.shows("/", "two").await;
    });
}

#[test]
fn one_push_to_several_branches_deploys_all_of_them() {
    run(async {
        for provider in ["azure_devops", "bitbucket"] {
            let world = World::new().await;
            let shop = Shop::new(&world, provider).await;
            shop.app.push_text("one");
            shop.app.deploy().await;
            // The message names another branch first.
            let two = shop.app.push_text("two");
            shop.send(shop.message("next", &two)).await;
            world.finish().await;
            shop.shows("/", "two").await;
        }
    });
}

#[test]
fn a_submodule_never_gets_the_token() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "gitlab").await;
        let private = shop.app.folder.parent().unwrap().join("payroll");
        fs::create_dir(&private).unwrap();
        fs::write(private.join("index.html"), "from the submodule").unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["commit", "-qm", "x"]] {
            git(&private, args);
        }
        let commit = git(&private, &["rev-parse", "HEAD"]);
        let link = format!("160000,{commit},www/p");
        let deploy_with = async |url: String| {
            let modules = format!("[submodule \"p\"]\n\tpath = www/p\n\turl = {url}\n");
            let index = ("www/index.html", "one");
            shop.app.push(&[("Dockerfile", world::SITE), index, (".gitmodules", &modules)]);
            git(&shop.app.folder, &["update-index", "--add", "--cacheinfo", &link]);
            git(&shop.app.folder, &["commit", "-qm", "a submodule"]);
            shop.pushed(&git(&shop.app.folder, &["rev-parse", "HEAD"])).await;
            shop.deploys().await.pop().unwrap()
        };
        let address = &shop.host.address;
        // The second one could use a key of the server.
        for url in [format!("{address}/acme/payroll.git"), "ssh://git@127.0.0.1/payroll".into()] {
            let deploy = deploy_with(url.clone()).await;
            let reason = deploy.reason.unwrap_or_default();
            assert_eq!(deploy.state, DeployState::Failed, "{url}");
            assert!(reason.contains("submodule") && reason.contains("public"), "{reason}");
            assert!(!reason.contains(TOKEN), "{reason}");
        }
        let deploy = deploy_with(format!("{address}/public/payroll.git")).await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        shop.shows("/p/", "from the submodule").await;
    });
}
