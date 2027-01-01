//! An app that GitHub's machines build: from a push, through the workflow file, to a visitor's
//! answer. A stand-in takes the place of GitHub. It signs tokens like GitHub, and runs the steps of
//! the real workflow file on this machine. They need Docker with buildx.

mod git_host;
mod world;

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use aws_lc_rs::{
    rand::SystemRandom,
    rsa::KeySize,
    signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair},
};
use axum::{
    Json, Router,
    body::Body,
    extract::{Query, State},
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use git_host::{Serves, Shop};
use podnest_actions::areas::deploys::CancelDeploy;
use podnest_api::EngineClient;
use podnest_db::{
    entities::{audit_events, connections, deploys, jobs},
    kinds::{DeployState, JobState},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, process::Command};
use tower::ServiceExt;
use world::{SITE, World, docker, git, run};

const DOMAIN: &str = "podnest.test";
const FILE: &str = "acme/shop/.github/workflows/podnest.yml@refs/heads/main";

/// What a workflow was started with.
#[derive(Clone, Debug)]
struct Started {
    branch: String,
    inputs: BTreeMap<String, String>,
}

#[derive(Clone)]
struct GitHub(Arc<Inner>);

struct Inner {
    key: RsaKeyPair,
    /// Its own address, and that of `web`.
    address: String,
    web: String,
    started: Mutex<Vec<Started>>,
    has_file: Mutex<bool>,
    /// How the run ended, and the steps that it did.
    ended: Mutex<Option<(&'static str, Value)>>,
}

impl GitHub {
    /// Takes the place of the stand-in that the shop already has, and gives out the same code.
    async fn start(shop: &Shop<'_>) -> Self {
        let web = podnest_api::app(
            shop.world.cx.clone(),
            EngineClient::new(&shop.world.config.engine_socket),
            &shop.world.config,
        );
        let web = serve(web.0).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let github = Self(Arc::new(Inner {
            key: RsaKeyPair::generate(KeySize::Rsa2048).unwrap(),
            address: address.clone(),
            web,
            started: Mutex::default(),
            has_file: Mutex::new(true),
            ended: Mutex::default(),
        }));
        let code = Serves {
            root: shop.app.folder.parent().unwrap().to_owned(),
            down: shop.host.down.clone(),
            statuses: shop.host.statuses.clone(),
            comments: shop.host.comments.clone(),
            refuses: shop.host.refuses.clone(),
            tests: shop.host.tests.clone(),
            pulls: shop.host.pulls.clone(),
            deployments: git_host::Deployments::default(),
            number: shop.host.number.clone(),
        };
        let code = Router::new().fallback(git_host::answer).with_state(code);
        let router = Router::new()
            .route("/_services/token/.well-known/jwks", get(keys))
            .route(
                "/api/v3/repos/acme/shop/actions/workflows/podnest.yml/dispatches",
                post(dispatch),
            )
            .route("/api/v3/repos/acme/shop/actions/runs/99", get(the_run))
            .route("/api/v3/repos/acme/shop/actions/runs/99/jobs", get(the_jobs))
            .route("/token", get(token))
            .with_state(github.clone())
            .fallback_service(code);
        tokio::spawn(async move { axum::serve(listener, router).await });

        let mut settings = git_host::settings("github", &shop.host, &shop.repo);
        settings["url"] = json!(address);
        let place = format!("connections:{}", shop.connection);
        let cx = &shop.world.cx;
        let sealed = cx.secrets.seal(settings.to_string().as_bytes(), &place).unwrap();
        let row = connections::ActiveModel {
            id: Set(shop.connection.clone()),
            settings_sealed: Set(sealed.into()),
            ..Default::default()
        };
        let tx = cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.app.set("build_on", json!("github")).await;
        github
    }

    fn started(&self) -> Vec<Started> {
        self.0.started.lock().unwrap().clone()
    }

    /// The claims of a workflow that builds this deploy as it should.
    fn claims(&self, deploy_id: &str) -> Value {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        json!({
            "iss": format!("{}/_services/token", self.0.address),
            "aud": format!("https://{DOMAIN}/api/v1/hooks/build/{deploy_id}"),
            "exp": now + 300, "nbf": now, "run_id": "99", "repository": "acme/shop",
            "ref": "refs/heads/main", "workflow_ref": FILE, "event_name": "workflow_dispatch",
        })
    }

    fn sign(&self, claims: &Value) -> String {
        let encode = |bytes: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(bytes);
        let head = encode(br#"{"alg":"RS256","kid":"k1"}"#);
        let signed = format!("{head}.{}", encode(claims.to_string().as_bytes()));
        let mut signature = vec![0; self.0.key.public_modulus_len()];
        let random = SystemRandom::new();
        self.0.key.sign(&RSA_PKCS1_SHA256, &random, signed.as_bytes(), &mut signature).unwrap();
        format!("{signed}.{}", encode(&signature))
    }

    /// Does what GitHub's machine does: gets the commit and runs the step of the workflow file.
    async fn work(&self, shop: &Shop<'_>, started: &Started) -> (bool, String) {
        let machine = tempfile::tempdir().unwrap();
        let code = machine.path().join("code");
        let from = shop.app.folder.display().to_string();
        git(machine.path(), &["clone", "-q", &from, code.to_str().unwrap()]);
        git(&code, &["checkout", "-q", &started.inputs["commit"]]);
        let file = workflow_file(shop).await;
        let content = file["content"].as_str().unwrap();
        let steps = content.split_once("        run: |\n").unwrap().1;
        let steps: Vec<_> =
            steps.lines().map(|line| line.trim_start_matches("          ")).collect();
        // `web` has no certificate here, so only the start of its address is another one.
        let address = content.split_once("PODNEST: ").unwrap().1.lines().next().unwrap();
        let address = address
            .replace("${{ inputs.deploy }}", &started.inputs["deploy"])
            .replace(&format!("https://{DOMAIN}"), &self.0.web);
        let path = format!("{}:{}", with_our_certificates(machine.path()), env!("PATH"));
        let out = Command::new("bash")
            .args(["-e", "-c", &steps.join("\n")])
            .env("PATH", path)
            .current_dir(&code)
            .env("PODNEST", address)
            .env("RUNNER_TEMP", machine.path())
            .env("ACTIONS_ID_TOKEN_REQUEST_URL", format!("{}/token?v=1", self.0.address))
            .env("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "of-this-run")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        let log = [out.stdout, out.stderr].concat();
        (out.status.success(), String::from_utf8_lossy(&log).into_owned())
    }

    async fn call(&self, path: &str, token: &str, body: Vec<u8>) -> (u16, String) {
        let answer = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("{}/api/v1/hooks/build/{path}", self.0.web))
            .bearer_auth(token)
            .body(body)
            .send()
            .await
            .unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    }
}

/// Where the network of a test machine has certificates of its own, BuildKit must know them. GitHub's
/// machines need nothing like it. Returns the folder of a `docker` that sees to it.
fn with_our_certificates(machine: &Path) -> String {
    let folder = machine.join("bin");
    fs::create_dir(&folder).unwrap();
    if std::env::var_os("SSL_CERT_FILE").is_some_and(|file| !file.is_empty()) {
        let file = folder.join("docker");
        fs::write(&file, DOCKER_WITH_CERTIFICATES).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    folder.display().to_string()
}

const DOCKER_WITH_CERTIFICATES: &str = r#"#!/bin/bash
docker() { PATH="${PATH#*:}" command docker "$@"; }
inside=/etc/ssl/certs/ca-certificates.crt
if [ "$1" = run ]; then
  shift
  docker run -v "$SSL_CERT_FILE:$inside:ro" "$@"
  exit
fi
# The steps of Railpack's builds need the certificates too, so its images get them. BuildKit takes
# those from a registry beside it.
if [[ "$1 $2 $*" = "buildx build "*railpack-plan.json* ]]; then
  builder="buildx_buildkit_${4}0"
  work="$(mktemp -d)"
  trap 'docker rm -fv "$4-registry" >/dev/null; rm -r "$work"' EXIT
  {
    printf '[registry."%s"]\nmirrors = ["localhost:5000"]\n' ghcr.io docker.io
    printf '[registry."localhost:5000"]\nhttp = true\n'
  } >"$work/buildkitd.toml"
  docker cp -q "$work/buildkitd.toml" "$builder:/etc/buildkit/buildkitd.toml"
  docker restart "$builder" >/dev/null
  docker run -d --name "$4-registry" --network "container:$builder" registry:3 >/dev/null
  cp "$SSL_CERT_FILE" "$work/own.crt"
  echo "cafile=$inside" >"$work/npmrc"
  plan="$(printf '%s\n' "$@" | grep railpack-plan.json)"
  for image in $(jq -r '[.. | objects | .image? | strings] | unique[]' "$plan"); do
    printf 'FROM %s\nCOPY own.crt %s\nCOPY own.crt %s\nCOPY npmrc /root/.npmrc\n' "$image" \
      "$inside" /usr/local/share/ca-certificates/own.crt >"$work/Dockerfile"
    path="${image#ghcr.io/}"
    [[ "$path" = */* ]] || path="library/$path"
    docker buildx build -q --builder "$4" --push -t "localhost:5000/$path" "$work" || exit
  done
fi
docker "$@" || exit
if [ "$1 $2 $3" = "buildx create --name" ]; then
  docker buildx inspect --bootstrap "$4" >/dev/null
  docker cp -qL "$SSL_CERT_FILE" "buildx_buildkit_${4}0:$inside"
  docker restart "buildx_buildkit_${4}0" >/dev/null
fi
"#;

async fn serve(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    address
}

async fn keys(State(github): State<GitHub>) -> Json<Value> {
    // The parts of a key with 2048 bits are always at the same place.
    let public = github.0.key.public_key().as_ref();
    let encode = |bytes: &[u8]| BASE64_URL_SAFE_NO_PAD.encode(bytes);
    Json(json!({ "keys": [
        { "kid": "k1", "kty": "RSA", "n": encode(&public[9..265]), "e": encode(&[1, 0, 1]) },
    ]}))
}

async fn dispatch(State(github): State<GitHub>, Json(body): Json<Value>) -> Response {
    if !*github.0.has_file.lock().unwrap() {
        return StatusCode::NOT_FOUND.into_response();
    }
    github.0.started.lock().unwrap().push(Started {
        branch: body["ref"].as_str().unwrap().to_owned(),
        inputs: serde_json::from_value(body["inputs"].clone()).unwrap(),
    });
    // Like GitHub, which names the run only if it is asked to.
    if body["return_run_details"] != true {
        return StatusCode::NO_CONTENT.into_response();
    }
    Json(json!({ "workflow_run_id": 99 })).into_response()
}

async fn the_run(State(github): State<GitHub>) -> Json<Value> {
    let ended = github.0.ended.lock().unwrap().as_ref().map(|(conclusion, _)| *conclusion);
    let status = if ended.is_some() { "completed" } else { "queued" };
    Json(json!({ "id": 99, "status": status, "conclusion": ended }))
}

async fn the_jobs(State(github): State<GitHub>) -> Json<Value> {
    let ended = github.0.ended.lock().unwrap();
    let steps = ended.as_ref().map_or(json!([]), |(_, steps)| steps.clone());
    Json(json!({ "jobs": [{ "id": 1, "steps": steps }] }))
}

/// Gives a running workflow its token.
async fn token(
    State(github): State<GitHub>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    let deploy = query["audience"].rsplit('/').next().unwrap();
    Json(json!({ "value": github.sign(&github.claims(deploy)) }))
}

async fn workflow_file(shop: &Shop<'_>) -> Value {
    let world = shop.world;
    let token = podnest_api::guard::new_token("").unwrap();
    let tx = world.cx.db.begin_write().await.unwrap();
    podnest_db::entities::sessions::Entity::insert(podnest_db::entities::sessions::ActiveModel {
        id: Set(podnest_core::new_id("ses")),
        user_id: Set(world.team.owner.id.clone()),
        token_hash: Set(podnest_api::guard::hash_token(&token)),
        last_seen_at: Set(world.cx.clock.now_ms()),
        expires_at: Set(world.cx.clock.now_ms() + 60_000),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let request = Request::get(format!("/api/v1/services/{}/github-workflow", shop.app.id))
        .header("cookie", format!("{}={token}", podnest_api::guard::SESSION_COOKIE))
        .body(Body::empty())
        .unwrap();
    let engine = EngineClient::new(&world.config.engine_socket);
    let web = podnest_api::app(world.cx.clone(), engine, &world.config).0;
    let answer = web.oneshot(request).await.unwrap();
    let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

async fn world() -> World {
    let mut world = World::new().await;
    world.config.dashboard_domain = Some(DOMAIN.into());
    world.restart_engine();
    world
}

/// The deploy that waits for GitHub now.
async fn pushed(shop: &Shop<'_>, commit: &str) -> deploys::Model {
    shop.pushed(commit).await;
    let deploy = shop.deploys().await.pop().unwrap();
    let log = shop.world.log(&deploy.id).await.join("\n");
    assert_eq!(deploy.state, DeployState::Building, "{:?}\n{log}", deploy.reason);
    deploy
}

#[test]
fn github_builds_an_app_and_podnest_starts_it() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        shop.app.env("GREETING", "it's a \"secret\" $HOME").await;
        shop.app.open_env("OPEN", "it's $OPEN").await;
        shop.app.env("HIDDEN", "sesame").await;
        let dockerfile = format!(
            "{}ARG GREETING \\\n# a comment\n  OPEN HIDDEN\n\
             RUN printf '%s|' \"$OPEN\" \"$HIDDEN\" >/app/www/arguments\n\
             RUN --mount=type=secret,id=GREETING cp /run/secrets/GREETING /app/www/greeting\n\
             ARG PODNEST_COMMIT\nRUN echo $PODNEST_COMMIT >/app/www/commit\n",
            SITE.replace("CMD", "ENV PORT=3210\nCMD"),
        );
        let commit =
            shop.app.push(&[("Dockerfile", &dockerfile), ("www/index.html", "from GitHub")]);
        let deploy = pushed(&shop, &commit).await;

        let started = github.started();
        let [started] = &started[..] else { panic!("not one build: {started:?}") };
        assert_eq!(started.branch, "main");
        assert_eq!(started.inputs["deploy"], deploy.id);
        assert_eq!(started.inputs["commit"], commit);
        let log = world.log(&deploy.id).await.join("\n");
        assert!(log.contains(&format!("{}/acme/shop/actions/runs/99", github.0.address)), "{log}");

        let (worked, output) = github.work(&shop, started).await;
        assert!(worked, "{output}");
        world.finish().await;
        let deploy = world.deploy(&deploy.id).await;
        let log = world.log(&deploy.id).await.join("\n");
        assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{log}\n{output}", deploy.reason);
        assert_eq!(deploy.settings.0["port"], 3210);
        shop.shows("/", "from GitHub").await;
        shop.shows("/commit", &format!("{commit}\n")).await;
        shop.shows("/greeting", "it's a \"secret\" $HOME").await;
        shop.shows("/arguments", "it's $OPEN||").await;
        assert!(output.contains("\"ARG HIDDEN\", but HIDDEN is a secret"), "{output}");
        assert!(!output.contains("ARG GREETING\", but"), "{output}");

        // Nothing stays behind, and it cannot be sent twice.
        assert!(!world.config.data_dir.join("github-builds").join(&deploy.id).exists());
        let token = github.sign(&github.claims(&deploy.id));
        assert_eq!(github.call(&deploy.id, &token, vec![1]).await.0, 409);
        // The history says that GitHub got the env vars, but not what they are.
        let history = audit_events::Entity::find().all(world.cx.db.read()).await.unwrap();
        let actions: Vec<_> = history.iter().map(|event| &*event.action).collect();
        assert!(actions.contains(&"deploys.github_started"), "{actions:?}");
        assert!(actions.contains(&"deploys.github_delivered"), "{actions:?}");
        assert!(!format!("{history:?}{log}").contains("a \"secret\""));
    });
}

/// Whoever may start a workflow by hand can write any commit into it.
#[test]
fn a_commit_that_podnest_did_not_ask_for_is_not_built() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        let old = shop.app.push_text("one");
        let deploy = pushed(&shop, &shop.app.push_text("two")).await;
        let mut by_hand = github.started()[0].clone();
        by_hand.inputs.insert("commit".into(), old);
        let (worked, output) = github.work(&shop, &by_hand).await;
        assert!(!worked && output.contains("not the commit that Podnest deploys"), "{output}");
        assert_eq!(world.deploy(&deploy.id).await.state, DeployState::Building);
        let (worked, output) = github.work(&shop, &github.started()[0]).await;
        assert!(worked, "{output}");
    });
}

/// Pushes these files and lets GitHub build them. Then a visitor sees `text`.
async fn builds(files: &[(&str, &str)], build: Value, text: &str) {
    let world = world().await;
    let shop = Shop::new(&world, "github").await;
    let github = GitHub::start(&shop).await;
    shop.app.set("build", build).await;
    shop.app.env("GREETING", "hunter2-hunter2").await;
    let deploy = pushed(&shop, &shop.app.push(files)).await;
    let (worked, output) = github.work(&shop, &github.started()[0]).await;
    assert!(worked, "{output}");
    world.finish().await;
    let deploy = world.deploy(&deploy.id).await;
    assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{output}", deploy.reason);
    shop.shows("/", text).await;
}

#[test]
fn github_builds_a_folder_of_files() {
    let build = json!({ "method": "static", "dir": "public" });
    run(builds(&[("public/index.html", "only files")], build, "only files"));
}

#[test]
fn github_stops_at_the_chosen_stage() {
    let file = "FROM busybox:1.37 AS web\nRUN mkdir /site && echo web >/site/index.html\n\
                CMD httpd -f -p $PORT -h /site\nFROM web AS last\nRUN echo last >/site/index.html\n";
    let build = json!({ "method": "dockerfile", "path": "Dockerfile", "stage": "web" });
    run(builds(&[("Dockerfile", file)], build, "web\n"));
}

#[test]
fn github_builds_a_single_page_app() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        let build = json!({ "method": "static", "dir": "public", "single_page": true });
        shop.app.set("build", build).await;
        let commit = shop.app.push(&[("public/index.html", "one page")]);
        pushed(&shop, &commit).await;
        let (worked, output) = github.work(&shop, &github.started()[0]).await;
        assert!(worked, "{output}");
        world.finish().await;
        shop.shows("/about", "one page").await;
    });
}

#[test]
fn github_builds_with_a_patch_and_the_settings_in_the_repository() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        let patch = "--- a/web/public/index.html\n+++ b/web/public/index.html\n@@ -1 +1 @@\n-one\n+it's patched\n";
        shop.app.set("patch", json!(patch)).await;
        let settings =
            "health_path = \"/ok\"\nbuild = { method = \"static\", dir = \"web/public\" }\n";
        let files =
            [("web/public/index.html", "one\n"), ("web/public/ok", ""), ("podnest.toml", settings)];
        let deploy = pushed(&shop, &shop.app.push(&files)).await;
        let (worked, output) = github.work(&shop, &github.started()[0]).await;
        assert!(worked, "{output}");
        world.finish().await;
        let deploy = world.deploy(&deploy.id).await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{output}", deploy.reason);
        assert_eq!(deploy.settings.0["health_path"], "/ok");
        shop.shows("/", "it's patched\n").await;
    });
}

/// Needs ghcr.io and mise.run, which not every test machine can reach.
#[test]
#[ignore = "downloads a lot"]
fn github_builds_an_app_without_a_dockerfile() {
    let package = r#"{ "name": "a", "scripts": { "start": "node index.js" } }"#;
    let index = "require('http').createServer((_, a) => a.end('node')).listen(process.env.PORT)";
    let files = [("package.json", package), ("index.js", index)];
    run(builds(&files, json!({ "method": "auto" }), "node"));
}

#[test]
#[ignore = "downloads a lot"]
fn github_builds_with_the_commands_of_the_settings() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        shop.app
            .set("build_command", json!("mkdir out && echo \"it's $WORD\" >out/index.html"))
            .await;
        shop.app.set("output_dir", json!("out")).await;
        shop.app.env("WORD", "built").await;
        let commit = shop.app.push(&[("package.json", r#"{ "name": "a" }"#)]);
        let deploy = pushed(&shop, &commit).await;
        let (worked, output) = github.work(&shop, &github.started()[0]).await;
        assert!(worked, "{output}");
        world.finish().await;
        let deploy = world.deploy(&deploy.id).await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{output}", deploy.reason);
        shop.shows("/", "it's built\n").await;
        shop.shows("/about", "it's built\n").await;
    });
}

#[test]
fn a_build_that_fails_on_github_says_where_to_look() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        let commit = shop.app.push(&[("Dockerfile", "FROM scratch\nCOPY missing /\n")]);
        let deploy = pushed(&shop, &commit).await;
        let (worked, output) = github.work(&shop, &github.started()[0]).await;
        assert!(!worked, "{output}");
        world.finish().await;
        let deploy = world.deploy(&deploy.id).await;
        assert_eq!(deploy.state, DeployState::Failed, "{output}");
        assert!(deploy.reason.unwrap().contains("/acme/shop/actions/runs/99"));
    });
}

#[test]
fn only_the_right_workflow_gets_the_env_vars_or_sends_an_image() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        shop.app.env("GREETING", "hunter2-hunter2").await;
        let commit = shop.app.push_text("one");
        let deploy = pushed(&shop, &commit).await;
        let good = github.claims(&deploy.id);
        let but = |name: &str, value: &str| {
            let mut claims = good.clone();
            claims[name] = json!(value);
            github.sign(&claims)
        };
        let other_app = format!("https://{DOMAIN}/api/v1/hooks/build/dep_other");
        let next = FILE.replace("main", "next");
        for (what, token) in [
            ("no token", String::new()),
            ("another app", but("aud", &other_app)),
            ("another repository", but("repository", "eve/shop")),
            ("another branch", but("ref", "refs/heads/next")),
            ("a pull request", but("ref", "refs/pull/7/merge")),
            ("a file of another branch", but("workflow_ref", &next)),
            ("another file", but("workflow_ref", &FILE.replace("podnest", "test"))),
            ("another event", but("event_name", "pull_request_target")),
        ] {
            for path in ["", "/start", "/failed"] {
                let path = format!("{}{path}", deploy.id);
                let (status, answer) = github.call(&path, &token, vec![1; 10]).await;
                assert_eq!(status, 400, "{what} at {path}: {answer}");
                assert!(!answer.contains("hunter2"), "{answer}");
            }
        }
        assert_eq!(world.deploy(&deploy.id).await.state, DeployState::Building);
        let (status, script) =
            github.call(&format!("{}/start", deploy.id), &github.sign(&good), vec![]).await;
        assert!(status == 200 && script.contains("hunter2-hunter2"), "{status} {script}");
    });
}

#[test]
fn an_image_that_never_comes_ends_the_deploy_and_holds_up_nobody() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        let first = pushed(&shop, &shop.app.push_text("one")).await;

        // The server builds one app at a time, and this one does not wait for GitHub.
        let other = world.app("other").await;
        other.push_text("built here");
        assert_eq!(other.deploy().await.state, DeployState::Ready);

        // A newer push takes its place. Its workflow may no longer send anything.
        let second = pushed(&shop, &shop.app.push_text("two")).await;
        let first = world.deploy(&first.id).await;
        assert_eq!(first.state, DeployState::Canceled);
        assert_eq!(first.reason.as_deref(), Some("A newer deploy was started."));
        let token = github.sign(&github.claims(&first.id));
        assert_eq!(github.call(&first.id, &token, vec![1]).await.0, 409);

        // Repair leaves it alone, and so does a restart.
        podnest_engine::repair::repair(&world.engine).await.unwrap();
        assert_eq!(world.deploy(&second.id).await.state, DeployState::Building);
        world.team.clock.advance(Duration::from_secs(29 * 60));
        world.finish().await;
        assert_eq!(world.deploy(&second.id).await.state, DeployState::Building);
        world.team.clock.advance(Duration::from_secs(2 * 60));
        world.finish().await;
        let second = world.deploy(&second.id).await;
        assert_eq!(second.state, DeployState::Failed);
        assert!(second.reason.unwrap().contains("30 minutes"));

        // A person can stop one that waits.
        let third = pushed(&shop, &shop.app.push_text("three")).await;
        world.act(CancelDeploy { id: third.id.clone() }).await;
        world.finish().await;
        assert_eq!(world.deploy(&third.id).await.state, DeployState::Canceled);
        let open = jobs::Entity::find()
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .all(world.cx.db.read())
            .await
            .unwrap();
        // GitHub still has to hear that it ended, in a job of its own.
        let deploys = |job: &&jobs::Model| job.payload.0["handler"] == "deploy";
        assert_eq!(open.iter().find(deploys), None);
    });
}

#[test]
fn github_learns_that_a_waiting_deploy_was_replaced() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let _github = GitHub::start(&shop).await;
        let commit = shop.app.push_text("one");
        pushed(&shop, &commit).await;
        world.finish().await;
        let shown = || {
            let all = shop.host.statuses.lock().unwrap();
            let of_commit = all.iter().filter(|(path, _)| path.ends_with(&commit));
            of_commit
                .map(|(_, body)| body["state"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        // It says so only once, however long GitHub takes.
        for _ in 0..3 {
            world.team.clock.advance(Duration::from_secs(61));
            world.finish().await;
        }
        let before = shown();
        assert!(before.iter().all(|state| state == "pending") && before.len() <= 2, "{before:?}");

        pushed(&shop, &shop.app.push_text("two")).await;
        world.team.clock.advance(Duration::from_secs(61));
        world.finish().await;
        assert_eq!(shown().last().unwrap(), "failure");
    });
}

/// Such as when the free minutes are used up. Then the workflow never calls.
#[test]
fn a_build_that_github_ends_without_a_word_ends_the_deploy_soon() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        for (conclusion, steps, words) in [
            ("cancelled", json!([]), "canceled at GitHub"),
            ("failure", json!([{ "name": "Build" }]), "without sending the image"),
            ("failure", json!([]), "before it started"),
        ] {
            *github.0.ended.lock().unwrap() = None;
            let deploy = pushed(&shop, &shop.app.push_text(words)).await;
            watch(&world).await;
            assert_eq!(world.deploy(&deploy.id).await.state, DeployState::Building);
            *github.0.ended.lock().unwrap() = Some((conclusion, steps));
            watch(&world).await;
            world.finish().await;
            let deploy = world.deploy(&deploy.id).await;
            assert_eq!(deploy.state, DeployState::Failed, "{words}");
            let reason = deploy.reason.unwrap();
            assert!(reason.contains(words), "{reason}");
            assert!(reason.contains("/acme/shop/actions/runs/99"), "{reason}");
        }
    });
}

/// Does the check now that otherwise comes every 30 seconds.
async fn watch(world: &World) {
    let mut checks = inventory::iter::<podnest_engine::work::Every>.into_iter();
    let check = checks.find(|check| check.name == "github_builds.watch").unwrap();
    (check.run)(world.engine.clone()).await.unwrap();
}

#[test]
fn another_repository_of_the_same_name_does_not_build() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        pushed(&shop, &shop.app.push_text("one")).await;
        shop.host.number.store(1, Ordering::Relaxed);
        let commit = shop.app.push_text("from somebody else");
        shop.send(shop.message("main", &commit)).await;
        world.finish().await;
        let last = shop.deploys().await.pop().unwrap();
        assert_eq!(last.state, DeployState::Failed);
        assert!(last.reason.unwrap().contains("another repository"));
        assert_eq!(github.started().len(), 1);
    });
}

#[test]
fn a_missing_workflow_file_is_explained() {
    run(async {
        let world = world().await;
        let shop = Shop::new(&world, "github").await;
        let github = GitHub::start(&shop).await;
        *github.0.has_file.lock().unwrap() = false;
        shop.pushed(&shop.app.push_text("one")).await;
        let deploy = shop.deploys().await.pop().unwrap();
        assert_eq!(deploy.state, DeployState::Failed);
        let reason = deploy.reason.unwrap();
        assert!(reason.contains(".github/workflows/podnest.yml is missing"), "{reason}");

        let file = workflow_file(&shop).await;
        let url = file["add_url"].as_str().unwrap();
        let start = format!("{}/acme/shop/new/main?filename=", github.0.address);
        assert!(url.starts_with(&start), "{url}");
        let hidden = docker(&["ps", "-aq", "--filter", &format!("name={}", deploy.id)]);
        assert_eq!(hidden, "");
    });
}
