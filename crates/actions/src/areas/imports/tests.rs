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
    areas::{databases::Limits, env_vars, gate, services::SourceSpec},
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
    FoundService::new(name, What::App { source: Some(source), settings, auto_deploy: true })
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
        var("bad-name", "1"),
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
        assert!(live["notes"].to_string().contains("bad-name"), "{live}");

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
            FoundMount { path: "/data".into(), what: MountKind::Volume { name: "files".into() } },
            FoundMount { path: "/app/x".into(), what: MountKind::File { content: secret.into() } },
            FoundMount {
                path: "/logs".into(),
                what: MountKind::Folder { host_path: "/var/log".into() },
            },
        ];
        let mut found = one(web);
        found.projects[0].env = vec![var("SHARED", "1")];
        found.projects[0].environments[0].env = vec![var("STAGE", "2")];
        let (made, event) = done(&cx, &team.admin, found, &team).await;

        let web = services::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert!(web.auto_deploy_paused_at.is_some());
        assert!(gate::is_on(db.read(), &web.id).await.unwrap());
        assert_eq!(deploys::Entity::find().count(db.read()).await.unwrap(), 0);
        assert_eq!(value_of(&db, &cx, &made.project_ids[0], "SHARED").await, "1");
        assert_eq!(value_of(&db, &cx, &web.environment_id, "STAGE").await, "2");

        let record = audit_events::Entity::find_by_id(event).one(db.read()).await.unwrap().unwrap();
        let text = record.after.unwrap().0.to_string();
        for part in ["shop.example.com", "/data", "/app/x", "/logs"] {
            assert!(text.contains(part), "{part} is not in {text}");
        }
        assert!(!text.contains(secret));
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
        for found in [large, Found::default()] {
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
