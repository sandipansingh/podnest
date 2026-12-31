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
        databases::{CreateDatabase, NewDatabase},
        env_vars::CreateEnvVar,
        projects::CreateProject,
        services::CreateService,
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
            roles: Set(Json(json!([]))),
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

    pub async fn var(&self, scope: ScopeType, id: &str, name: &str, value: &str, secret: bool) {
        let mut new = CreateEnvVar::new(scope, id, name, Secret::from(value));
        new.secret = secret;
        done(&self.cx, &self.team, new).await;
    }

    pub async fn export(&self) -> Files {
        export(&self.cx, std::slice::from_ref(&self.place)).await.unwrap()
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
      - "serve --port $$PORT"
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
            "port": 3000, "start_command": "serve --port $PORT", "memory_mb": 256, "cpu_milli": 1500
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
async fn previews_and_empty_environments_have_no_folder() {
    both(|db| async move {
        let mut shop = Shop::new(db).await;
        let files = shop.export().await;
        assert_eq!(files.len(), 1);
        assert!(files["README.md"].contains("Nothing in it can run"));
        shop.app("Web", Some("nginx:1"), json!({})).await;
        assert_eq!(shop.export().await.len(), 3);
        let both = export(&shop.cx, &[shop.place.clone(), shop.place.clone()]).await.unwrap();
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

        // The live version was made with an env var that is deleted by now.
        let deploy = deploys::Entity::find().one(shop.cx.db.read()).await.unwrap().unwrap();
        let old = json!({ "OLD": { "value": "old-hidden", "build_time": false } }).to_string();
        let sealed = shop.cx.secrets.seal(old.as_bytes(), &format!("deploys:{}", deploy.id));
        let old =
            shop.app("Old", Some("nginx:1"), json!({ "start_command": "x old-hidden" })).await;
        let old = services::Entity::find_by_id(old).one(shop.cx.db.read()).await.unwrap().unwrap();
        let mut row = deploy.into_active_model();
        row.env_sealed = Set(Some(sealed.unwrap().into()));
        let tx = shop.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(old.live_deploy_id.is_some());

        let files = shop.export().await;
        let everything = format!("{files:?}");
        assert!(!everything.contains("hidden") && !everything.contains(&password), "{everything}");
        let compose = &files["production/compose.yaml"];
        for name in ["START_COMMAND", "DATABASE_URL", "HOOK"] {
            let wanted = format!("\"${{APP_WEB_{name}?Fill in APP_WEB_{name} in .env}}\"");
            assert!(compose.contains(&wanted), "{compose}");
            assert!(files["production/.env.example"].contains(&format!("\nAPP_WEB_{name}=\n")));
        }
        assert!(compose.contains("- \"serve\"\n"), "{compose}");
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
