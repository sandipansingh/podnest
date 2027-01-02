use std::collections::BTreeMap;

use podnest_core::{Error, Secret};
use podnest_db::{
    Db,
    entities::*,
    kinds::{EnvironmentKind, ServiceKind, SourceKind},
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
    testing::both,
};
use serde_json::{Value, json};

use super::*;
use crate::{
    Actor, ActorKind, Outcome, approve,
    areas::{
        compose::{Stack, StackSettings, Web},
        databases::Limits,
        env_vars, gate,
        services::{SourceSpec, copies, open_dockerfile},
    },
    preview, run,
    testing::Team,
    undo,
};

fn app(name: &str) -> FoundService {
    let source = SourceSpec {
        repo: Some("https://git.example.com/shop/web.git".into()),
        branch: Some("main".into()),
        ..SourceSpec::of(SourceKind::Git)
    };
    let settings = BTreeMap::from([("port".to_owned(), json!(3000))]);
    FoundService::new(
        name,
        What::App { source: Some(source), settings, dockerfile: None, auto_deploy: true },
    )
}

fn postgres(name: &str, password: &str) -> FoundService {
    FoundService::new(
        name,
        What::Database {
            engine: "postgres".into(),
            version: Some("17".into()),
            username: Some("shop".into()),
            database_name: Some("shop".into()),
            password: password.into(),
            limits: Limits::default(),
        },
    )
}

fn var(name: &str, value: &str) -> FoundVar {
    FoundVar::new(name, value.into())
}

/// One project with an app that uses a database, and a second environment.
fn shop() -> Found {
    let mut web = app("Web");
    web.old_address = Some("shop-web-a1b2c3".into());
    web.env = vec![
        var("DATABASE_URL", "postgresql://shop:hunter2-hunter2@shop-db-x1y2z3:5432/shop"),
        var("OTHER", "http://my-shop-db-x1y2z3/ shop-db-x1y2z3x shop-db-x1y2z3."),
        var("1bad-name", "1"),
    ];
    let mut database = postgres("Main DB", "hunter2-hunter2");
    database.old_address = Some("shop-db-x1y2z3".into());
    let staging = FoundEnvironment {
        name: "staging".into(),
        services: vec![FoundService {
            env: vec![var("DATABASE_URL", "postgresql://shop-db-x1y2z3/shop")],
            ..app("Web")
        }],
        ..Default::default()
    };
    let live = FoundEnvironment {
        name: "Live".into(),
        production: true,
        services: vec![web, database],
        ..Default::default()
    };
    Found {
        from: "Dokploy".into(),
        from_podnest: false,
        projects: vec![FoundProject {
            name: "Shop".into(),
            environments: vec![staging, live],
            ..Default::default()
        }],
        notes: vec!["Backups are not brought over.".into()],
    }
}

fn one(service: FoundService) -> Found {
    let environment = FoundEnvironment {
        name: "production".into(),
        services: vec![service],
        ..Default::default()
    };
    Found {
        from: "Dokploy".into(),
        from_podnest: false,
        projects: vec![FoundProject {
            name: "Shop".into(),
            environments: vec![environment],
            ..Default::default()
        }],
        notes: Vec::new(),
    }
}

async fn done(cx: &Cx, actor: &Actor, found: Found, team: &Team) -> (Imported, String) {
    match run(cx, actor, RunImport::new(&team.id, found)).await.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits"),
    }
}

async fn value_of(db: &Db, cx: &Cx, service: &str, name: &str) -> String {
    let row = env_vars_of(db, service).await.into_iter().find(|row| row.name == name).unwrap();
    let plain = cx.secrets.open(row.value_sealed.as_str(), &env_vars::place(&row.id)).unwrap();
    String::from_utf8(plain).unwrap()
}

async fn env_vars_of(db: &Db, scope: &str) -> Vec<podnest_db::entities::env_vars::Model> {
    use podnest_db::entities::env_vars::{Column, Entity};
    Entity::find().filter(Column::ScopeId.eq(scope)).all(db.read()).await.unwrap()
}

fn item<'a>(change: &'a Change, name: &str, environment: &str) -> &'a Value {
    let items = change.after["items"].as_array().unwrap();
    let is = |item: &&Value| item["name"] == name && item["environment"] == environment;
    items.iter().find(is).unwrap_or_else(|| panic!("{name} is not in {items:#?}"))
}

#[tokio::test]
async fn it_creates_exactly_what_it_showed() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let action = RunImport::new(&team.id, shop());
        let shown = preview(&cx, &team.admin, action).await.unwrap();
        assert_eq!(projects::Entity::find().count(db.read()).await.unwrap(), 0);
        assert_eq!(services::Entity::find().count(db.read()).await.unwrap(), 0);
        assert!(!shown.after.to_string().contains("hunter2"), "{}", shown.after);
        assert_eq!(shown.warnings, ["Backups are not brought over."]);

        let (made, event) = done(&cx, &team.admin, shop(), &team).await;
        let record = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap().unwrap();
        assert_eq!(record.after.unwrap().0, shown.after);
        assert_eq!(record.target_id.as_deref(), Some(&*made.id));

        let project = projects::Entity::find_by_id(&made.project_ids[0]);
        assert_eq!(project.one(db.read()).await.unwrap().unwrap().name, "Shop");
        let all = environments::Entity::find().all(db.read()).await.unwrap();
        let mut kinds: Vec<_> = all.iter().map(|row| (&*row.name, row.kind)).collect();
        kinds.sort_by_key(|(name, _)| *name);
        let expected =
            [("Live", EnvironmentKind::Production), ("staging", EnvironmentKind::Standard)];
        assert_eq!(kinds, expected);

        // Every address in the preview is the one it really got.
        let rows = services::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(rows.len(), 3);
        for row in &rows {
            let environment = all.iter().find(|one| one.id == row.environment_id).unwrap();
            assert_eq!(item(&shown, &row.name, &environment.name)["address"], *row.slug);
        }
    })
    .await;
}

#[tokio::test]
async fn an_app_finds_its_database_under_the_new_address() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let taken = one(postgres("Main DB", "hunter2-hunter2"));
        done(&cx, &team.admin, taken, &team).await;
        let shown = preview(&cx, &team.admin, RunImport::new(&team.id, shop())).await.unwrap();
        let (made, _) = done(&cx, &team.admin, shop(), &team).await;

        let live = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&made.project_ids[0]))
            .filter(environments::Column::Kind.eq(EnvironmentKind::Production))
            .one(db.read())
            .await
            .unwrap()
            .unwrap();
        let services = services::Entity::find()
            .filter(services::Column::EnvironmentId.eq(live.id))
            .all(db.read())
            .await
            .unwrap();
        let web = services.iter().find(|row| row.kind == ServiceKind::App).unwrap();
        assert_eq!(
            value_of(&db, &cx, &web.id, "DATABASE_URL").await,
            "postgresql://shop:hunter2-hunter2@main-db-2:5432/shop"
        );
        // Only the whole name is replaced.
        assert_eq!(
            value_of(&db, &cx, &web.id, "OTHER").await,
            "http://my-shop-db-x1y2z3/ shop-db-x1y2z3x main-db-2."
        );
        let live = item(&shown, "Web", "Live");
        assert_eq!(live["env_vars"], json!(["DATABASE_URL", "OTHER"]));
        assert!(live["notes"].to_string().contains("1bad-name"), "{live}");

        // Environments cannot reach each other here.
        let staging = item(&shown, "Web", "staging")["notes"].to_string();
        assert!(staging.contains("DATABASE_URL") && staging.contains("Main DB"), "{staging}");
    })
    .await;
}

#[tokio::test]
async fn what_podnest_refuses_is_left_out_and_the_rest_comes_over() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut found = shop();
        let services = &mut found.projects[0].environments[1].services;
        services.push(postgres("Short", "abc"));
        let (kind, reason) = ("app".into(), "Its kind is unknown.".into());
        services.push(FoundService::new("Odd", What::LeftOut { kind, reason }));
        let shown = preview(&cx, &team.admin, RunImport::new(&team.id, found.clone())).await;
        let shown = shown.unwrap();
        for (name, note) in [("Short", "8 to 128"), ("Odd", "unknown")] {
            let item = item(&shown, name, "Live");
            assert_eq!(item["state"], "left_out");
            assert!(item["notes"].to_string().contains(note), "{item}");
        }
        done(&cx, &team.admin, found, &team).await;
        assert_eq!(services::Entity::find().count(db.read()).await.unwrap(), 3);
    })
    .await;
}

#[tokio::test]
async fn what_an_app_had_around_it_is_kept_or_named() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut web = app("Web");
        let What::App { auto_deploy, .. } = &mut web.what else { unreachable!() };
        *auto_deploy = false;
        web.protected = true;
        web.domains = vec![FoundDomain {
            host: "shop.example.com".into(),
            path: "/".into(),
            port: Some(3000),
            service: None,
        }];
        let secret = "hunter2-file";
        web.mounts = vec![
            FoundMount { path: "/data/".into(), what: MountKind::Volume { name: "files".into() } },
            FoundMount { path: "/usr".into(), what: MountKind::Volume { name: "tools".into() } },
            FoundMount { path: "/more".into(), what: MountKind::Volume { name: "files".into() } },
            FoundMount { path: "/app/x".into(), what: MountKind::File { content: secret.into() } },
            FoundMount {
                path: "/logs".into(),
                what: MountKind::Folder { host_path: "/var/log".into() },
            },
        ];
        let mut found = one(web);
        found.projects[0].env = vec![var("SHARED", "1")];
        found.projects[0].environments[0].env = vec![var("STAGE", "2")];
        let shown = preview(&cx, &team.admin, RunImport::new(&team.id, found.clone())).await;
        let (made, event) = done(&cx, &team.admin, found, &team).await;

        let web = services::Entity::find().one(db.read()).await.unwrap().unwrap();
        let rows = crate::areas::volumes::of(db.read(), &web.id).await.unwrap();
        let places: Vec<_> =
            rows.iter().map(|row| (row.name.as_str(), row.mount_path.as_str())).collect();
        assert_eq!(places, [("files", "/data")]);
        assert!(web.auto_deploy_paused_at.is_some());
        assert!(gate::is_on(db.read(), &web.id).await.unwrap());
        assert_eq!(deploys::Entity::find().count(db.read()).await.unwrap(), 0);
        assert_eq!(value_of(&db, &cx, &made.project_ids[0], "SHARED").await, "1");
        assert_eq!(value_of(&db, &cx, &web.environment_id, "STAGE").await, "2");

        let record = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap().unwrap();
        let after = record.after.unwrap().0;
        assert_eq!(after["items"], shown.unwrap().after["items"]);
        let text = after.to_string();
        for part in [
            "Resume and publish the newest",
            "already has a volume named files",
            "at /usr is not",
            "shop.example.com",
            "/data",
            "/app/x",
            "/logs",
        ] {
            assert!(text.contains(part), "{part} is not in {text}");
        }
        assert!(!text.contains(secret));
    })
    .await;
}

/// An app whose Dockerfile was written in the other platform.
fn pasted(text: &str) -> FoundService {
    let dockerfile = Some(text.into());
    let settings = BTreeMap::from([("port".to_owned(), json!(3000))]);
    FoundService::new("Web", What::App { source: None, settings, dockerfile, auto_deploy: true })
}

#[tokio::test]
async fn a_written_dockerfile_comes_over_and_stays_secret() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let text = "FROM alpine:3\nENV TOKEN=hunter2";
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let action = RunImport::new(&team.id, one(pasted(text)));
        let hidden = action.hidden();
        let files = hidden.iter().find(|(name, _)| *name == "files").unwrap().1.expose();
        assert!(files.contains("Web: Dockerfile") && files.contains(text), "{files}");
        let Outcome::Waiting { plan_id, change } = run(&cx, &ai, action).await.unwrap() else {
            panic!("an AI imported it alone")
        };
        let app = &change.after["items"][2];
        assert_eq!(app["source"]["kind"], "inline");
        assert_eq!(app["settings"]["dockerfile"], "A new text with 2 lines");
        assert!(!json!(change).to_string().contains("hunter2"));
        approve(&cx, &team.owner, &plan_id).await.unwrap();

        let web = services::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert!(!web.settings.0.to_string().contains("hunter2"));
        let saved = open_dockerfile(&cx, &web.id, &web.settings.0).unwrap().unwrap();
        assert_eq!(saved.expose(), text);
        let source = SourceSpec::find(db.read(), &web.id).await.unwrap().unwrap();
        assert_eq!(source.kind, SourceKind::Inline);
        for event in audit_events::Entity::find().all(db.read()).await.unwrap() {
            assert!(!format!("{event:?}").contains("hunter2"), "{event:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn without_a_usable_dockerfile_the_rest_of_the_app_comes_over() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut web = pasted("FROM alpine:3\nCOPY hunter2 /app");
        web.env = vec![var("A", "1")];
        let (_, event) = done(&cx, &team.owner, one(web), &team).await;
        let web = services::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert!(SourceSpec::find(db.read(), &web.id).await.unwrap().is_none());
        assert_eq!(value_of(&db, &cx, &web.id, "A").await, "1");
        let event = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap().unwrap();
        let after = event.after.unwrap().0;
        let notes = notes(&after["items"][2]);
        assert!(notes.contains("Line 2 of the Dockerfile"), "{notes}");
        // The history keeps it forever, and any word of the text can be a secret.
        assert!(!after.to_string().contains("hunter2"), "{after}");
    })
    .await;
}

#[tokio::test]
async fn copies_come_over_unless_the_app_keeps_files() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let volume = MountKind::Volume { name: "files".into() };
        let folder = MountKind::Folder { host_path: "/srv/files".into() };
        let file = MountKind::File { content: "a=1".into() };
        for (what, expected) in
            [(None, 3), (Some(file), 3), (Some(volume.clone()), 1), (Some(folder), 1)]
        {
            let mut web = app("Web");
            let What::App { settings, .. } = &mut web.what else { unreachable!() };
            settings.insert("copies".into(), json!(3));
            let has_volume = matches!(what, Some(MountKind::Volume { .. }));
            web.mounts =
                what.into_iter().map(|what| FoundMount { path: "/data".into(), what }).collect();
            let (made, event) = done(&cx, &team.owner, one(web), &team).await;
            let project = made.project_ids[0].clone();
            let place = environments::Entity::find()
                .filter(environments::Column::ProjectId.eq(project))
                .one(db.read())
                .await
                .unwrap()
                .unwrap();
            let web = services::Entity::find()
                .filter(services::Column::EnvironmentId.eq(place.id))
                .one(db.read())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(copies(&web.settings.0), expected);
            let volumes = crate::areas::volumes::of(db.read(), &web.id).await.unwrap();
            assert_eq!(!volumes.is_empty(), has_volume);
            let event = audit_events::Entity::find_by_id(event).one(db.read()).await;
            let after = event.unwrap().unwrap().after.unwrap().0;
            let notes = notes(&after["items"][2]);
            assert_eq!(notes.contains("3 copies"), expected == 1, "{notes}");
        }
    })
    .await;
}

#[tokio::test]
async fn one_undo_moves_all_of_it_to_the_bin_and_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut found = shop();
        found.projects.push(FoundProject { name: "Blog".into(), ..Default::default() });
        let (_, event) = done(&cx, &team.owner, found, &team).await;
        let active = || async {
            let rows = projects::Entity::find().filter(projects::Column::DeletedAt.is_null());
            rows.count(db.read()).await.unwrap()
        };
        assert_eq!(active().await, 2);
        let Outcome::Done { audit_event_id, .. } = undo(&cx, &team.owner, &event).await.unwrap()
        else {
            panic!("it waits")
        };
        assert_eq!(active().await, 0);
        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert_eq!(active().await, 2);
    })
    .await;
}

#[tokio::test]
async fn it_needs_the_permission_for_everything_it_creates() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let refused = run(&cx, &team.member, RunImport::new(&team.id, shop())).await.unwrap_err();
        assert!(matches!(refused, Error::Forbidden { .. }), "{refused}");

        // A role that may create projects, but no databases.
        let tx = cx.db.begin_write().await.unwrap();
        roles::Entity::update_many()
            .col_expr(
                roles::Column::Permissions,
                podnest_db::sea_orm::sea_query::Expr::value(
                    r#"["*.read","projects.create","environments.create","services.create","env_vars.create"]"#,
                ),
            )
            .filter(roles::Column::Id.eq(crate::ROLE_MEMBER))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let refused = run(&cx, &team.member, RunImport::new(&team.id, shop())).await.unwrap_err();
        let missing = |permission: &str| permission == "databases.create";
        assert!(matches!(&refused, Error::Forbidden { permission } if missing(permission)));
        run(&cx, &team.member, RunImport::new(&team.id, one(app("Web")))).await.unwrap();

        let other = Team::add(&cx, "other").await;
        let refused = run(&cx, &other.owner, RunImport::new(&team.id, shop())).await.unwrap_err();
        assert!(matches!(refused, Error::NotFound { .. }), "{refused}");
    })
    .await;
}

#[tokio::test]
async fn an_ai_waits_for_a_person_and_the_secrets_survive_the_wait() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let action = RunImport::new(
            &team.id,
            one(FoundService { env: vec![var("TOKEN", "hunter2")], ..app("Web") }),
        );
        let hidden: Vec<_> = action.hidden().into_iter().map(|(_, value)| value).collect();
        assert!(hidden.iter().any(|value: &Secret| value.expose().contains("hunter2")));
        let Outcome::Waiting { plan_id, change } = run(&cx, &ai, action).await.unwrap() else {
            panic!("an AI imported it alone")
        };
        assert!(!json!(change).to_string().contains("hunter2"));
        assert_eq!(services::Entity::find().count(db.read()).await.unwrap(), 0);
        approve(&cx, &team.owner, &plan_id).await.unwrap();
        let web = services::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(value_of(&db, &cx, &web.id, "TOKEN").await, "hunter2");
    })
    .await;
}

#[tokio::test]
async fn an_import_that_is_too_large_or_empty_is_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let mut large = one(app("Web"));
        large.projects[0].environments[0].services = vec![app("Web"); 501];
        // Reading a megabyte of YAML takes about a second, and nothing else is saved meanwhile.
        let text =
            format!("services: {{ web: {{ image: x }} }}\n#{}", "x".repeat(MOST_COMPOSE / 3));
        let mut files = one(app("Web"));
        files.projects[0].environments[0].services = vec![stack("Tools", "tools", &text); 3];
        let mut texts = stack("Tools", "tools", "services: { web: { image: x } }");
        stack_of(&mut texts).files.insert("a".into(), "x".repeat(MOST_FILES / 3).into());
        let mut beside = one(app("Web"));
        beside.projects[0].environments[0].services = vec![texts; 4];
        let mut pasted_files = one(app("Web"));
        let much = pasted(&format!("FROM scratch\n#{}", "x".repeat(MOST_FILES / 3)));
        pasted_files.projects[0].environments[0].services = vec![much; 4];
        for found in [large, files, beside, pasted_files, Found::default()] {
            let refused = preview(&cx, &team.owner, RunImport::new(&team.id, found)).await;
            assert!(matches!(refused, Err(Error::Invalid { .. })), "{refused:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn it_stays_below_the_limits_of_the_team() {
    use crate::areas::teams::limits::{Amounts, CreateLimit};
    use podnest_db::kinds::ScopeType;

    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        // Two apps with 512 MB each, and a database with 1024 MB.
        for (memory_mb, fits) in [(2047, false), (2048, true)] {
            let amounts = Amounts { memory_mb: Some(memory_mb), ..Default::default() };
            let limit = CreateLimit::new(ScopeType::Team, &team.id, amounts);
            let Outcome::Done { audit_event_id, .. } = run(&cx, &team.owner, limit).await.unwrap()
            else {
                panic!()
            };
            let shown = preview(&cx, &team.owner, RunImport::new(&team.id, shop())).await;
            assert_eq!(shown.is_ok(), fits, "{memory_mb}");
            let made = run(&cx, &team.owner, RunImport::new(&team.id, shop())).await;
            assert_eq!(made.is_ok(), fits, "{memory_mb}");
            if !fits {
                undo(&cx, &team.owner, &audit_event_id).await.unwrap();
            }
        }
    })
    .await;
}

#[tokio::test]
async fn what_was_refused_is_not_recorded_and_notes_stay_short() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut web = app("Web");
        let What::App { source, .. } = &mut web.what else { unreachable!() };
        source.as_mut().unwrap().repo = Some("me:s3cr3t@git.example.com/o/shop.git".into());
        web.notes = vec!["ü".repeat(5_000); 200];
        let (_, event) = done(&cx, &team.owner, one(web), &team).await;
        let event = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap().unwrap();
        let after = event.after.unwrap().0;
        assert!(!after.to_string().contains("s3cr3t"), "{after}");
        assert!(after.to_string().len() < 100_000);
        let notes = after["items"][2]["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 51);
        assert!(notes[0].as_str().unwrap().contains("address"), "{}", notes[0]);
        assert_eq!(notes[50], "And 151 more like these.");
    })
    .await;
}

const STACK: &str = r#"
services:
  web:
    image: shop:${TAG}
    environment: { KEY: "${KEY}", DATABASE_URL: "${DATABASE_URL}" }
    volumes: ["./files/app.conf:/app.conf", "data:/data"]
    ports: ["8080:3000"]
  worker:
    image: shop:${TAG}
volumes:
  data:
"#;

fn stack(name: &str, old: &str, text: &str) -> FoundService {
    let what = What::Compose { stack: Stack::new(text), source: None, auto_deploy: true };
    FoundService { old_address: Some(old.into()), ..FoundService::new(name, what) }
}

fn stack_of(service: &mut FoundService) -> &mut Stack {
    let What::Compose { stack, .. } = &mut service.what else { panic!() };
    stack
}

fn notes(item: &Value) -> String {
    item["notes"].to_string()
}

#[tokio::test]
async fn a_compose_stack_comes_over_with_its_files_and_env_vars() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut tools = stack("Tools", "tools-1", STACK);
        stack_of(&mut tools).files.insert("files/app.conf".into(), "token=hunter2-file".into());
        // The page of a service that is not in the file is left out, and so is a second one.
        let pages = [("web", 3000), ("gone", 80), ("web", 3000)];
        stack_of(&mut tools).web = pages.map(|(name, port)| Web::new(name, port)).into();
        tools.env = vec![
            var("TAG", "7.1"),
            var("KEY", "hunter2-key"),
            var("DATABASE_URL", "postgresql://shop@shop-db/shop"),
            var("NEXT", "http://web-next-1:3000"),
            var("1bad-name", "1"),
            var("TAG", "8"),
        ];
        tools.protected = true;
        let mut database = postgres("Main DB", "hunter2-hunter2");
        database.old_address = Some("shop-db".into());
        let mut web = app("Web");
        web.env = vec![var("A", "http://web-tools-1:3000/ http://tools-1-worker-1 http://tools-1")];
        let mut found = one(web);
        let next = stack("Next", "next-1", "services: { web: { image: next, expose: [80] } }");
        found.projects[0].environments[0].services.extend([tools, next, database]);

        let shown = preview(&cx, &team.admin, RunImport::new(&team.id, found.clone())).await;
        let shown = shown.unwrap();
        let (_, event) = done(&cx, &team.admin, found, &team).await;
        let record = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap().unwrap();
        assert_eq!(record.after.as_ref().unwrap().0["items"], shown.after["items"]);
        assert!(!json!(shown).to_string().contains("hunter2"), "{shown:?}");

        // The order stays, though stacks are made last.
        let names: Vec<_> = shown.after["items"].as_array().unwrap()[2..].iter().collect();
        let names: Vec<_> = names.iter().map(|item| item["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Web", "Tools", "Next", "Main DB"]);
        let item = item(&shown, "Tools", "production");
        assert_eq!((&item["kind"], &item["state"]), (&json!("compose"), &json!("new")));
        assert_eq!(item["env_vars"], json!(["TAG", "KEY", "DATABASE_URL", "NEXT"]));
        assert_eq!(item["settings"]["images"]["web"], "shop:${TAG}");
        assert_eq!(item["settings"]["files"], json!(["files/app.conf"]));
        for note in ["1bad-name", "twice", "8080", "NEXT names Next", "login gate", "tools--web"] {
            assert!(notes(item).contains(note), "{note}: {item}");
        }

        let rows = services::Entity::find().all(db.read()).await.unwrap();
        let row = rows.iter().find(|row| row.name == "Tools").unwrap();
        assert_eq!((row.kind, row.slug.as_str()), (ServiceKind::Compose, "tools"));
        let settings = StackSettings::read(&row.settings.0).unwrap();
        assert_eq!(settings.web, [Web::new("web", 3000)]);
        assert!(!settings.open_ports);
        let content = settings.open(&cx, &row.id).unwrap();
        assert_eq!(content.compose.expose(), STACK);
        assert_eq!(content.files["files/app.conf"].expose(), "token=hunter2-file");
        assert!(gate::is_on(db.read(), &row.id).await.unwrap());
        assert_eq!(env_vars_of(&db, &row.id).await.len(), 4);
        let address = value_of(&db, &cx, &row.id, "DATABASE_URL").await;
        assert_eq!(address, "postgresql://shop@main-db/shop");
        let web = rows.iter().find(|row| row.name == "Web").unwrap();
        let value = value_of(&db, &cx, &web.id, "A").await;
        assert_eq!(value, "http://tools--web:3000/ http://tools--worker http://tools-1");
        assert_eq!(deploys::Entity::find().count(db.read()).await.unwrap(), 0);
    })
    .await;
}

/// The same checks as for a file that a person types in.
#[tokio::test]
async fn a_stack_that_podnest_refuses_is_left_out_with_the_reason() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let with = |more: &str| format!("services: {{ web: {{ image: x, {more} }} }}");
        for (text, reason) in [
            (String::new(), "Compose file"),
            (with("privileged: true"), "privileged"),
            (with("volumes: ['/etc:/etc']"), "folders of the server"),
            (with("volumes: ['/var/run/docker.sock:/x']"), "Docker socket"),
            (with("network_mode: host"), "network_mode"),
            ("hunter2: 1\nhunter2: 1".into(), "a mistake in the file"),
            // Any words will do, as long as the value is not in them.
            (with("volumes: ['${KEY}:/x']"), ""),
            (with("privileged: true, volumes: ['${KEY}:/x']"), "privileged"),
        ] {
            let mut stack = stack("Tools", "tools-1", &text);
            // An importer cannot allow them, whatever it says.
            stack_of(&mut stack).server_folders = vec!["/etc".into()];
            stack_of(&mut stack).open_ports = true;
            stack.env = vec![var("KEY", "hunter2")];
            let mut found = one(app("Web"));
            found.projects[0].environments[0].services.push(stack);
            let shown = preview(&cx, &team.owner, RunImport::new(&team.id, found.clone())).await;
            let shown = shown.unwrap();
            let item = item(&shown, "Tools", "production");
            assert_eq!(item["state"], "left_out", "{text}");
            assert_eq!(item["env_vars"], json!([]));
            assert!(item["notes"][0].as_str().unwrap().contains(reason), "{reason}: {item}");
            let (_, event) = done(&cx, &team.owner, found, &team).await;
            let event = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap();
            assert!(!event.unwrap().after.unwrap().0.to_string().contains("hunter2"), "{text}");
        }
        let kind = services::Column::Kind.eq(ServiceKind::Compose);
        let made = services::Entity::find().filter(kind).count(db.read()).await.unwrap();
        assert_eq!(made, 0);
    })
    .await;
}

#[tokio::test]
async fn a_stack_from_git_keeps_its_place_in_the_repository() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut tools = stack("Tools", "tools-1", "");
        stack_of(&mut tools).path = Some("deploy/compose.yml".into());
        stack_of(&mut tools).web = vec![Web::new("web", 3000)];
        tools.env = vec![var("KEY", "1")];
        let What::Compose { source, auto_deploy, .. } = &mut tools.what else { panic!() };
        let What::App { source: git, .. } = app("Web").what else { panic!() };
        (*source, *auto_deploy) = (git, false);
        done(&cx, &team.admin, one(tools), &team).await;
        let row = services::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(row.kind, ServiceKind::Compose);
        assert!(row.auto_deploy_paused_at.is_some());
        assert_eq!(row.settings.0["path"], "deploy/compose.yml");
        assert_eq!(row.settings.0["web"][0]["service"], "web");
        let source = sources::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(source.repo.as_deref(), Some("https://git.example.com/shop/web.git"));
    })
    .await;
}

#[tokio::test]
async fn a_stack_counts_for_the_limits_and_an_approver_sees_its_files() {
    use crate::areas::teams::limits::{Amounts, CreateLimit};
    use podnest_db::kinds::ScopeType;

    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let import = || {
            let mut tools = stack("Tools", "tools-1", STACK);
            stack_of(&mut tools).files.insert("files/app.conf".into(), "token=hunter2".into());
            RunImport::new(&team.id, one(tools))
        };
        let hidden = import().hidden();
        let (name, value) = &hidden[0];
        assert_eq!((hidden.len(), *name), (1, "files"));
        assert!(value.expose().contains("image: shop") && value.expose().contains("hunter2"));

        // Two containers with 1024 MB each.
        for (memory_mb, fits) in [(2047, false), (2048, true)] {
            let amounts = Amounts { memory_mb: Some(memory_mb), ..Default::default() };
            let limit = CreateLimit::new(ScopeType::Team, &team.id, amounts);
            let Outcome::Done { audit_event_id, .. } = run(&cx, &team.owner, limit).await.unwrap()
            else {
                panic!()
            };
            assert_eq!(preview(&cx, &team.owner, import()).await.is_ok(), fits, "{memory_mb}");
            assert_eq!(run(&cx, &team.owner, import()).await.is_ok(), fits, "{memory_mb}");
            if !fits {
                undo(&cx, &team.owner, &audit_event_id).await.unwrap();
            }
        }
    })
    .await;
}

fn domain(host: &str, path: &str, port: Option<u16>, service: Option<&str>) -> FoundDomain {
    FoundDomain { host: host.into(), path: path.into(), port, service: service.map(str::to_owned) }
}

#[tokio::test]
async fn domains_come_over_and_wait_until_the_name_points_here() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut web = app("Web");
        web.domains = vec![
            domain("Shop.example.com", "/", Some(3000), None),
            domain("shop.example.com", "/blog", None, None),
            domain("*.example.com", "/", None, None),
            domain("a.example.com", "/api", Some(3001), None),
        ];
        let text = "services: { web: { image: x }, api: { image: y }, docs: { image: z } }";
        let mut tools = stack("Tools", "tools-1", text);
        stack_of(&mut tools).web =
            vec![Web::new("web", 80), Web::new("api", 80), Web::new("docs", 90)];
        tools.domains = vec![
            domain("web.example.com", "/", None, Some("web")),
            domain("api.example.com", "/", Some(80), Some("api")),
            domain("docs.example.com", "/", Some(90), Some("docs")),
            // Visitors would get another part of the stack.
            domain("api2.example.com", "/", Some(80), Some("api")),
            domain("lost.example.com", "/", None, Some("worker")),
            domain("a.example.com", "/", Some(80), Some("web")),
        ];
        let mut found = one(web);
        found.projects[0].environments[0].services.push(tools);
        let shown = preview(&cx, &team.admin, RunImport::new(&team.id, found.clone())).await;
        let shown = shown.unwrap();
        assert_eq!(domains::Entity::find().count(db.read()).await.unwrap(), 0);
        let (_, event) = done(&cx, &team.admin, found, &team).await;
        let record = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap().unwrap();
        assert_eq!(record.after.unwrap().0["items"], shown.after["items"]);

        let text = notes(item(&shown, "Web", "production"));
        for note in ["already has shop.example.com", "without a *", "a.example.com/api is added"] {
            assert!(text.contains(note), "{note}: {text}");
        }
        let text = notes(item(&shown, "Tools", "production"));
        for note in ["api2.example.com is not", "lost.example.com is not", "belongs to Web"] {
            assert!(text.contains(note), "{note}: {text}");
        }
        let rows = domains::Entity::find().all(db.read()).await.unwrap();
        assert!(rows.iter().all(|row| row.status == "waiting_for_dns"));
        let mut hosts: Vec<_> = rows.iter().map(|row| (row.host.as_str(), row.port)).collect();
        hosts.sort_unstable();
        let expected = [
            ("a.example.com", Some(3001)),
            ("api.example.com", Some(80)),
            ("docs.example.com", Some(90)),
            ("shop.example.com", Some(3000)),
            ("web.example.com", None),
        ];
        assert_eq!(hosts, expected);
        let tools = services::Column::Name.eq("Tools");
        let row = services::Entity::find().filter(tools).one(db.read()).await.unwrap().unwrap();
        let pages = StackSettings::read(&row.settings.0).unwrap().web;
        let named: Vec<_> = pages.iter().map(|page| page.host.as_deref()).collect();
        assert_eq!(named, [None, Some("api.example.com"), None]);
    })
    .await;
}

#[tokio::test]
async fn labels_that_keep_strangers_out_turn_the_gate_on() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let with =
            |label: &str| format!("services: {{ web: {{ image: x, labels: ['{label}'] }} }}");
        let auth = with("traefik.http.middlewares.a.BasicAuth.users=me:x");
        let mut found = one(stack("Closed", "a", &auth));
        let services = &mut found.projects[0].environments[0].services;
        services.push(stack("Open", "b", &with("traefik.http.middlewares.a.compress=true")));
        services.push(stack("Far", "d", &with("traefik.http.routers.a.middlewares=login@file")));
        services.push(stack("Other", "c", &with("notes=basicauth")));
        done(&cx, &team.admin, found, &team).await;
        for (name, on) in [("Closed", true), ("Far", true), ("Open", false), ("Other", false)] {
            let of = services::Column::Name.eq(name);
            let row = services::Entity::find().filter(of).one(db.read()).await.unwrap().unwrap();
            assert_eq!(gate::is_on(db.read(), &row.id).await.unwrap(), on, "{name}");
        }
    })
    .await;
}

/// Each one is looked up again and again, for a name that the import chose.
#[tokio::test]
async fn an_import_brings_a_limited_number_of_domains() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut services = Vec::new();
        for name in ["A", "B", "C", "D", "E"] {
            let mut web = app(name);
            web.old_address = None;
            let host = |number| format!("{name}{number}.example.com");
            web.domains = (0..60).map(|number| domain(&host(number), "/", None, None)).collect();
            services.push(web);
        }
        let mut found = one(app("Web"));
        found.projects[0].environments[0].services = services;
        let shown = preview(&cx, &team.admin, RunImport::new(&team.id, found.clone())).await;
        let shown = shown.unwrap();
        let (_, event) = done(&cx, &team.admin, found, &team).await;
        let record = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap().unwrap();
        assert_eq!(record.after.unwrap().0["items"], shown.after["items"]);
        assert!(notes(item(&shown, "A", "production")).contains("10 of its addresses"));
        assert!(notes(item(&shown, "E", "production")).contains("60 of its addresses"));
        assert_eq!(domains::Entity::find().count(db.read()).await.unwrap(), 200);
    })
    .await;
}

#[tokio::test]
async fn no_part_of_an_env_var_reaches_the_history() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mut kept = 0;
        for (what, value) in [
            ("cap_add: ['${KEY}']", "hunter2-secret"),
            ("volumes: ['${KEY}']", "hunter2-secret:/x"),
            ("volumes: ['${KEY}']", "/hunter2/secret:/x"),
            ("sysctls: ['${KEY}']", "hunter2=secret"),
            ("links: ['${KEY}']", "hunter2:secret"),
            ("ports: ['${KEY}:80']", "hunter2"),
            ("ports: ['${KEY}:80']", "54321"),
            ("depends_on: ['${KEY}']", "hunter2"),
            ("mem_limit: '${KEY}'", "hunter2"),
            ("environment: { A: '${B:?${KEY}}' }", "hunter2"),
            ("environment: { A: '${B:?hunter2}' }", "1"),
            ("image: 'x:${KEY}'", "h2"),
            ("image: 'x:${KEY}'", "hunter2 secret"),
            ("build: { context: '${KEY}' }", "hunter2/../.."),
            ("network_mode: '${KEY}'", "hunter2"),
            ("user: '${KEY}'", "hunter2 secret"),
        ] {
            let image = if what.starts_with("image") { "" } else { "image: 'postgres:17', " };
            let text = format!("services: {{ web: {{ {image}{what} }} }}");
            let mut stack = stack("Tools", "tools-1", &text);
            stack.env = vec![var("KEY", value), var("NAME", "postgres")];
            let (_, event) = done(&cx, &team.owner, one(stack), &team).await;
            let event = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap();
            let after = event.unwrap().after.unwrap().0;
            let item = after["items"][2].clone();
            let shown = item.to_string().to_lowercase();
            for part in ["hunter2", "secret", "54321", ":h2"] {
                assert!(!shown.contains(part), "{what} {value}: {item}");
            }
            // A value that is also a usual word changes nothing.
            assert!(!shown.contains("${name}"), "{item}");
            kept += usize::from(item["state"] == "new");
        }
        assert!(kept > 0);
    })
    .await;
}

#[test]
fn labels_that_may_keep_strangers_out_are_noticed() {
    let router = "traefik.http.routers.a.middlewares";
    for labels in [
        format!("- {router}=login@file"),
        // Defined in another stack, or in a variable.
        format!("- \"{router}=login\""),
        format!("{router}: 'gzip, login'\ntraefik.http.middlewares.gzip.compress: true"),
        format!("- {router}=${{RULES}}"),
        "- traefik.http.middlewares.login.basicauth.users=a:b".to_owned(),
        // A chain that is defined here, of one that is not.
        format!("- {router}=all\n- traefik.http.middlewares.all.chain.middlewares=login"),
        format!("{{ {router}: login, traefik.http.middlewares.gzip.compress: true }}"),
        "traefik.http.routers.a.tls.options: certificates@file".to_owned(),
        "caddy.import: login".to_owned(),
        "caddy.authorize: with rules".to_owned(),
        "label_file: ./labels".to_owned(),
    ] {
        assert!(asks_for_login(&labels), "{labels}");
    }
    let gzip = "- traefik.http.middlewares.gzip.compress=true";
    for labels in [
        format!("- \"{router}=gzip\"\n{gzip}"),
        format!("{gzip}\n{router}: gzip"),
        "- traefik.http.routers.a.rule=Host(`a.example.com`)".to_owned(),
        "caddy.reverse_proxy: \"{{upstreams 80}}\"".to_owned(),
        "environment: { LOGIN: basicauth }".to_owned(),
    ] {
        assert!(!asks_for_login(&labels), "{labels}");
    }
}

/// Whoever imports it, and also if it comes from another Podnest.
#[tokio::test]
async fn an_import_never_gives_the_servers_own_network() {
    use podnest_db::entities::settings;
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        for from_podnest in [false, true] {
            for (name, value) in [
                ("host_network", json!(true)),
                ("network_mode", json!("host")),
                ("docker", json!({ "network_mode": "host" })),
            ] {
                let mut web = app("Web");
                let What::App { settings, .. } = &mut web.what else { unreachable!() };
                settings.insert(name.into(), value);
                let found = Found { from_podnest, ..one(web) };
                let shown = preview(&cx, &team.owner, RunImport::new(&team.id, found.clone()));
                let shown = shown.await.unwrap();
                assert_eq!(item(&shown, "Web", "production")["state"], "left_out", "{name}");
                done(&cx, &team.owner, found, &team).await;
            }
        }
        assert_eq!(services::Entity::find().count(db.read()).await.unwrap(), 0);
        let on = settings::Column::Key.starts_with("host_network:");
        let on = settings::Entity::find().filter(on).count(db.read()).await.unwrap();
        assert_eq!(on, 0);
    })
    .await;
}
