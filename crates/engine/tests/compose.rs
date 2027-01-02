//! Compose projects from the file to a visitor's answer. They need Docker.

mod monitoring_common;
mod world;

use std::{
    cell::Cell,
    net::{TcpListener, UdpSocket},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use monitoring_common::{FakeHost, GB};
use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        compose::{
            ChangeCompose, CreateCompose, DeleteCompose, PartNow, PartState, RestartCompose,
            RestoreCompose, Stack, StackSettings, StartCompose, StopCompose, Web, save_version,
        },
        copies::DuplicateService,
        deploys::{CreateDeploy, Rollback},
        env_vars::CreateEnvVar,
        gate,
        services::{BaseImage, SourceSpec},
        site_rules::ChangeSiteRules,
    },
};
use podnest_core::{Result, Secret, new_id};
use podnest_db::{
    entities::{deploys, domains, services, volumes},
    kinds::{DeployState, ScopeType, ServiceKind, SourceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
    values::Json,
};
use podnest_engine::{
    Engine, compose,
    host::Host,
    monitoring::Hosts,
    repair::repair,
    routes::{Caddy, Site},
    sites,
    work::Work,
};
use serde_json::json;
use tokio::time::sleep;
use tower::ServiceExt;
use world::{
    World, docker,
    registry::{PASSWORD, Registry},
    run, runs,
};

/// A database, a task that uses it, and a website that shows the result.
const SHOP: &str = r#"
services:
  web:
    image: busybox:1.37
    init: true
    command: httpd -f -p 8000 -h /www
    volumes: [ "pages:/www", "./index.html:/www/index.html:ro" ]
    ports: [ "80:8000" ]
    depends_on: { setup: { condition: service_completed_successfully } }
  setup:
    image: postgres:17-alpine
    environment: { PGPASSWORD: "${DB_PASSWORD}" }
    command:
      - sh
      - -ec
      - |
        psql -h db -U postgres -c 'create table if not exists starts (id serial)'
        psql -h db -U postgres -c 'insert into starts default values'
        psql -h db -U postgres -tAc 'select count(*) from starts' > /www/starts
    volumes: [ "pages:/www" ]
    depends_on: { db: { condition: service_healthy } }
  db:
    image: postgres:17-alpine
    environment: { POSTGRES_PASSWORD: "${DB_PASSWORD:?}" }
    volumes: [ "data:/var/lib/postgresql/data" ]
    healthcheck: { test: pg_isready -h 127.0.0.1 -U postgres, interval: 1s, retries: 60 }
volumes: { data: {}, pages: {} }
"#;

/// A website that shows one text.
fn site(text: &str) -> String {
    format!(
        "services:\n  web:\n    image: busybox:1.37\n    init: true\n    expose: [80]\n    \
         command: ['sh', '-c', 'mkdir /www; echo {text} > /www/index.html; httpd -f -h /www']\n"
    )
}

struct ThisServer(Arc<Engine>);

#[async_trait::async_trait]
impl Hosts for ThisServer {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        self.0.host(server_id).await
    }
}

struct Shop<'a> {
    world: &'a World,
    id: String,
    slug: String,
    /// The site has answered a visitor before.
    answered: Cell<bool>,
}

impl<'a> Shop<'a> {
    async fn new(world: &'a World, name: &str, stack: Stack) -> Self {
        Self::from(world, CreateCompose::new(&world.environment, name, stack)).await
    }

    async fn from(world: &'a World, new: CreateCompose) -> Self {
        let slug = new.name.clone();
        Self { world, id: world.act(new).await.id, slug, answered: Cell::new(false) }
    }

    async fn deploy(&self) -> deploys::Model {
        self.world.remember_images(&self.id);
        let id = self.world.act(CreateDeploy::new(&self.id, None)).await.id;
        self.world.finish().await;
        self.world.deploy(&id).await
    }

    async fn works(&self) -> deploys::Model {
        let deploy = self.deploy().await;
        let log = self.world.log(&deploy.id).await.join("\n");
        assert_eq!((deploy.state, &deploy.reason), (DeployState::Ready, &None), "{log}");
        deploy
    }

    async fn change(&self, change: impl FnOnce(&mut ChangeCompose)) {
        let mut action = ChangeCompose::new(&self.id);
        change(&mut action);
        self.world.act(action).await;
    }

    async fn live(&self) -> Option<String> {
        let row = services::Entity::find_by_id(&self.id).one(self.world.cx.db.read()).await;
        row.unwrap().unwrap().live_deploy_id
    }

    async fn visit(&self, path: &str) -> (u16, String) {
        let host = format!("{}.apps.test", self.slug);
        let mut answer = self.world.visit(&host, path).await;
        // Caddy makes the certificate of a new site just after it has the site.
        for _ in 0..50 {
            if self.answered.get() || !answer.as_ref().is_err_and(|error| error.is_connect()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            answer = self.world.visit(&host, path).await;
        }
        let (status, text) = answer.unwrap();
        self.answered.set(true);
        (status, text.trim().to_owned())
    }

    /// A repair only starts the containers, so a program may need a moment until it answers.
    async fn visit_soon(&self, path: &str) -> (u16, String) {
        for _ in 0..100 {
            let answer = self.visit(path).await;
            if answer.0 != 502 {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.visit(path).await
    }

    /// What `web` is told about it.
    async fn states(&self) -> Vec<(String, PartState)> {
        let request = Request::get(format!("/compose/{LOCAL_SERVER}/{}", self.id));
        let router = compose::routes(Arc::new(ThisServer(self.world.engine.clone())));
        let answer = router.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(answer.status(), 200);
        let bytes = to_bytes(answer.into_body(), 100_000).await.unwrap();
        let parts: Vec<PartNow> = serde_json::from_slice(&bytes).unwrap();
        parts.into_iter().map(|part| (part.name, part.state)).collect()
    }

    fn container(&self, name: &str) -> String {
        format!("{}-{name}", self.id)
    }

    fn docker_id(&self, name: &str) -> String {
        docker(&["inspect", "-f", "{{.Id}}", &self.container(name)])
    }

    fn sh(&self, name: &str, script: &str) -> String {
        docker(&["exec", &self.container(name), "sh", "-c", script])
    }
}

fn ok(text: &str) -> (u16, String) {
    (200, text.to_owned())
}

fn shop(page: &str) -> Stack {
    let mut stack = Stack::new(SHOP);
    stack.env.insert("DB_PASSWORD".into(), "it's $ecret".into());
    stack.files.insert("index.html".into(), page.into());
    stack
}

#[test]
fn a_project_goes_live_changes_and_goes_back() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = Shop::new(&world, "shop", shop("version one")).await;
        let first = shop.works().await;
        assert_eq!(shop.live().await.as_ref(), Some(&first.id));
        assert_eq!(shop.visit("/").await, ok("version one"));
        assert_eq!(shop.visit("/starts").await, ok("1"));
        assert_eq!(runs(&shop.container("setup")), Some(false));
        assert_eq!(
            shop.states().await,
            [
                ("db", PartState::Running),
                ("setup", PartState::Finished),
                ("web", PartState::Running)
            ]
            .map(|(name, state)| (name.to_owned(), state))
        );
        let database = shop.docker_id("db");

        let files = [("index.html".to_owned(), Secret::from("version two"))].into();
        shop.change(|change| change.files = Some(files)).await;
        let second = shop.works().await;
        assert_eq!(shop.live().await, Some(second.id));
        assert_eq!(shop.visit("/").await, ok("version two"));
        // Like Docker Compose, tasks run with each version, and what did not change keeps running.
        assert_eq!(shop.visit("/starts").await, ok("2"));
        assert_eq!(shop.docker_id("db"), database);

        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(shop.live().await, Some(first.id));
        assert_eq!(shop.visit("/").await, ok("version one"));
        assert_eq!(shop.visit("/starts").await, ok("3"));
        assert_eq!(shop.docker_id("db"), database);
    }));
}

#[test]
fn the_first_version_of_a_person_goes_live_although_deploys_are_paused() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "shop", shop("version one")).await;
        world.pause(&shop.id).await;
        let zero = world.pushed(&shop.id).await;
        assert_eq!(zero.state, DeployState::Ready, "{:?}", zero.reason);
        assert_eq!(shop.live().await, None, "nobody asked for it");
        let first = shop.works().await;
        assert_eq!(shop.live().await.as_ref(), Some(&first.id));
        assert_eq!(shop.visit("/").await, ok("version one"));

        let files = [("index.html".to_owned(), Secret::from("version two"))].into();
        shop.change(|change| change.files = Some(files)).await;
        assert_eq!(shop.deploy().await.state, DeployState::Ready);
        assert_eq!(shop.live().await, Some(first.id));
        assert_eq!(shop.visit("/").await, ok("version one"));
    });
}

#[test]
fn a_broken_version_changes_nothing() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "shop", Stack::new(site("one"))).await;
        let good = shop.works().await;
        let before = shop.docker_id("web");
        shop.change(|change| change.timeout_seconds = Some(8)).await;

        // Found out before the old version is touched.
        let missing = site("two").replace("busybox:1.37", "busybox:not-there");
        shop.change(|change| change.compose = Some(missing.into())).await;
        world.wants_messages().await;
        let failed = shop.deploy().await;
        assert_eq!(failed.state, DeployState::Failed);
        assert!(failed.reason.unwrap().contains("busybox:not-there"));
        let told = world.told_of_failures().await;
        assert_eq!(told.len(), 1);
        assert_eq!(told[0]["title"], "shop did not deploy");
        assert_eq!(shop.docker_id("web"), before);

        let cases = [
            (site("two").replace("httpd -f", "httpd -f -p 81"), "port 80"),
            (site("two").replace("httpd -f", "echo no database; exit 3 #"), "no database"),
            (
                format!(
                    "{}  other: {{ image: 'busybox:1.37', command: 'false', restart: 'no' }}\n",
                    site("two")
                ),
                "other",
            ),
        ];
        for (file, word) in cases {
            shop.change(|change| change.compose = Some(file.clone().into())).await;
            let failed = shop.deploy().await;
            let reason = failed.reason.unwrap_or_default();
            assert_eq!(failed.state, DeployState::Failed, "{file}");
            assert!(reason.contains(word), "{file}: {reason}");
            assert_eq!(shop.live().await.as_ref(), Some(&good.id));
            assert_eq!(shop.visit("/").await, ok("one"));
            assert_eq!(runs(&shop.container("other")), None);
        }
        // The first version of a project leaves nothing behind.
        let mut stack = Stack::new(site("x").replace("httpd -f", "exit 3 #"));
        stack.timeout_seconds = 3;
        let other = Shop::new(&world, "other", stack).await;
        assert_eq!(other.deploy().await.state, DeployState::Failed);
        assert_eq!(runs(&other.container("web")), None);
    });
}

#[test]
fn a_service_keeps_its_name_in_a_reason_although_a_secret_is_the_same() {
    run(async {
        let world = World::new().await;
        let file = site("one").replace("  web:", "  metabase:");
        let print = "echo the word is metabase and hunter2-hunter2; exit 3 #";
        let mut stack = Stack::new(file.replace("httpd -f", print));
        stack.env.insert("DB_USER".into(), "metabase".into());
        stack.env.insert("DB_PASSWORD".into(), "hunter2-hunter2".into());
        stack.timeout_seconds = 4;
        let shop = Shop::new(&world, "shop", stack).await;
        let failed = shop.deploy().await;
        let (reason, log) = (failed.reason.unwrap(), world.log(&failed.id).await.join("\n"));
        assert!(reason.starts_with("metabase: "), "{reason}");
        assert!(reason.contains("the word is *** and ***"), "{reason}");
        assert!(log.contains("Starting metabase") && log.contains(&reason), "{log}");
        assert!(!log.contains("is metabase") && !log.contains("hunter2"), "{log}");
    });
}

#[test]
fn two_pages_of_one_service_have_an_address_each() {
    run(async {
        let world = World::new().await;
        let mut stack = Stack::new(
            "services:\n  web:\n    image: busybox:1.37\n    init: true\n    command: ['sh', '-c', \
             'mkdir /a /b; echo a > /a/index.html; echo b > /b/index.html; httpd -p 81 -h /a; \
             httpd -p 82 -h /b; httpd -f -h /etc']\n  front:\n    image: busybox:1.37\n    \
             init: true\n    command: httpd -f -h /etc\n",
        );
        stack.web = vec![
            Web { path: "/passwd".into(), ..Web::new("front", 80) },
            Web::new("web", 81),
            Web { host: Some("Own.Test".into()), ..Web::new("web", 82) },
        ];
        let shop = Shop::new(&world, "pages", stack).await;
        domain(&world, &shop.id, "own.test").await;
        // Somebody chose this one under Domains. It needs no settings of the project.
        domain(&world, &shop.id, "chosen.test").await;
        let row = domains::Entity::find().filter(domains::Column::Host.eq("chosen.test"));
        let mut row = row.one(world.cx.db.read()).await.unwrap().unwrap().into_active_model();
        (row.service, row.port) = (Set(Some("web".into())), Set(Some(82)));
        let tx = world.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.works().await;
        assert_eq!(shop.visit("/passwd").await.0, 200);
        let page = async |host: &str| {
            // Caddy makes the certificate of a new site just after it has the site.
            for _ in 0..50 {
                if let Ok((200, text)) = world.visit(host, "/").await {
                    return text.trim().to_owned();
                }
                sleep(Duration::from_millis(100)).await;
            }
            panic!("{host} does not answer")
        };
        assert_eq!(page("pages--web.apps.test").await, "a");
        assert_eq!(page("pages--web-82.apps.test").await, "b");
        assert_eq!(page("own.test").await, "b");
        assert_eq!(page("chosen.test").await, "b");
    });
}

#[test]
fn projects_do_not_mix_up_their_names() {
    run(async {
        let world = World::new().await;
        let file = |text: &str| {
            format!(
                "{}  ask: {{ image: 'busybox:1.37', init: true, command: sleep 1000 }}\n",
                site(text)
            )
        };
        let one = Shop::new(&world, "one", Stack::new(file("one"))).await;
        let two = Shop::new(&world, "two", Stack::new(file("two"))).await;
        one.works().await;
        two.works().await;
        for (shop, own) in [(&one, "one"), (&two, "two")] {
            assert_eq!(shop.sh("ask", "wget -qO- http://web/"), own);
            assert_eq!(shop.sh("web", "wget -qO- http://web/"), own);
            assert_eq!(shop.sh("ask", "wget -qO- http://one--web/"), "one");
            assert_eq!(shop.visit("/").await, ok(own));
        }
    });
}

#[test]
fn a_project_from_git_is_built_and_keeps_what_it_wrote() {
    run(async {
        let world = World::new().await;
        // Only its repository is used.
        let repo = world.app("code").await;
        let file = r#"
services:
  web:
    build: { context: ./app, args: { WORD: "${WORD}" } }
    init: true
    env_file: .env
    environment: { AT: "${PODNEST_COMMIT} ${PODNEST_BRANCH} ${PODNEST_URL}" }
    ports: [ "8080:80" ]
    volumes: [ "./conf:/conf", "./data:/data" ]
"#;
        let dockerfile = "FROM busybox:1.37\nARG WORD\nCOPY . /www\nRUN echo $WORD > /www/word\n\
                          ARG PODNEST_COMMIT\nRUN echo $PODNEST_COMMIT > /www/commit\n\
                          CMD echo $GREETING > /www/greeting; exec httpd -f -h /www\n";
        let push = |page: &str, conf: &str, more: &[(&str, &str)]| {
            let files = [
                ("deploy/compose.yaml", file),
                ("deploy/app/Dockerfile", dockerfile),
                ("deploy/app/index.html", page),
                ("deploy/conf/a", conf),
                ("deploy/conf/b", "b1 $HOME ${WORD}"),
            ];
            repo.push(&[&files, more].concat())
        };
        let more =
            ["old", "deep/old", "changed", "turns"].map(|path| format!("deploy/conf/{path}"));
        let commit = push("one", "a1", &more.each_ref().map(|path| (path.as_str(), "first")));
        let mut stack = Stack::new("");
        stack.path = Some("deploy/compose.yaml".into());
        stack.env.insert("WORD".into(), "built".into());
        stack.env.insert("GREETING".into(), "hello".into());
        let mut new = CreateCompose::new(&world.environment, "shop", stack);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(repo.repo());
        new.source = Some(source);
        let shop = Shop::from(&world, new).await;

        let first = shop.works().await;
        assert_eq!(first.commit_sha.as_ref(), Some(&commit));
        assert_eq!(shop.visit("/commit").await, ok(&commit));
        let at = format!("{commit} main https://shop.apps.test");
        assert_eq!(shop.sh("web", "echo $AT"), at);
        assert_eq!(shop.sh("web", "env | grep ^PODNEST_ | wc -l"), "0", "not without being named");
        // Only a deploy knows what a file from Git may use. The limits of a team count it.
        let row = services::Entity::find_by_id(&shop.id).one(world.cx.db.read()).await;
        assert_eq!(row.unwrap().unwrap().settings.0["total_memory_mb"], json!(1024));
        assert_eq!(shop.visit("/").await, ok("one"));
        assert_eq!(shop.visit("/word").await, ok("built"));
        assert_eq!(shop.visit("/greeting").await, ok("hello"));
        assert_eq!(shop.sh("web", "cat /conf/a /conf/b"), "a1b1 $HOME ${WORD}");
        shop.sh("web", "echo mine > /conf/b; echo mine > /conf/changed; echo kept > /data/x");

        // What is deleted there goes here too, unless the app changed it.
        push("two", "a2", &[("deploy/conf/turns/inside", "second")]);
        shop.works().await;
        let all = "./a ./b ./changed ./turns/inside";
        assert_eq!(shop.sh("web", "cd /conf; find . -type f | sort | xargs"), all);
        assert_eq!(shop.visit("/").await, ok("two"));
        assert_eq!(shop.sh("web", "cat /conf/a /conf/b /data/x"), "a2mine\nkept");

        // Going back needs neither Git nor a build.
        std::fs::remove_dir_all(&repo.folder).unwrap();
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(shop.live().await, Some(first.id));
        assert_eq!(shop.visit("/").await, ok("one"));
        assert_eq!(shop.sh("web", "cat /conf/a /conf/b /data/x"), "a1mine\nkept");
        assert_eq!(
            shop.sh("web", "cat /conf/old /conf/deep/old /conf/turns /conf/changed"),
            "firstfirstfirstmine"
        );
    });
}

/// Somebody else has an image with the same name in the registry.
#[test]
fn services_share_the_image_that_one_of_them_builds() {
    run(async {
        let world = World::new().await;
        let registry = Registry::start().await;
        let image = registry.publish("acme/shop:1", "a stranger");
        let file = format!(
            "services:\n  web: {{ build: ., image: '{image}', expose: [3000] }}\n  \
             another: {{ image: '{image}' }}\n"
        );
        let mut stack = Stack::new(file);
        let dockerfile = "FROM busybox:1.37\nRUN mkdir /www && echo ours > /www/index.html\n\
                          CMD [\"httpd\", \"-f\", \"-p\", \"3000\", \"-h\", \"/www\"]\n";
        stack.files.insert("Dockerfile".into(), dockerfile.into());
        let shop = Shop::new(&world, "shop", stack).await;
        let deploy = shop.works().await;
        let log = world.log(&deploy.id).await.join("\n");
        assert!(log.contains("another uses the image that web builds"), "{log}");
        assert!(!log.contains("Downloading"), "{log}");
        let id = |name: &str| docker(&["inspect", "-f", "{{.Image}}", &shop.container(name)]);
        assert_eq!(id("web"), id("another"));
        assert_eq!(shop.visit("/").await, ok("ours"));
        assert_eq!(shop.sh("another", "cat /www/index.html"), "ours");

        // It is not downloaded later either.
        docker(&["rm", "-f", &shop.container("web"), &shop.container("another")]);
        docker(&["rmi", "-f", &format!("podnest-app/{}:{}-web", shop.id, deploy.id)]);
        world.act(RestartCompose::new(&shop.id)).await;
        world.finish().await;
        assert_eq!(runs(&shop.container("another")), None);
    });
}

#[test]
fn a_build_gets_only_the_env_vars_that_are_for_it() {
    run(async {
        let world = World::new().await;
        let file = "services: { web: { build: { context: ., args: [CHOSEN] }, expose: [80], \
                    environment: [RUNS] } }";
        let mut stack = Stack::new(file);
        let dockerfile = "FROM busybox:1.37\nARG CHOSEN\n\
            RUN --mount=type=secret,id=BUILDS --mount=type=secret,id=RUNS \
            --mount=type=secret,id=FILE mkdir /www; cd /run/secrets; \
            echo $(ls) ${#CHOSEN} > /www/index.html\n\
            CMD echo $RUNS > /www/runs; exec httpd -f -h /www\n";
        stack.files.insert("Dockerfile".into(), dockerfile.into());
        stack.files.insert(".env".into(), "FILE=from a file\n".into());
        let shop = Shop::new(&world, "shop", stack).await;
        for (name, build_time) in [("BUILDS", true), ("RUNS", false), ("CHOSEN", false)] {
            let value = Secret::from(format!("value-of-{name}"));
            let mut var = CreateEnvVar::new(ScopeType::Service, &shop.id, name, value);
            var.build_time = build_time;
            world.act(var).await;
        }
        shop.works().await;
        // The file itself passes one on, so that one arrives.
        assert_eq!(shop.visit("/").await, ok("BUILDS FILE 15"));
        assert_eq!(shop.visit("/runs").await, ok("value-of-RUNS"));
    });
}

#[test]
fn a_service_gets_the_time_to_stop_that_it_asks_for() {
    run(async {
        let world = World::new().await;
        let file = r#"
services:
  web:
    image: busybox:1.37
    init: true
    stop_grace_period: 40s
    environment: { ROUND: "${ROUND}" }
    command:
      - sh
      - -c
      - |
        trap 'kill $$!; sleep 12; echo $$ROUND >> /data/ended; exit' TERM
        touch /data/ready
        httpd -f -p 80 -h /data & wait
    expose: [80]
    volumes: [ "data:/data" ]
volumes: { data: {} }
"#;
        let mut stack = Stack::new(file);
        stack.env.insert("ROUND".into(), "one".into());
        let shop = Shop::new(&world, "shop", stack).await;
        shop.works().await;
        assert!(shop.visit("/ready").await.0 == 200);
        // Each way to end a container gives it the time.
        world.act(RestartCompose::new(&shop.id)).await;
        world.finish().await;
        assert_eq!(shop.sh("web", "cat /data/ended"), "one");
        world.act(StopCompose { id: shop.id.clone() }).await;
        world.finish().await;
        world.act(StartCompose { id: shop.id.clone() }).await;
        world.finish().await;
        assert_eq!(shop.sh("web", "cat /data/ended"), "one\none");
    });
}

#[test]
fn a_build_can_stop_at_a_stage_and_ask_for_named_secrets() {
    run(async {
        let world = World::new().await;
        let file = r#"
services:
  web:
    build: { context: ., target: page, secrets: [ token, { source: text, target: other } ] }
    expose: [80]
secrets:
  token: { environment: NPM_TOKEN }
  text: { file: ./note.txt }
"#;
        let mut stack = Stack::new(file);
        let dockerfile = "FROM busybox:1.37 AS page\n\
            RUN --mount=type=secret,id=token --mount=type=secret,id=other mkdir /www; \
            cd /run/secrets; cat token other | wc -c > /www/index.html\n\
            CMD [\"httpd\", \"-f\", \"-h\", \"/www\"]\nFROM page\nRUN false\n";
        stack.files.insert("Dockerfile".into(), dockerfile.into());
        stack.files.insert("note.txt".into(), "12345".into());
        stack.env.insert("NPM_TOKEN".into(), "abcdefg".into());
        let shop = Shop::new(&world, "shop", stack).await;
        shop.works().await;
        assert_eq!(shop.visit("/").await, ok("12"));
    });
}

#[test]
fn a_compose_file_in_a_folder_uses_the_folder_above_it() {
    run(async {
        let world = World::new().await;
        let repo = world.app("code").await;
        let file = r#"
services:
  web:
    build: { context: .., dockerfile: deploy/Dockerfile }
    env_file: ../app.env
    expose: [80]
    volumes: [ "../conf:/conf:ro", "./own:/own:ro" ]
  second:
    build: { context: ../app, dockerfile: ../deploy/Dockerfile.second }
"#;
        let serve = "CMD echo $GREETING > /www/greeting; exec httpd -f -h /www\n";
        repo.push(&[
            ("deploy/compose.yaml", file),
            ("deploy/Dockerfile", &format!("FROM busybox:1.37\nCOPY app /www\n{serve}")),
            ("deploy/Dockerfile.second", "FROM busybox:1.37\nCOPY . /app\nCMD sleep 1000\n"),
            ("deploy/own/a", "own"),
            ("app/index.html", "from above"),
            ("app.env", "WORD=hello\nGREETING=${WORD}\n"),
            ("conf/a", "conf"),
        ]);
        let mut stack = Stack::new("");
        stack.path = Some("deploy/compose.yaml".into());
        let mut new = CreateCompose::new(&world.environment, "shop", stack);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(repo.repo());
        new.source = Some(source);
        let shop = Shop::from(&world, new).await;
        shop.works().await;
        assert_eq!(shop.visit("/").await, ok("from above"));
        assert_eq!(shop.visit("/greeting").await, ok("hello"));
        assert_eq!(shop.sh("web", "cat /conf/a /own/a"), "confown");
        assert_eq!(shop.sh("second", "cat /app/index.html"), "from above");

        for outside in ["../../conf:/conf", "../../../etc:/conf"] {
            repo.push(&[("deploy/compose.yaml", &file.replace("../conf:/conf", outside))]);
            let failed = shop.deploy().await;
            let why = failed.reason.unwrap();
            assert!(why.contains("outside the project"), "{why}");
        }
        assert_eq!(shop.visit("/").await, ok("from above"));
    });
}

#[test]
fn a_project_from_git_has_files_of_its_own_over_those_from_there() {
    run(async {
        let world = World::new().await;
        let repo = world.app("code").await;
        let file = r#"
services:
  web:
    build: ./app
    init: true
    expose: [80]
    volumes: [ "./secret.conf:/secret.conf:ro" ]
  other:
    image: busybox:1.37
    command: sleep 1000
    volumes: [ "./conf:/conf:ro" ]
"#;
        repo.push(&[
            ("deploy/compose.yaml", file),
            ("deploy/app/Dockerfile", "FROM busybox:1.37\nCOPY . /www\nCMD httpd -f -h /www\n"),
            ("deploy/app/index.html", "from Git"),
            ("deploy/conf/a", "a"),
            ("deploy/conf/b", "b"),
        ]);
        let mut stack = Stack::new("");
        stack.path = Some("deploy/compose.yaml".into());
        stack.env.insert("WORD".into(), "swordfish".into());
        let own = |secret: &str| {
            let all = [("secret.conf", secret), ("app/index.html", "own"), ("conf/b", "own")];
            all.map(|(path, text)| (path.to_owned(), Secret::from(text))).into()
        };
        stack.files = own("${WORD}");
        let mut new = CreateCompose::new(&world.environment, "shop", stack);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(repo.repo());
        new.source = Some(source);
        let shop = Shop::from(&world, new).await;
        let first = shop.works().await;
        assert!(
            !world.log(&first.id).await.join("\n").contains("secret.conf"),
            "nothing is missing"
        );
        assert_eq!(shop.visit("/").await, ok("own"));
        assert_eq!(shop.sh("web", "cat /secret.conf"), "swordfish");
        assert_eq!(shop.sh("other", "cat /conf/a /conf/b"), "aown");

        // Only the service that uses it starts again.
        let other = shop.docker_id("other");
        shop.change(|change| change.files = Some(own("new ${WORD}"))).await;
        shop.works().await;
        assert_eq!(shop.sh("web", "cat /secret.conf"), "new swordfish");
        assert_eq!(shop.docker_id("other"), other);

        world.act(Rollback { deploy_id: first.id }).await;
        world.finish().await;
        assert_eq!(shop.sh("web", "cat /secret.conf"), "swordfish");

        let files = [("compose.yaml".to_owned(), Secret::from("x"))].into();
        shop.change(|change| change.files = Some(files)).await;
        let why = shop.deploy().await.reason.unwrap();
        assert!(why.contains("the name of the Compose file"), "{why}");
    });
}

#[test]
fn copies_of_a_service_share_its_visitors() {
    run(async {
        let world = World::new().await;
        let file = |text: &str, copies: u16| {
            let serve = "mkdir -p /www; hostname > /www/who; echo $TEXT > /www/index.html; \
                         exec httpd -f -h /www";
            Secret::from(format!(
                "services:\n  web:\n    image: busybox:1.37\n    init: true\n    expose: [80]\n    \
                 environment: {{ TEXT: {text} }}\n    command: ['sh', '-c', {serve:?}]\n    \
                 deploy: {{ replicas: {copies} }}\n  ask:\n    image: busybox:1.37\n    \
                 command: sleep 1000\n  data:\n    image: busybox:1.37\n    command: sleep 1000\n    \
                 volumes: [ '/data' ]\n    deploy: {{ replicas: 2 }}\n"
            )
            .replace("$TEXT", "$$TEXT"))
        };
        let mut stack = Stack::new("");
        stack.compose = file("one", 3);
        let shop = Shop::new(&world, "shop", stack).await;
        let first = shop.works().await;
        let log = world.log(&first.id).await.join("\n");
        assert!(log.contains("web runs 3 times"), "{log}");
        assert!(log.contains("data runs once, because it keeps data"), "{log}");
        assert_eq!(first.settings.0["total_memory_mb"], json!(5 * 1024));
        let names: Vec<_> = shop.states().await.into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["ask", "data", "web", "web.2", "web.3"]);
        let all = async || {
            let mut all = std::collections::BTreeSet::new();
            for _ in 0..60 {
                let (status, who) = shop.visit("/who").await;
                assert_eq!(status, 200);
                all.insert(who);
            }
            all.len()
        };
        assert_eq!(all().await, 3);
        let inside = "for n in $(seq 30); do wget -qO- http://web/who; done | sort -u | wc -l";
        assert_eq!(shop.sh("ask", inside).trim(), "3");

        // One of them is gone, and comes back with the next repair.
        docker(&["rm", "-f", &shop.container("web-copy-2")]);
        assert_eq!(all().await, 2);
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(all().await, 3);

        // An update loses no visitor, and all of the new ones get some.
        shop.change(|change| change.compose = Some(file("two", 3))).await;
        let done = Cell::new(false);
        let visits = async {
            let mut seen = Vec::new();
            while !done.get() {
                seen.push(shop.visit("/").await);
                sleep(Duration::from_millis(20)).await;
            }
            seen
        };
        let (seen, second) = tokio::join!(visits, async {
            let second = shop.works().await;
            done.set(true);
            second
        });
        assert!(seen.iter().all(|one| *one == ok("one") || *one == ok("two")), "{seen:?}");
        assert_eq!((shop.visit("/").await, all().await), (ok("two"), 3));
        docker(&["rm", "-f", &shop.container("web-copy-3")]);
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(all().await, 3);

        // What did not change keeps running when there are more or fewer.
        let web = shop.docker_id("web");
        shop.change(|change| change.compose = Some(file("two", 4))).await;
        shop.works().await;
        assert_eq!((all().await, shop.docker_id("web")), (4, web.clone()));
        shop.change(|change| change.compose = Some(file("two", 1))).await;
        shop.works().await;
        assert_eq!((all().await, shop.docker_id("web")), (1, web));

        // Going back gives all copies again.
        world.act(Rollback { deploy_id: second.id }).await;
        world.finish().await;
        assert_eq!(all().await, 3);
    });
}

/// Most programs keep a connection open for the next visitor. All visitors come through Caddy, so
/// the copy with that connection would get all of them.
#[test]
fn copies_that_keep_connections_open_share_their_visitors() {
    run(async {
        let world = World::new().await;
        let file = |copies: u16| {
            Secret::from(format!(
                "services:\n  web:\n    image: caddy:2.11.9-alpine\n    expose: [80]\n    \
                 command: ['sh', '-c', 'caddy respond --listen :80 $$(hostname)']\n    \
                 deploy: {{ replicas: {copies} }}\n"
            ))
        };
        let mut stack = Stack::new("");
        stack.compose = file(3);
        let shop = Shop::new(&world, "shop", stack).await;
        shop.works().await;
        // How many visitors each copy got, the one with the fewest first.
        let shares = async |at_once: usize| {
            let mut counts = std::collections::BTreeMap::<String, usize>::new();
            for _ in 0..90 / at_once {
                let visits = (0..at_once).map(|_| shop.visit("/"));
                for (status, who) in futures_util::future::join_all(visits).await {
                    assert_eq!(status, 200);
                    *counts.entry(who).or_default() += 1;
                }
            }
            let mut counts: Vec<_> = counts.into_values().collect();
            counts.sort_unstable();
            counts
        };
        for at_once in [1, 15] {
            let got = shares(at_once).await;
            assert!(got.len() == 3 && got[0] >= 12, "{at_once} at once: {got:?}");
        }

        // One that is gone costs no visitor, and the others take its part.
        docker(&["rm", "-f", &shop.container("web-copy-2")]);
        let got = shares(1).await;
        assert!(got.len() == 2 && got[0] >= 20, "{got:?}");
        compose::repair(&world.engine).await.unwrap();
        sleep(Duration::from_secs(1)).await;
        assert_eq!(shares(1).await.len(), 3);

        // Fewer and more of them, while visitors come.
        for copies in [2, 4] {
            shop.change(|change| change.compose = Some(file(copies))).await;
            let done = Cell::new(false);
            let visits = async {
                let mut seen = Vec::new();
                while !done.get() {
                    seen.push(shop.visit("/").await.0);
                    sleep(Duration::from_millis(20)).await;
                }
                seen
            };
            let (seen, _) = tokio::join!(visits, async {
                shop.works().await;
                done.set(true);
            });
            assert!(seen.iter().all(|status| *status == 200), "{copies}: {seen:?}");
            sleep(Duration::from_secs(1)).await;
            let got = shares(1).await;
            assert!(got.len() == usize::from(copies) && got[0] >= 9, "{copies}: {got:?}");
        }
        // Between one and several, Caddy gets new settings. `routes.rs` is about the visitors then.
        for copies in [1, 3] {
            shop.change(|change| change.compose = Some(file(copies))).await;
            shop.works().await;
            sleep(Duration::from_secs(1)).await;
            assert_eq!(shares(1).await.len(), usize::from(copies));
        }
    });
}

/// It has nothing to do, so it looks like the best one for the next visitor.
#[test]
fn a_copy_that_does_not_listen_costs_no_visitor() {
    run(async {
        let world = World::new().await;
        let serve = "mkdir -p /www/cgi-bin; cd /www/cgi-bin; \
                     printf '#!/bin/sh\\nsleep 0.3; echo; hostname\\n' > who; chmod +x who; \
                     httpd -h /www; exec sleep 1000";
        let file = format!(
            "services:\n  web:\n    image: busybox:1.37\n    init: true\n    expose: [80]\n    \
             command: ['sh', '-c', {serve:?}]\n    deploy: {{ replicas: 3 }}\n"
        );
        let shop = Shop::new(&world, "shop", Stack::new(file)).await;
        shop.works().await;
        assert_eq!(shop.visit("/cgi-bin/who").await.0, 200);
        // Its container still runs, like while a program starts.
        shop.sh("web-copy-2", "killall httpd");
        let visitors = (0..12).map(async |_| {
            let mut seen = Vec::new();
            for _ in 0..10 {
                seen.push(shop.visit("/cgi-bin/who").await);
            }
            seen
        });
        let seen = futures_util::future::join_all(visitors).await.concat();
        let lost: Vec<_> = seen.iter().filter(|(status, _)| *status != 200).collect();
        assert!(lost.is_empty(), "{} of {}: {lost:?}", lost.len(), seen.len());
        let who: std::collections::BTreeSet<_> = seen.into_iter().map(|(_, who)| who).collect();
        assert_eq!(who.len(), 2);
    });
}

/// Another container asks the server at its address in Docker's network, so it is a stranger there.
fn from_outside(port: u16) -> String {
    let gateway = "ip route | awk '/default/ { print $3 }'";
    let ask = format!("wget -qO- -T 3 http://$({gateway}):{port}/ || echo closed");
    docker(&["run", "--rm", "busybox:1.37", "sh", "-c", &ask]).trim().to_owned()
}

#[test]
fn ports_that_the_file_keeps_on_the_server_stay_there() {
    run(both(|db| async move {
        let world = World::on(db).await;
        // Held until all are chosen, so that they differ.
        let free = [(); 4].map(|()| TcpListener::bind("0.0.0.0:0").unwrap());
        let [open, four, six, long] = free.map(|one| one.local_addr().unwrap().port());
        let mut file = "services:\n".to_owned();
        for (name, port) in [
            ("open", format!("'{open}:80'")),
            ("four", format!("'127.0.0.1:{four}:80'")),
            ("six", format!("'[::1]:{six}:80'")),
            ("long", format!("{{ target: 80, published: {long}, host_ip: 127.0.0.1 }}")),
        ] {
            file += &format!(
                "  {name}:\n    image: busybox:1.37\n    init: true\n    ports: [{port}]\n    \
                 command: ['sh', '-c', 'mkdir /www; echo {name} > /www/index.html; httpd -f -h /www']\n"
            );
        }
        let mut stack = Stack::new(file);
        stack.open_ports = true;
        let shop = Shop::new(&world, "shop", stack).await;
        let row = shop.works().await;
        assert!(!world.log(&row.id).await.join("\n").contains("closed"));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (name, port) in [("open", open), ("four", four), ("six", six), ("long", long)] {
            let answer = client.get(format!("http://127.0.0.1:{port}/")).send().await.unwrap();
            assert_eq!(answer.text().await.unwrap().trim(), name);
            let expected = if name == "open" { "open" } else { "closed" };
            assert_eq!(from_outside(port), expected, "{name}");
        }

        // An address that nobody can keep is no mistake until its port is to be opened.
        let file = site("other") + "    ports: ['192.0.2.7:8080:80']\n";
        let other = Shop::new(&world, "other", Stack::new(file)).await;
        let first = other.works().await;
        let log = world.log(&first.id).await.join("\n");
        assert!(log.contains("Port 8080 of the server stays closed"), "{log}");
        assert!(log.contains("Open its ports on the server"), "{log}");
        other.change(|change| change.open_ports = Some(true)).await;
        let refused = other.deploy().await;
        assert_eq!(refused.state, DeployState::Failed);
        assert!(refused.reason.unwrap().contains("127.0.0.1"));
        assert_eq!(other.live().await, Some(first.id));
    }));
}

/// A server that answers each packet, as games and DNS do.
#[test]
fn udp_ports_open_like_all_others() {
    run(async {
        let world = World::new().await;
        let udp = UdpSocket::bind("0.0.0.0:0").unwrap();
        let tcp = [(); 2].map(|()| TcpListener::bind("0.0.0.0:0").unwrap());
        let [one, two] = tcp.each_ref().map(|one| one.local_addr().unwrap().port());
        let port = udp.local_addr().unwrap().port();
        drop((udp, tcp));
        let file = format!(
            "services:\n  web:\n    image: busybox:1.37\n    init: true\n    \
             ports: ['{one}:53', '{two}:53', '{port}:53/udp']\n    \
             command: ['sh', '-c', 'mkdir /www; echo page > /www/index.html; \
             httpd -p 53 -h /www; \
             while :; do nc -u -l -s 0.0.0.0 -p 53 -e echo packet; done']\n"
        );
        let shop = Shop::new(&world, "shop", Stack::new(file)).await;
        let closed = shop.works().await;
        let log = world.log(&closed.id).await.join("\n");
        assert!(log.contains(&format!("{port}/udp")) && log.contains(&two.to_string()), "{log}");
        shop.change(|change| change.open_ports = Some(true)).await;
        shop.works().await;
        for port in [one, two] {
            assert_eq!(from_outside(port), "page");
        }
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        socket.send_to(b"hello", ("127.0.0.1", port)).unwrap();
        let mut answer = [0; 100];
        let length = socket.recv(&mut answer).unwrap();
        assert_eq!(answer[..length].trim_ascii(), b"packet");
    });
}

#[test]
fn a_port_that_is_no_website_needs_no_page() {
    run(async {
        let world = World::new().await;
        // Like a game: it answers, but not in HTTP.
        let game = "services:\n  game:\n    image: busybox:1.37\n    init: true\n    \
                    ports: [\"7000:7000\"]\n    command: nc -lk -p 7000 -e cat\n";
        let shop = Shop::new(&world, "game", Stack::new(game)).await;
        let first = shop.works().await;
        assert_eq!(shop.live().await.as_ref(), Some(&first.id));
        let settings = StackSettings::read(&first.settings.0).unwrap();
        assert_eq!((settings.web, settings.not_a_website), (vec![], Some(Web::new("game", 7000))));
        let log = world.log(&first.id).await.join("\n");
        assert!(log.contains("does not speak HTTP"), "{log}");
        let container = shop.docker_id("game");
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(shop.docker_id("game"), container, "it is right as it is");
        // Known by now, so the next version does not have to find it out again.
        let second = shop.works().await;
        let log = world.log(&second.id).await.join("\n");
        assert!(!log.contains("does not speak HTTP"), "{log}");

        // A website that is broken is still a website.
        let broken = game.replace("-e cat", "-e printf 'HTTP/1.1 500 Broken\\r\\n\\r\\n'");
        let mut broken = Stack::new(broken);
        broken.timeout_seconds = 15;
        let broken = Shop::new(&world, "broken", broken).await.deploy().await;
        assert_eq!(broken.state, DeployState::Failed);
        assert!(broken.reason.as_ref().unwrap().contains("the error 500"), "{:?}", broken.reason);
    });
}

#[test]
fn an_environment_without_room_is_told_before_anything_starts() {
    run(async {
        let world = World::new().await;
        let one = |number| format!("  s{number}: {{ image: 'busybox:1.37', command: sleep 99 }}\n");
        let text = format!("services:\n{}", (0..61).map(one).collect::<String>());
        let shop = Shop::new(&world, "many", Stack::new(text)).await;
        let deploy = shop.deploy().await;
        let reason = deploy.reason.unwrap_or_default();
        assert!(reason.contains("This environment has room for 60 containers"), "{reason}");
        assert_eq!(shop.states().await, []);
    });
}

#[test]
fn a_service_that_ends_well_runs_once() {
    run(async {
        let world = World::new().await;
        let once = |command: &str| {
            let text = site("one");
            format!("{text}  once:\n    image: busybox:1.37\n    command: {command}\n")
        };
        let shop = Shop::new(&world, "shop", Stack::new(once("echo done"))).await;
        let first = shop.works().await;
        assert_eq!(shop.visit("/").await, ok("one"));
        let log = world.log(&first.id).await.join("\n");
        assert!(log.contains("once ended without an error"), "{log}");
        let finished = ("once".to_owned(), PartState::Finished);
        assert!(shop.states().await.contains(&finished));
        let container = shop.docker_id("once");
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(shop.docker_id("once"), container, "it does not run again");

        // The next version knows it, and runs it once.
        let second = shop.works().await;
        assert!(shop.states().await.contains(&finished));
        let log = world.log(&second.id).await.join("\n");
        assert!(!log.contains("once ended without an error"), "{log}");
        assert_eq!(docker(&["logs", &shop.container("once")]), "done");

        // As a server, it has to run again.
        let server = once("sleep 1000");
        shop.change(|change| change.compose = Some(server.into())).await;
        shop.works().await;
        let policy = "{{.HostConfig.RestartPolicy.Name}}";
        assert_eq!(docker(&["inspect", "-f", policy, &shop.container("once")]), "unless-stopped");
    });
}

#[test]
fn a_known_task_has_no_copies() {
    run(async {
        let world = World::new().await;
        let text = site("one");
        let file = format!(
            "{text}  once:\n    image: busybox:1.37\n    command: echo done\n    \
             deploy: {{ replicas: 3 }}\n"
        );
        let shop = Shop::new(&world, "shop", Stack::new(file)).await;
        shop.works().await;
        // It may have been a server, so the first version runs all three.
        assert_eq!(shop.states().await.len(), 4);

        let second = shop.works().await;
        let names: Vec<_> = shop.states().await.into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["once", "web"]);
        let log = world.log(&second.id).await.join("\n");
        assert!(log.contains("once runs once, because it is a task."), "{log}");
        assert!(!log.contains("once runs 3 times"), "{log}");
        assert_eq!(second.settings.0["total_memory_mb"], json!(2 * 1024));
    });
}

#[test]
fn a_file_that_the_compose_file_mounts_and_nobody_added_is_named() {
    run(async {
        let world = World::new().await;
        let repo = world.app("code").await;
        let file = r#"
services:
  web:
    image: busybox:1.37
    init: true
    command: [ "sh", "-c", "cat /app.conf && exec httpd -f -h /data" ]
    expose: [80]
    volumes: [ "./app.conf:/app.conf", "./there.conf:/there.conf", "./data:/data" ]
"#;
        repo.push(&[
            ("compose.yaml", file),
            ("there.conf", "x"),
            (".gitignore", "app.conf"),
            ("app.conf", "x"),
        ]);
        let mut stack = Stack::new("");
        stack.timeout_seconds = 5;
        let mut new = CreateCompose::new(&world.environment, "shop", stack.clone());
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(repo.repo());
        new.source = Some(source);
        let shop = Shop::from(&world, new).await;

        let failed = shop.deploy().await;
        let (reason, log) = (failed.reason.unwrap(), world.log(&failed.id).await.join("\n"));
        assert_eq!(failed.state, DeployState::Failed);
        assert!(reason.starts_with("\"./app.conf\" is missing"), "{reason}");
        assert!(reason.contains("directory"), "{reason}");
        let named = "the file \"./app.conf\" is not in the repository, so web gets";
        assert!(log.contains(named), "{log}");
        assert!(log.contains("\n\"./data\" is not in the repository"), "{log}");
        assert!(!log.contains("there.conf"), "{log}");

        // Now it is there. The folder that took its place goes away.
        repo.push(&[("compose.yaml", file), ("there.conf", "x"), ("app.conf", "x")]);
        let good = shop.works().await;
        assert!(!world.log(&good.id).await.join("\n").contains("app.conf"));

        stack.compose = file.into();
        let pasted = Shop::new(&world, "pasted", stack).await;
        let failed = pasted.deploy().await;
        let log = world.log(&failed.id).await.join("\n");
        assert!(log.contains("\"./app.conf\" is not among the files of the project"), "{log}");
        let reason = failed.reason.unwrap();
        assert!(reason.starts_with("\"./app.conf\" and \"./there.conf\" are"), "{reason}");
    });
}

#[test]
fn a_file_from_git_cannot_take_folders_of_the_server() {
    run(async {
        let world = World::new().await;
        let repo = world.app("code").await;
        let mut stack = Stack::new("");
        stack.server_folders = vec!["/mnt/films:ro".into()];
        let mut new = CreateCompose::new(&world.environment, "shop", stack);
        let mut source = SourceSpec::of(SourceKind::Git);
        source.repo = Some(repo.repo());
        new.source = Some(source);
        let shop = Shop::from(&world, new).await;
        for (more, word) in [
            // Only what the owner agreed to, and only to read.
            ("volumes: [ '/mnt/other:/x' ]", "/mnt/other"),
            ("volumes: [ '/mnt/films:/x' ]", "/mnt/films"),
            ("volumes: [ '/mnt:/x:ro' ]", "/mnt"),
            ("volumes: [ '/var/run/docker.sock:/s' ]", "Docker"),
            ("privileged: true", "privileged"),
            ("network_mode: host", "network_mode"),
        ] {
            repo.push(&[("compose.yaml", &format!("{}    {more}\n", site("x")))]);
            let failed = shop.deploy().await;
            let reason = failed.reason.unwrap_or_default();
            assert_eq!(failed.state, DeployState::Failed, "{more}");
            assert!(reason.contains(word), "{more}: {reason}");
            assert_eq!(runs(&shop.container("web")), None);
        }
        // A link must not lead to the server's own files either.
        repo.push(&[("compose.yaml", &format!("{}    volumes: [ './conf:/conf' ]\n", site("x")))]);
        std::os::unix::fs::symlink("/etc/passwd", repo.folder.join("conf")).unwrap();
        world::git(&repo.folder, &["add", "-A"]);
        world::git(&repo.folder, &["commit", "-q", "-m", "a link"]);
        assert_eq!(shop.deploy().await.state, DeployState::Failed);
    });
}

#[test]
fn repair_follows_the_database() {
    run(async {
        let world = World::new().await;
        let mut stack = shop("page");
        // Two pages, of which one has a domain of its own.
        stack.web = vec![Web::new("web", 8000), Web::new("extra", 80)];
        let extra = site("extra").replace("services:\n  web:", "  extra:");
        stack.compose = SHOP.replace("volumes: { data", &format!("{extra}volumes: {{ data")).into();
        stack.web[1].host = Some("extra.example.com".into());
        let shop = Shop::new(&world, "shop", stack).await;
        for host in ["shop.example.com", "extra.example.com"] {
            domain(&world, &shop.id, host).await;
        }
        shop.works().await;
        let visit = async |host: &str| world.visit(host, "/").await.unwrap().1.trim().to_owned();
        assert_eq!(visit("shop.example.com").await, "page");
        assert_eq!(visit("extra.example.com").await, "extra");
        assert_eq!(visit("shop--extra.apps.test").await, "extra");

        // Its rules hold at every address too, also at the one that a domain brought.
        let mut block = ChangeSiteRules::new(&shop.id);
        block.maintenance = Some(true);
        world.act(block).await;
        world.finish().await;
        for host in
            ["shop.example.com", "extra.example.com", "shop.apps.test", "shop--extra.apps.test"]
        {
            assert_eq!(world.visit(host, "/").await.unwrap().0, 503, "{host}");
        }
        let mut open = ChangeSiteRules::new(&shop.id);
        open.maintenance = Some(false);
        world.act(open).await;
        world.finish().await;

        // The login gate is in front of every address of the project, and only while it is on.
        let gates = async || {
            let sites = sites::of(&world.engine, LOCAL_SERVER).await.unwrap();
            // `web` finds the gate of single deploys at each request.
            let own = |site: &Site| !["deploy.example.com", "*.apps.test"].contains(&&*site.host);
            let sites = sites.into_iter().filter(own);
            sites.map(|site| site.gate).collect::<Vec<_>>()
        };
        assert_eq!(gates().await, vec![None; 4]);
        // Search engines leave out the free addresses, and never a domain of a person.
        for site in sites::of(&world.engine, LOCAL_SERVER).await.unwrap() {
            let is_free = site.host.ends_with(".apps.test");
            let tag = site.headers.get("X-Robots-Tag").map(String::as_str);
            assert_eq!(tag, is_free.then_some("noindex"), "{}", site.host);
        }
        let tx = world.cx.db.begin_write().await.unwrap();
        gate::save(&tx, &shop.id, true).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(gates().await, vec![Some(shop.id.clone()); 4]);
        let tx = world.cx.db.begin_write().await.unwrap();
        gate::save(&tx, &shop.id, false).await.unwrap();
        tx.commit().await.unwrap();

        // In Docker, a volume has the ID of its row, so that it is found when it is deleted for good.
        let rows = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(&shop.id));
        for row in rows.all(world.cx.db.read()).await.unwrap() {
            assert_eq!(docker(&["volume", "inspect", "-f", "{{.Name}}", &row.id]), row.id);
        }

        // Somebody removed one by hand. The others are left alone, and so is the task that ended.
        let (database, task) = (shop.docker_id("db"), shop.docker_id("setup"));
        docker(&["rm", "-f", &shop.container("web")]);
        docker(&["rm", "-f", &shop.container("extra")]);
        repair(&world.engine).await.unwrap();
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(shop.visit_soon("/").await, ok("page"));
        assert_eq!(shop.visit("/starts").await, ok("1"));
        assert_eq!((shop.docker_id("db"), shop.docker_id("setup")), (database, task));

        // In the bin it stops at once, and its data stays.
        world.act(DeleteCompose { id: shop.id.clone() }).await;
        world.finish().await;
        for name in ["web", "setup", "db", "extra"] {
            assert_eq!(runs(&shop.container(name)), None, "{name}");
        }
        world.act(RestoreCompose { id: shop.id.clone() }).await;
        world.finish().await;
        assert_eq!(shop.visit("/starts").await, ok("2"));
        let rows = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(&shop.id));
        let rows = rows.all(world.cx.db.read()).await.unwrap();
        let mut names: Vec<_> = rows.iter().map(|row| (&*row.name, &*row.mount_path)).collect();
        names.sort_unstable();
        let data = ("data", "/var/lib/postgresql/data");
        assert_eq!(names, [data, ("pages", "/www"), ("project files", "")]);
    });
}

/// A version from before Podnest read `COMPOSE_PROFILES` has no images for the services in it.
#[test]
fn an_old_version_starts_no_profile_by_itself() {
    run(async {
        let world = World::new().await;
        let mail = site("mail").replace("services:\n  web:", "  mail:\n    profiles: [dev]");
        let mut stack = Stack::new(format!("{}{mail}", site("page")));
        stack.env.insert("COMPOSE_PROFILES".into(), "dev".into());
        stack.web = vec![Web::new("web", 80)];
        let shop = Shop::new(&world, "shop", stack).await;
        let first = shop.works().await;
        assert_eq!(runs(&shop.container("mail")), Some(true));

        let mut settings = first.settings.0.clone();
        let all = settings.as_object_mut().unwrap();
        assert!(all.remove("reads_profiles").is_some());
        all["images"].as_object_mut().unwrap().remove("mail");
        let mut row = first.into_active_model();
        row.settings = Set(Json(settings));
        let tx = world.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        docker(&["rm", "-f", &shop.container("mail")]);
        // Here the page still knows the name of the other one. Before, it never did.
        compose::repair(&world.engine).await.unwrap();
        let web = shop.docker_id("web");
        compose::repair(&world.engine).await.unwrap();
        assert_eq!((runs(&shop.container("mail")), shop.docker_id("web")), (None, web));

        shop.works().await;
        assert_eq!(runs(&shop.container("mail")), Some(true));
    });
}

/// The repair waits for the database before it starts what is missing. Exactly then, a person deletes
/// the project, and whoever removes it finds its lock taken.
#[test]
fn a_project_that_is_deleted_while_it_is_repaired_does_not_run() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "shop", Stack::new(site("one"))).await;
        shop.works().await;
        docker(&["rm", "-f", &shop.container("web")]);
        let tx = world.cx.db.begin_write().await.unwrap();
        let person = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            services::ActiveModel {
                id: Set(shop.id.clone()),
                deleted_at: Set(Some(world.cx.clock.now_ms())),
                ..Default::default()
            }
            .update(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        };
        let (repaired, ()) = tokio::join!(compose::repair(&world.engine), person);
        repaired.unwrap();
        assert_eq!(runs(&shop.container("web")), None);
    });
}

#[test]
fn one_service_restarts_alone() {
    run(async {
        let world = World::new().await;
        let text = site("one");
        let other = "  other: { image: 'busybox:1.37', init: true, command: sleep 1000 }\n";
        let shop = Shop::new(&world, "shop", Stack::new(text + other)).await;
        shop.works().await;
        let (web, other) = (shop.docker_id("web"), shop.docker_id("other"));
        let part = |name: &str| RestartCompose { id: shop.id.clone(), part: Some(name.to_owned()) };
        world.act(part("other")).await;
        world.finish().await;
        assert_eq!(shop.docker_id("web"), web);
        let after = shop.docker_id("other");
        assert_ne!(after, other);
        // Only once, not with each repair.
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(shop.docker_id("other"), after);
        assert_eq!(shop.visit("/").await, ok("one"));
    });
}

#[test]
fn a_stopped_project_stays_stopped_until_it_is_started() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "shop", Stack::new(site("one"))).await;
        let first = shop.works().await;
        let before = shop.docker_id("web");

        world.act(RestartCompose::new(&shop.id)).await;
        world.finish().await;
        let after = shop.docker_id("web");
        assert_ne!(after, before);
        assert_eq!(shop.visit("/").await, ok("one"));
        // Only once, not with each repair.
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(shop.docker_id("web"), after);

        world.act(StopCompose { id: shop.id.clone() }).await;
        world.finish().await;
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(runs(&shop.container("web")), None);
        let (status, page) = shop.visit("/").await;
        assert!(status == 503 && page.contains("stopped"), "{status} {page}");

        // A deploy that fails leaves it stopped, and one that works starts it.
        shop.change(|change| {
            change.timeout_seconds = Some(4);
            change.compose = Some(site("two").replace("httpd -f", "exit 3 #").into());
        })
        .await;
        assert_eq!(shop.deploy().await.state, DeployState::Failed);
        assert_eq!(runs(&shop.container("web")), None);
        world.act(StartCompose { id: shop.id.clone() }).await;
        world.finish().await;
        assert_eq!(shop.live().await, Some(first.id));
        assert_eq!(shop.visit("/").await, ok("one"));

        world.act(StopCompose { id: shop.id.clone() }).await;
        world.finish().await;
        shop.change(|change| change.compose = Some(site("three").into())).await;
        world.wants(json!(["deploy.live"])).await;
        shop.works().await;
        assert_eq!(world.told_of("deploy.live").await.len(), 1);
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(shop.visit_soon("/").await, ok("three"));
    });
}

#[test]
fn templates_can_start_a_version_themselves() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "shop", Stack::new(site("unused"))).await;
        let save = async |stack: &Stack| {
            let tx = world.cx.db.begin_write().await.unwrap();
            let id = save_version(&world.cx, &tx, &shop.id, stack).await.unwrap();
            tx.commit().await.unwrap();
            id
        };
        let row = services::Entity::find_by_id(&shop.id).one(world.cx.db.read()).await;
        let mut row = row.unwrap().unwrap().into_active_model();
        row.kind = Set(ServiceKind::Template);
        let tx = world.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let mut stack = Stack::new(
            site("one") + "    volumes: ['data:/data', './conf:/conf']\nvolumes: { data: {} }\n",
        );
        stack.files.insert("conf/a".into(), "word=${WORD} $uri".into());
        stack.env.insert("WORD".into(), "yes".into());
        let id = save(&stack).await;
        let engine = &world.engine;
        let _lock = compose::lock(&shop.id).await;
        compose::up(engine, &shop.id, &id).await.unwrap();
        assert_eq!(world.deploy(&id).await.state, DeployState::Ready);
        assert_eq!(shop.live().await, None);
        compose::make_live(engine, &shop.id, &id).await.unwrap();
        assert_eq!(shop.live().await.as_ref(), Some(&id));
        assert_eq!(shop.visit("/").await, ok("one"));
        // A name is filled in only where it has braces and a value.
        assert_eq!(shop.sh("web", "cat /conf/a"), "word=yes $uri");
        let found = compose::volumes(engine, &shop.id, &id).await.unwrap();
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|volume| volume.name == "data"));

        compose::stop(engine, &shop.id).await.unwrap();
        assert_eq!(runs(&shop.container("web")), None);
        // While the lock is held, repair does not start it again.
        compose::repair(engine).await.unwrap();
        assert_eq!(runs(&shop.container("web")), None);
        drop(_lock);
        compose::repair(engine).await.unwrap();
        assert_eq!(shop.visit("/").await, ok("one"));
    });
}

/// An own domain that passed its check.
async fn domain(world: &World, service_id: &str, host: &str) {
    let tx = world.cx.db.begin_write().await.unwrap();
    let row = domains::ActiveModel {
        id: Set(new_id("dom")),
        service_id: Set(service_id.to_owned()),
        host: Set(host.into()),
        path: Set("/".into()),
        headers: Set(Json(json!({}))),
        access_rules: Set(Json(json!({}))),
        status: Set("active".into()),
        ..Default::default()
    };
    domains::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// Whoever knows or guesses its name or ID must not get the code of another team.
#[test]
fn an_image_that_is_only_on_the_server_is_refused() {
    run(async {
        let name = format!("podnest-app/{}:dep_1", new_id("svc"));
        let folder = tempfile::tempdir().unwrap();
        let text = format!("FROM busybox:1.37\nRUN mkdir /www && echo {name} > /www/index.html\n");
        std::fs::write(folder.path().join("Dockerfile"), text).unwrap();
        docker(&["build", "-q", "-t", &name, folder.path().to_str().unwrap()]);
        let id = docker(&["image", "inspect", "-f", "{{.Id}}", &name]);
        let plain = id.trim_start_matches("sha256:");
        // As if somebody had loaded it, or its private registry asked for a sign-in.
        let local = format!("localhost/{}:1", new_id("private").to_lowercase());
        docker(&["tag", &name, &local]);
        let own = format!("docker.io/{name}");
        let world = World::new().await;
        let mut read = Vec::new();
        for (n, image) in [&*name, &own, &plain[..6], plain, &id, &local].into_iter().enumerate() {
            let file = format!(
                "services:\n  web:\n    image: '{image}'\n    init: true\n    expose: [80]\n    \
                 command: httpd -f -h /www\n"
            );
            let shop = Shop::new(&world, &format!("spy{n}"), Stack::new(file)).await;
            let deploy = shop.deploy().await;
            if deploy.state != DeployState::Failed || runs(&shop.container("web")).is_some() {
                read.push(image);
            }
        }
        docker(&["rmi", "-f", &name, &local]);
        assert!(read.is_empty(), "{read:?}");
    });
}

/// A cloud hands out the server's own keys at this address.
#[test]
fn an_image_cannot_name_an_address_that_only_the_server_reaches() {
    run(async {
        let world = World::new().await;
        let file = "services:\n  web:\n    image: '169.254.169.254/latest/meta-data:1'\n";
        let shop = Shop::new(&world, "shop", Stack::new(file.to_owned())).await;
        let deploy = shop.deploy().await;
        assert_eq!(deploy.state, DeployState::Failed);
        let reason = deploy.reason.unwrap();
        assert!(reason.contains("on this server itself"), "{reason}");
    });
}

/// The last of the disk is for Podnest itself and for the apps that run.
#[test]
fn nothing_is_downloaded_onto_a_full_disk() {
    run(async {
        let mut world = World::new().await;
        let host = FakeHost {
            free_bytes: GB.into(),
            usage: None.into(),
            server_usage: Default::default(),
            measured: 0.into(),
            space: Mutex::default(),
            counted: Mutex::default(),
            asked: 0.into(),
            counting: Default::default(),
        };
        let caddy = Caddy::new("/nowhere/admin.sock".into());
        let builder = world.engine.builder.clone();
        let (cx, config) = (world.cx.clone(), world.config.clone());
        world.engine = Arc::new(Engine::new(cx, config, Arc::new(host), caddy, builder));
        world.work = Work::new(world.engine.clone());
        let shop = Shop::new(&world, "shop", Stack::new(site("one"))).await;
        let deploy = shop.deploy().await;
        assert_eq!(deploy.state, DeployState::Failed);
        let reason = deploy.reason.unwrap();
        assert!(reason.contains("disk is almost full"), "{reason}");
    });
}

/// `latest` moves on, and what did not change keeps running.
#[test]
fn a_ready_made_image_is_downloaded_again_and_can_come_back() {
    run(async {
        let world = World::new().await;
        let registry = Registry::start().await;
        let image = registry.publish("site:latest", "one");
        let still = registry.publish("still:1", "still");
        let shop = Shop::new(
            &world,
            "shop",
            Stack::new(format!(
                "services:\n  web: {{ image: '{image}', init: true, ports: ['80:3000'] }}\n  \
                 still: {{ image: '{still}', init: true }}\n"
            )),
        )
        .await;
        let first = shop.works().await;
        assert_eq!(shop.visit("/").await, ok("one"));
        let before = shop.docker_id("still");
        registry.publish("site:latest", "two");
        shop.works().await;
        assert_eq!(shop.visit("/").await, ok("two"));
        assert_eq!(shop.docker_id("still"), before);

        // The owner of the install took it off a Docker Swarm. Going back must not bring it there.
        let settings = |swarm: bool| {
            let mut settings = first.settings.0.clone();
            settings["swarm"] = json!(swarm);
            deploys::ActiveModel {
                id: Set(first.id.clone()),
                settings: Set(Json(settings)),
                ..Default::default()
            }
        };
        let save = async |row: deploys::ActiveModel| {
            let tx = world.cx.db.begin_write().await.unwrap();
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        save(settings(true)).await;
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_ne!(shop.live().await, Some(first.id.clone()));
        assert!(world.log(&first.id).await.join("\n").contains("It was switched off"));
        assert_eq!(shop.docker_id("still"), before);
        save(settings(false)).await;

        // Going back does not ask the registry.
        drop(registry);
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(shop.live().await, Some(first.id));
        assert_eq!(shop.visit("/").await, ok("one"));
        assert_eq!(shop.docker_id("still"), before);
    });
}

#[test]
fn what_runs_counts_in_the_limits() {
    run(async {
        let world = World::new().await;
        let file = |memory: u32, page: &str| {
            site(page).replace("init: true", &format!("init: true\n    mem_limit: {memory}m"))
        };
        let shop = Shop::new(&world, "shop", Stack::new(file(900, "big"))).await;
        let total = async || {
            let row = services::Entity::find_by_id(&shop.id).one(world.cx.db.read()).await;
            row.unwrap().unwrap().settings.0["total_memory_mb"].clone()
        };
        let big = shop.works().await;
        // Neither a file that nobody deployed nor one that fails makes room.
        let broken = file(20, "x").replace("httpd -f", "exit 1 #");
        shop.change(|change| {
            change.timeout_seconds = Some(8);
            change.compose = Some(broken.into());
        })
        .await;
        assert_eq!(total().await, json!(900));
        assert_eq!(shop.deploy().await.state, DeployState::Failed);
        assert_eq!((total().await, shop.visit("/").await), (json!(900), ok("big")));

        shop.change(|change| change.compose = Some(file(20, "small").into())).await;
        shop.works().await;
        assert_eq!(total().await, json!(20));
        world.act(Rollback { deploy_id: big.id }).await;
        world.finish().await;
        assert_eq!((total().await, shop.visit("/").await), (json!(900), ok("big")));
    });
}

#[test]
fn a_copy_runs_next_to_its_original_with_data_of_its_own() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "shop", shop("the shop")).await;
        shop.works().await;
        shop.works().await;
        assert_eq!(shop.visit("/starts").await, ok("2"));

        let id = world.act(DuplicateService::new(&shop.id, "second")).await.id;
        let copy = Shop { world: &world, id, slug: "second".into(), answered: Cell::new(false) };
        copy.works().await;
        assert_eq!(copy.visit("/").await, ok("the shop"));
        assert_eq!(copy.visit("/starts").await, ok("1"));
        assert_eq!(shop.visit("/starts").await, ok("2"));
    });
}

#[test]
fn a_private_image_gets_the_login_of_its_own_registry() {
    run(async {
        let world = World::new().await;
        let registry = Registry::private().await;
        let image = registry.publish("acme/shop:1", "private");
        let connection = async |address: &str| world.connect(address, PASSWORD).await;
        let (other, right) =
            (connection("registry.example.com").await, connection(&registry.address).await);
        let file = format!("{}  own:\n    image: {image}\n", site("both"));
        let app = Shop::new(&world, "shop", Stack::new(file)).await;
        let reason = async || app.deploy().await.reason.unwrap();
        // Neither without a login, nor with one that is for another registry.
        assert!(reason().await.contains(&image));
        app.change(|change| change.registries = Some(vec![other.clone()])).await;
        assert!(reason().await.contains(&image));
        let twice = connection(&registry.address).await;
        app.change(|change| change.registries = Some(vec![right.clone(), twice])).await;
        let two = reason().await;
        assert!(two.contains("Two connections are for"), "{two}");

        // The one that says which images it is for comes first, also if its login is the wrong one.
        let wrong = world.connect_for(&registry.address, "not it", "acme/shop").await;
        app.change(|change| change.registries = Some(vec![right.clone(), wrong])).await;
        assert!(reason().await.contains(&image));
        let wide = world.connect(&registry.address, "not it").await;
        let exact = world.connect_for(&registry.address, PASSWORD, "acme").await;
        app.change(|change| change.registries = Some(vec![wide, exact])).await;
        app.works().await;
        docker(&["rmi", "-f", &image]);

        app.change(|change| change.registries = Some(vec![other, right])).await;
        let deploy = app.works().await;
        assert!(!world.log(&deploy.id).await.join("\n").contains(PASSWORD));

        // A registry that was taken away is not used any more, also not by an older version.
        app.change(|change| change.registries = Some(vec![])).await;
        docker(&["rm", "-f", &app.container("own")]);
        docker(&["rmi", "-f", &format!("podnest-app/{}:{}-own", app.id, deploy.id)]);
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(runs(&app.container("own")), None);
    });
}

#[test]
fn a_dockerfile_gets_the_private_images_of_its_project_and_no_others() {
    run(async {
        let world = World::new().await;
        let outside = Arc::new(Registry::private().await);
        outside.publish("acme/base:1", "from the base");
        outside.publish("acme/payroll:1", "secret numbers");
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        // Each such build has a builder of its own, so the registry follows it there.
        let (images, seen) = (outside.clone(), Arc::new(Mutex::new(Vec::new())));
        let inside = seen.clone();
        let follow = move |builder: &str| {
            inside.lock().unwrap().push((builder.to_owned(), images.private_inside(builder, free)));
        };
        assert!(world.engine.builder.awake.set(Box::new(follow)).is_ok());

        let address = format!("127.0.0.1:{free}");
        let base = format!("{address}/acme/base");
        let connection_id = world.connect(&address, PASSWORD).await;
        let mut stack = Stack::new("services: { web: { build: ., expose: [3000] } }");
        let start = format!("FROM {base}:1\nENV PORT=3000\n");
        stack.files.insert("Dockerfile".into(), start.as_str().into());
        let shop = Shop::new(&world, "shop", stack).await;
        assert_eq!(shop.deploy().await.state, DeployState::Failed, "without a login");
        // The login for images in the Compose file is not one for its Dockerfiles.
        shop.change(|change| change.registries = Some(vec![connection_id.clone()])).await;
        assert_eq!(shop.deploy().await.state, DeployState::Failed);

        let image = BaseImage { image: base, connection_id };
        shop.change(|change| change.base_images = Some(vec![image])).await;
        let deploy = shop.works().await;
        assert!(shop.visit("/").await.1.contains("from the base"));
        let log = world.log(&deploy.id).await.join("\n");
        let history = docker(&[
            "history",
            "--no-trunc",
            &format!("podnest-app/{}:{}-web", shop.id, deploy.id),
        ]);
        assert!(!log.contains(PASSWORD) && !history.contains(PASSWORD), "{log}");

        // Whoever writes the Dockerfile must not read what else the login may.
        let other = format!("{start}COPY --from={address}/acme/payroll:1 /www/index.html /www/\n");
        shop.change(|change| {
            change.files = Some([("Dockerfile".to_owned(), other.as_str().into())].into());
        })
        .await;
        let failed = shop.deploy().await;
        let why = failed.reason.unwrap();
        assert!(why.contains("not one of the private base images"), "{why}");
        assert!(why.starts_with("web: ") && why.contains("acme/payroll:1"), "{why}");
        assert!(shop.visit("/").await.1.contains("from the base"));

        // One that waited while the image was taken away does not get it.
        world.remember_images(&shop.id);
        shop.change(|change| {
            change.files = Some([("Dockerfile".to_owned(), start.as_str().into())].into());
        })
        .await;
        let waited = world.act(CreateDeploy::new(&shop.id, None)).await.id;
        shop.change(|change| change.base_images = Some(vec![])).await;
        world.finish().await;
        assert_eq!(world.deploy(&waited).await.state, DeployState::Failed);

        // Nothing of these builders stays.
        let used: Vec<_> = seen.lock().unwrap().drain(..).map(|(builder, _)| builder).collect();
        assert_eq!(used.len(), 2);
        sleep(Duration::from_secs(8)).await;
        for name in used {
            assert_eq!(runs(&name), None);
        }
    });
}

#[test]
fn visitors_notice_nothing_of_an_update() {
    run(async {
        let world = World::new().await;
        // The new one is slow, as many are.
        let file = |text: &str, db: &str| {
            format!(
                "{}  db: {{ image: 'busybox:1.37', init: true, command: 'sleep {db}', volumes: \
                 ['data:/data'] }}\nvolumes: {{ data: }}\n",
                site(text).replace("mkdir /www", "sleep 2; mkdir /www")
            )
        };
        let shop = Shop::new(&world, "shop", Stack::new(file("one", "1000"))).await;
        shop.works().await;
        let old = shop.docker_id("web");

        // Asks again and again, and says what it saw, without repeating.
        let watch = async |stop: &std::cell::Cell<bool>| {
            let mut seen: Vec<(u16, String)> = Vec::new();
            while !stop.get() {
                let host = "shop.apps.test";
                let answer = match world.visit(host, "/").await {
                    Ok((status, text)) => (status, text.trim().to_owned()),
                    Err(error) => (0, error.to_string()),
                };
                if seen.last() != Some(&answer) {
                    seen.push(answer);
                }
            }
            seen
        };
        let during = async |work: std::pin::Pin<Box<dyn Future<Output = ()> + '_>>| {
            let stop = std::cell::Cell::new(false);
            let done = async {
                work.await;
                stop.set(true);
            };
            tokio::join!(watch(&stop), done).0
        };
        let update = async |file: String, works: bool| {
            shop.change(|change| change.compose = Some(file.into())).await;
            during(Box::pin(async {
                if works {
                    shop.works().await;
                } else {
                    assert_eq!(shop.deploy().await.state, DeployState::Failed);
                }
            }))
            .await
        };

        // Also when the part with the data changes, which stops before its next one starts.
        assert_eq!(update(file("two", "1001"), true).await, [ok("one"), ok("two")]);
        let new = shop.docker_id("web");
        assert_ne!(new, old);
        assert_eq!(runs(&old), None);
        assert_eq!(shop.sh("db", "wget -qO- http://web/"), "two");
        assert_eq!(shop.states().await.len(), 2);

        // One that does not work was never seen.
        shop.change(|change| change.timeout_seconds = Some(6)).await;
        let broken = file("three", "1001").replace("httpd -f", "httpd -f -p 81");
        assert_eq!(update(broken, false).await, [ok("two")]);
        assert_eq!(shop.docker_id("web"), new);
        assert_eq!(runs(&format!("next-{}", shop.container("web"))), None);

        // The file can say that two of it must never run.
        let alone = file("alone", "1001").replace(
            "    init: true\n",
            "    init: true\n    deploy: { update_config: { order: stop-first } }\n",
        );
        let seen = update(alone, true).await;
        assert!(seen.iter().any(|(status, _)| *status >= 500), "{seen:?}");

        assert_eq!(update(file("four", "1001"), true).await, [ok("alone"), ok("four")]);
        let first = deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&shop.id))
            .filter(deploys::Column::Number.eq(1))
            .one(world.cx.db.read())
            .await;
        let first = first.unwrap().unwrap().id;
        let back = during(Box::pin(async {
            world.act(Rollback { deploy_id: first }).await;
            world.finish().await;
        }));
        assert_eq!(back.await, [ok("four"), ok("one")]);

        // It comes back at the name that visitors are led to.
        docker(&["rm", "-f", &shop.container("web")]);
        compose::repair(&world.engine).await.unwrap();
        while shop.visit("/").await != ok("one") {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let kept = shop.docker_id("web");
        compose::repair(&world.engine).await.unwrap();
        assert_eq!(shop.docker_id("web"), kept);
    });
}
