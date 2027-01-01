use podnest_core::{Secret, new_id};
use podnest_db::{
    Db,
    entities::*,
    kinds::{DeployState, DeployTrigger, ServerKind, SourceKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

use super::*;
use crate::{
    Action, Outcome,
    areas::{
        compose::{CreateCompose, Stack, Web},
        databases::{CreateDatabase, NewDatabase},
        deploys::CreateDeploy,
        env_vars::CreateEnvVar,
        ports::{PortProtocol, SetPorts, WantedPort},
        projects::CreateProject,
        services::CreateService,
        volumes::{AddServerFolder, CreateFile, CreateVolume},
    },
    run,
    testing::Team,
};

/// A team with a project that has one environment.
pub struct Shop {
    pub cx: Cx,
    pub team: Team,
    pub place: Place,
}

impl Shop {
    pub async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let tx = cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set(crate::LOCAL_SERVER.into()),
            name: Set("This server".into()),
            kind: Set(ServerKind::Local),
            roles: Set(Json(json!(["run", "build"]))),
            builds_at_once: Set(1),
            status: Set("ok".into()),
            ..Default::default()
        })
        .on_conflict_do_nothing()
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        done(&cx, &team, CreateProject::new(&team.id, "Shop")).await;
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        let place = Place::find(cx.db.read(), &environment.id).await.unwrap();
        Self { cx, team, place }
    }

    pub async fn database(&self, name: &str, engine: &str) -> String {
        let new = CreateDatabase::new(NewDatabase {
            environment_id: self.place.environment.id.clone(),
            server_id: crate::LOCAL_SERVER.into(),
            name: name.into(),
            engine: engine.into(),
            ..Default::default()
        });
        done(&self.cx, &self.team, new.unwrap()).await
    }

    pub async fn app(&self, name: &str, image: Option<&str>, settings: Value) -> String {
        let environment = &self.place.environment.id;
        let mut new = CreateService::new(environment, ServiceKind::App, name);
        let repo = Some("https://example.com/shop.git".to_owned());
        new.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Git) });
        let id = done(&self.cx, &self.team, new).await;
        let Some(image) = image else { return id };
        let tx = self.cx.db.begin_write().await.unwrap();
        let deploy = new_id("dep");
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set(deploy.clone()),
            service_id: Set(id.clone()),
            number: Set(1),
            state: Set(DeployState::Ready),
            commit_sha: Set(Some("abc1234".into())),
            image: Set(Some(image.into())),
            url_id: Set(deploy.clone()),
            settings: Set(Json(settings)),
            trigger: Set(DeployTrigger::Manual),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let row = services::Entity::find_by_id(&id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.live_deploy_id = Set(Some(deploy));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// A Compose project with a live version.
    pub async fn stack(&self, name: &str, stack: Stack) -> String {
        let new = CreateCompose::new(&self.place.environment.id, name, stack);
        let id = done(&self.cx, &self.team, new).await;
        let deploy = done(&self.cx, &self.team, CreateDeploy::new(&id, None)).await;
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&id).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.live_deploy_id = Set(Some(deploy));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    }

    pub async fn var(&self, scope: ScopeType, id: &str, name: &str, value: &str, secret: bool) {
        let mut new = CreateEnvVar::new(scope, id, name, Secret::from(value));
        new.secret = secret;
        done(&self.cx, &self.team, new).await;
    }

    pub async fn export(&self) -> Files {
        self.export_including(Including::default()).await
    }

    pub async fn export_including(&self, including: Including) -> Files {
        export(&self.cx, std::slice::from_ref(&self.place), including).await.unwrap()
    }
}

async fn done<A: Action<Output = crate::Ref>>(cx: &Cx, team: &Team, action: A) -> String {
    match run(cx, &team.owner, action).await.unwrap() {
        Outcome::Done { value, .. } => value.id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

const COMPOSE: &str = r#"name: "shop-production"
services:
  web:
    image: "podnest-app/x:1"
    pull_policy: never
    entrypoint:
      - "/bin/sh"
      - "-c"
    command:
      - "exec serve --port $$PORT"
    environment:
      API_KEY: "${APP_WEB_API_KEY?Fill in APP_WEB_API_KEY in .env}"
      MOTTO: "5$$ off \"today\""
      SHARED: "${SHARED_SHARED?Fill in SHARED_SHARED in .env}"
      PORT: "3000"
    ports:
      - "127.0.0.1:8080:3000"
    mem_limit: "256m"
    cpus: "1.500"
    security_opt:
      - "no-new-privileges:true"
    cap_drop:
      - "NET_RAW"
      - "MKNOD"
    pids_limit: 4096
    restart: unless-stopped
  api:
    image: "nginx:1"
    environment:
      SHARED: "${SHARED_SHARED?Fill in SHARED_SHARED in .env}"
      PORT: "8080"
    ports:
      - "127.0.0.1:8081:8080"
    mem_limit: "512m"
    security_opt:
      - "no-new-privileges:true"
    cap_drop:
      - "NET_RAW"
      - "MKNOD"
    pids_limit: 4096
    restart: unless-stopped
  web-db:
    image: "postgres:18"
    environment:
      POSTGRES_USER: "app"
      POSTGRES_PASSWORD: "${APP_WEB_DB_PASSWORD:?Fill in APP_WEB_DB_PASSWORD in .env}"
      POSTGRES_DB: "app"
    volumes:
      - "web-db-data:/var/lib/postgresql"
    mem_limit: "1024m"
    security_opt:
      - "no-new-privileges:true"
    cap_drop:
      - "NET_RAW"
      - "MKNOD"
    pids_limit: 4096
    restart: unless-stopped
volumes:
  web-db-data: {}
"#;

#[tokio::test]
async fn a_project_becomes_files_without_secrets() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let settings = json!({
            "port": 3000, "start_command": "serve --port $PORT", "before_live_command": "migrate", "memory_mb": 256, "cpu_milli": 1500
        });
        let web = shop.app("Web", Some("podnest-app/x:1"), settings).await;
        shop.app("API", Some("nginx:1"), json!({})).await;
        shop.app("New", None, json!({})).await;
        shop.database("Web DB", "postgres").await;
        let project = &shop.place.project.id;
        shop.var(ScopeType::Project, project, "SHARED", "hidden-1", true).await;
        shop.var(ScopeType::Project, project, "API_KEY", "hidden-2", true).await;
        shop.var(ScopeType::Service, &web, "API_KEY", "hidden-3", true).await;
        shop.var(ScopeType::Service, &web, "MOTTO", "5$ off \"today\"", false).await;
        shop.var(ScopeType::Service, &web, "PORT", "1", false).await;

        let files = shop.export().await;
        let names: Vec<_> = files.keys().map(String::as_str).collect();
        assert_eq!(names, ["README.md", "production/.env.example", "production/compose.yaml"]);
        let compose = &files["production/compose.yaml"];
        let expected = COMPOSE.replace(
            "      SHARED: \"${SHARED_SHARED?Fill in SHARED_SHARED in .env}\"\n      PORT: \"8080\"",
            "      API_KEY: \"${SHARED_API_KEY?Fill in SHARED_API_KEY in .env}\"\n      \
             SHARED: \"${SHARED_SHARED?Fill in SHARED_SHARED in .env}\"\n      PORT: \"8080\"",
        );
        assert_eq!(*compose, expected);

        let env = &files["production/.env.example"];
        for line in ["APP_WEB_API_KEY=", "SHARED_API_KEY=", "SHARED_SHARED=", "APP_WEB_DB_PASSWORD="] {
            assert_eq!(env.lines().filter(|found| *found == line).count(), 1, "{line} in {env}");
        }
        assert!(env.contains("postgres://app:PASSWORD@web-db:5432/app"), "{env}");
        let about = &files["README.md"];
        assert!(about.contains("docker save podnest-app/x:1"), "{about}");
        assert!(about.contains("--entrypoint sh web`: `migrate`"), "{about}");
        assert!(!about.contains("docker save nginx"), "{about}");
        assert!(about.contains("https://example.com/shop.git`, commit `abc1234"), "{about}");
        assert!(about.contains("`new` is not in the export: it has no live version"), "{about}");

        let everything = format!("{files:?}");
        assert!(!everything.contains("hidden"), "{everything}");
        let row = database_rows::Entity::find().one(shop.cx.db.read()).await.unwrap().unwrap();
        let place = database_area::password_place(&row.id);
        let sealed = row.password_sealed.unwrap();
        let password = shop.cx.secrets.open(sealed.as_str(), &place).unwrap();
        assert!(!everything.contains(&String::from_utf8(password).unwrap()));
    })
    .await;
}

#[tokio::test]
async fn an_app_without_visitors_gets_no_port_on_the_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.app("API", Some("nginx:1"), json!({ "reach": "private", "port": 3000 })).await;
        shop.app("Worker", Some("busybox:1"), json!({ "reach": "nobody" })).await;
        let files = shop.export().await;
        let compose = &files["production/compose.yaml"];
        assert!(!compose.contains("ports:"), "{compose}");
        assert_eq!(compose.matches("PORT:").count(), 1, "{compose}");
        assert!(compose.contains("PORT: \"3000\""), "{compose}");
        let about = &files["README.md"];
        assert!(about.contains("`worker` opens no port"), "{about}");
        assert!(about.contains("only the other services here, on http://api:3000"), "{about}");
    })
    .await;
}

#[tokio::test]
async fn an_app_keeps_its_volumes_ports_and_docker_options() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let docker = json!({
            "user": "1000", "tmpfs": { "/cache": 8 }, "read_only": true, "stop_seconds": 30,
            "ulimits": { "nofile": { "soft": 10, "hard": 20 } }, "hosts": { "mail": "192.0.2.9" },
            "drop_rights": true, "keep_rights": ["NET_BIND_SERVICE"],
        });
        let app = shop.app("Game", Some("nginx:1.29"), json!({ "docker": docker })).await;
        let (cx, team) = (&shop.cx, &shop.team);
        done(cx, team, CreateVolume::new(&app, "Maps", "/maps")).await;
        let secret = Secret::from("hunter2-in-a-file");
        let file = done(cx, team, CreateFile::new(&app, "Rules", "/etc/rules", secret)).await;
        done(cx, team, AddServerFolder::new(&app, "Films", "/mnt/films", true, "/films")).await;
        let port = |container, server, protocol, local_only| WantedPort {
            container,
            server: Some(server),
            protocol,
            local_only,
            ..Default::default()
        };
        let in_vpn = WantedPort {
            address: Some("100.64.0.7".parse().unwrap()),
            ..port(7003, 7003, PortProtocol::Tcp, false)
        };
        let ports = vec![
            in_vpn,
            port(7000, 7000, PortProtocol::Tcp, false),
            port(7000, 7001, PortProtocol::Udp, false),
            port(7002, 7002, PortProtocol::Tcp, true),
        ];
        done(cx, team, SetPorts { service_id: app, ports }).await;

        let files = shop.export().await;
        let all = files.values().cloned().collect::<Vec<_>>().join("\n");
        assert!(!all.contains("hunter2"), "{all}");
        let file = format!("./game/{file}:/etc/rules:ro");
        for text in [
            "7000:7000",
            "7001:7000/udp",
            "127.0.0.1:7002:7002",
            "100.64.0.7:7003:7003",
            "opens port 7003 only at the address 100.64.0.7",
            "opens port 7002 only to this computer",
            "game-maps:/maps",
            &file,
            "/mnt/films:/films:ro",
            "/cache:size=8m",
            "read_only: true",
            "stop_grace_period",
            "soft: 10",
            "192.0.2.9",
            "cap_add",
            "ALL",
            "starts empty here",
            "opens port 7001/udp",
        ] {
            assert!(all.contains(text), "{text} is not in\n{all}");
        }
    })
    .await;
}

#[tokio::test]
async fn previews_and_empty_environments_have_no_folder() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let files = shop.export().await;
        assert_eq!(files.len(), 1);
        assert!(files["README.md"].contains("Nothing in it can run"));
        shop.app("Web", Some("nginx:1"), json!({})).await;
        assert_eq!(shop.export().await.len(), 3);
        let both =
            export(&shop.cx, &[shop.place.clone(), shop.place.clone()], Including::default())
                .await
                .unwrap();
        assert_eq!(both.len(), 5);
        assert!(both["production/compose.yaml"].contains("127.0.0.1:8080:"));
        assert!(both["production-2/compose.yaml"].contains("127.0.0.1:8081:"));
        shop.place.environment.kind = EnvironmentKind::Preview;
        let files = shop.export().await;
        assert_eq!(files.len(), 1);
        assert!(!files["README.md"].contains("## "));
    })
    .await;
}

#[tokio::test]
async fn names_in_env_never_mix_two_values() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        // Both would be APP_WEB_DB_PASSWORD.
        let web = shop.app("Web", Some("nginx:1"), json!({})).await;
        shop.var(ScopeType::Service, &web, "DB_PASSWORD", "one", true).await;
        shop.var(ScopeType::Service, &web, "discovery.type", "single-node", true).await;
        shop.database("Web DB", "postgres").await;
        let files = shop.export().await;
        let env = &files["production/.env.example"];
        assert!(
            env.contains("\nAPP_WEB_DB_PASSWORD=\n") && env.contains("\nAPP_WEB_DB_PASSWORD_2=\n")
        );
        let compose = &files["production/compose.yaml"];
        assert!(compose.contains("DB_PASSWORD: \"${APP_WEB_DB_PASSWORD?"), "{compose}");
        assert!(compose.contains("POSTGRES_PASSWORD: \"${APP_WEB_DB_PASSWORD_2:?"), "{compose}");
        assert_eq!(prefix("3d-shop"), "APP_3D_SHOP");
        // Docker Compose does not know a dot or a dash in a name of its own.
        assert!(compose.contains("\"discovery.type\": \"${APP_WEB_discovery_type?"), "{compose}");
    })
    .await;
}

#[tokio::test]
async fn a_secret_in_another_text_stays_out() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.database("DB", "postgres").await;
        let row = database_rows::Entity::find().one(shop.cx.db.read()).await.unwrap().unwrap();
        let password = shop
            .cx
            .secrets
            .open(row.password_sealed.unwrap().as_str(), &database_area::password_place(&row.id));
        let password = String::from_utf8(password.unwrap()).unwrap();

        let command = "serve --token hidden+1 --port $PORT";
        let web = shop.app("Web", Some("nginx:1"), json!({ "start_command": command })).await;
        let address = format!("postgres://app:{password}@db:5432/app");
        shop.var(ScopeType::Service, &web, "DATABASE_URL", &address, false).await;
        shop.var(ScopeType::Service, &web, "HOOK", "https://x.test/?t=hidden%2B1", false).await;
        // The secret is one of another service, and marked as secret only there.
        let api = shop.app("API", Some("nginx:1"), json!({ "start_command": "serve" })).await;
        shop.var(ScopeType::Service, &api, "TOKEN", "hidden+1", true).await;

        let run = json!({ "start_arguments": "tunnel run --token 'hidden+1' --note $A" });
        shop.app("Tunnel", Some("nginx:1"), run).await;

        // The live version was made with an env var that is deleted by now.
        let deploy = deploys::Entity::find().one(shop.cx.db.read()).await.unwrap().unwrap();
        let old = json!({ "OLD": { "value": "old-hidden", "build_time": false } }).to_string();
        let sealed = shop.cx.secrets.seal(old.as_bytes(), &format!("deploys:{}", deploy.id));
        shop.app("Old", Some("nginx:1"), json!({ "start_command": "x old-hidden" })).await;
        let mut row = deploy.into_active_model();
        row.env_sealed = Set(Some(sealed.unwrap().into()));
        let tx = shop.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let files = shop.export().await;
        let everything = format!("{files:?}");
        assert!(!everything.contains("hidden") && !everything.contains(&password), "{everything}");
        let compose = &files["production/compose.yaml"];
        for name in ["START_COMMAND", "DATABASE_URL", "HOOK"] {
            let wanted = format!("\"${{APP_WEB_{name}?Fill in APP_WEB_{name} in .env}}\"");
            assert!(compose.contains(&wanted), "{compose}");
            assert!(files["production/.env.example"].contains(&format!("\nAPP_WEB_{name}=\n")));
        }
        assert!(compose.contains("- \"exec serve\"\n"), "{compose}");
        assert!(compose.contains("- \"run\"\n") && compose.contains("- \"$$A\"\n"), "{compose}");
        assert!(compose.contains("${APP_TUNNEL_ARGUMENT_4?"), "{compose}");
    })
    .await;
}

#[test]
fn the_address_of_a_repo_has_no_password() {
    for (repo, shown) in [
        ("ssh://git:secret@host.test:22/a.git", "ssh://git@host.test:22/a.git"),
        ("https://token@host.test/a.git", "https://host.test/a.git"),
        ("https://host.test/a.git?token=1", "https://host.test/a.git"),
        ("ssh://git@host.test/a.git", "ssh://git@host.test/a.git"),
        ("git@host.test:a/b.git", "git@host.test:a/b.git"),
        ("ssh://git:secret@host.test:team/a.git", "left out, its address cannot be read"),
        ("ssh://git:tok3n#secret@host.test/a.git", "left out, its address cannot be read"),
        ("ssh://git:tok3n/secret@host.test/a.git", "left out, its address cannot be read"),
    ] {
        assert_eq!(without_password(repo), shown);
    }
}

/// Two services with nearly everything a file can have.
pub const STACK: &str = r#"
services:
  web:
    image: busybox:${TAG:-1.37}
    command: [sh, -c, "sh /start.sh $$PORT"]
    ports: ["80:${PORT}"]
    environment:
      PORT: ${PORT}
      GREETING: hello ${WORD}, 5$$
      DB_PASSWORD: typed-by-hand
    volumes: ["./start.sh:/start.sh:ro", "./page.conf:/page.conf:ro", "./plain:/plain", "data:/data"]
    depends_on: { db: { condition: service_healthy } }
  db:
    image: busybox:1.37
    container_name: main-db
    command: [sh, -c, "mkdir -p /tmp/www && echo from-db > /tmp/www/index.html && exec httpd -f -p 80 -h /tmp/www"]
    healthcheck: { test: "wget -qO- http://127.0.0.1", interval: 1s }
volumes: { data: {} }
"#;

pub fn stack() -> Stack {
    let mut stack = Stack::new(STACK);
    stack.env.insert("PORT".into(), "3000".into());
    stack.env.insert("WORD".into(), "hidden \"$1' \\".into());
    let start = "#!/bin/sh\nmkdir -p /tmp/www\n{ echo \"$GREETING\"; cat /page.conf /plain/a.txt; \
                 wget -qO- http://db; wget -qO- http://main-db; } > /tmp/www/index.html\n\
                 exec httpd -f -p $1 -h /tmp/www\n";
    for (path, text) in
        [("start.sh", start), ("page.conf", "word=${WORD}\n"), ("plain/a.txt", "a\n")]
    {
        stack.files.insert(path.into(), text.into());
    }
    stack.web = vec![Web::new("web", 3000)];
    stack
}

#[tokio::test]
async fn compose_projects_are_only_there_if_asked_for() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.stack("Blog", stack()).await;
        shop.app("DB", Some("nginx:1"), json!({})).await;
        let files = shop.export().await;
        assert!(files["README.md"].contains("`blog` is not in the export"), "{files:?}");
        assert!(!files["production/compose.yaml"].contains("blog"));

        let files = shop.export_including(Including { stacks: true, secrets: false }).await;
        let everything = format!("{files:?}");
        for secret in ["hidden", "typed-by-hand"] {
            assert!(!everything.contains(secret), "{everything}");
        }
        assert!(!files.contains_key("production/.env"));
        assert_eq!(files["production/blog/plain/a.txt"], "a\n");
        assert!(!files.contains_key("production/blog/page.conf"));
        let compose = &files["production/compose.yaml"];
        for part in [
            "  blog--web:\n    image: \"busybox:1.37\"\n",
            "hello ${APP_BLOG_WORD?Fill in APP_BLOG_WORD in .env}, 5$$\"",
            "DB_PASSWORD: \"${APP_BLOG_WEB_DB_PASSWORD?",
            // The port was marked as secret, but no container starts without it.
            "\"127.0.0.1:8080:3000\"",
            "\"blog--data:/data\"",
            "\"./blog/plain:/plain\"",
            "blog--db:\n        condition: service_healthy",
            "- \"main-db\"",
            // An app is called `db` too.
            "gw_priority: 1",
            "- \"NET_RAW\"",
        ] {
            assert!(compose.contains(part), "{part} in {compose}");
        }

        let files = shop.export_including(Including { stacks: true, secrets: true }).await;
        let env = &files["production/.env"];
        assert!(env.contains("APP_BLOG_WORD=\"hidden \\\"\\$1' \\\\\"\n"), "{env}");
        assert!(env.contains("APP_BLOG_WEB_DB_PASSWORD=\"typed-by-hand\"\n"), "{env}");
        assert!(files["README.md"].contains("Keep it private"));
        assert!(!files["production/compose.yaml"].contains("hidden"));
    })
    .await;
}

#[tokio::test]
async fn a_secret_that_would_be_written_out_stops_the_export_of_its_project() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut stack = Stack::new("services: { a: { image: 'x:1', env_file: '${WORD}.env' } }");
        stack.env.insert("WORD".into(), "hidden".into());
        shop.stack("Blog", stack).await;
        let files = shop.export_including(Including { stacks: true, secrets: false }).await;
        let about = &files["README.md"];
        assert!(about.contains("uses the env var WORD") && !about.contains("hidden"), "{about}");
    })
    .await;
}

/// As the route does it.
async fn export_all(cx: &Cx, who: &crate::Actor, project: &str, secrets: bool) -> Result<Files> {
    let Outcome::Done { .. } = run(cx, who, ExportProject::new(who, project, secrets)?).await?
    else {
        panic!("it waits for approval");
    };
    everything(cx, project, secrets).await
}

#[tokio::test]
async fn only_people_with_the_right_take_secrets_out_and_the_history_says_so() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.stack("Blog", stack()).await;
        let (cx, team) = (&shop.cx, &shop.team);
        let project = &shop.place.project.id;
        let ai = crate::Actor { kind: crate::ActorKind::Mcp, ..team.key.clone() };
        for (who, secrets) in [
            (&team.member, false),
            (&team.member, true),
            (&ai, false),
            (&ai, true),
            (&team.key, true),
        ] {
            assert!(export_all(cx, who, project, secrets).await.is_err());
        }
        let exported = || async {
            let events = audit_events::Entity::find().all(cx.db.read()).await.unwrap();
            events.into_iter().filter(|event| event.action == "projects.export").collect::<Vec<_>>()
        };
        assert_eq!(exported().await.len(), 0);

        let files = export_all(cx, &team.admin, project, false).await.unwrap();
        assert!(files["production/compose.yaml"].contains("blog--web"));
        assert!(!files.contains_key("production/.env"));
        let files = export_all(cx, &team.admin, project, true).await.unwrap();
        assert!(files["production/.env"].contains("hidden"));
        let events = exported().await;
        assert_eq!(events.len(), 2);
        assert!(!format!("{events:?}").contains("hidden"));
        assert!(export_all(cx, &team.admin, "prj_none", true).await.is_err());
    })
    .await;
}
