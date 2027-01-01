//! Apps that are connected to a database: a real app, and a real PostgreSQL whose password changes.

mod world;

use std::time::{Duration, Instant};

use podnest_actions::areas::{
    compose::{CreateCompose, RestartCompose, Stack},
    databases::{CreateDatabase, DeleteDatabase, NewDatabase, SetPassword},
    deploys::{CreateDeploy, RestartApp, ResumeDeploys, Rollback, hidden_of_deploy, open_env},
    env_vars::{ConnectDatabase, CreateEnvVar, DatabasePart, DeleteEnvVar},
};
use podnest_core::new_id;
use podnest_db::{
    entities::{build_logs, deploys, env_vars, jobs},
    kinds::{DeployState, ScopeType},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use podnest_engine::repair::repair;
use serde_json::json;
use tokio::time::sleep;
use world::{World, docker, run};

/// Only starts if it gets in. Then it shows who it is in the database, and its version.
fn app(version: &str) -> String {
    format!(
        "FROM postgres:17-alpine\nENTRYPOINT []\n\
         CMD echo \"to $DATABASE_URL\"; psql -X \"$DATABASE_URL\" -c 'SELECT 1' || exit 4; \
         while :; do printf 'HTTP/1.1 200 OK\\r\\nConnection: close\\r\\n\\r\\n%s {version}' \
         \"$(psql -XAt \"$DATABASE_URL\" -c 'SELECT current_user')\" | nc -l -p $PORT; done\n"
    )
}

async fn database(world: &World) -> (String, String) {
    let name = new_id("shop").replace('_', "-");
    let new = NewDatabase {
        environment_id: world.environment.clone(),
        server_id: podnest_actions::LOCAL_SERVER.into(),
        name: name.clone(),
        engine: "postgres".into(),
        password: Some("first-password-1".into()),
        ..Default::default()
    };
    let id = world.act(CreateDatabase::new(new).unwrap()).await.id;
    world.finish().await;
    (id, name)
}

async fn new_password(world: &World, database: &str, password: &str) {
    world.act(SetPassword::new(database, Some(password.into())).unwrap()).await;
    world.finish().await;
}

/// The small server of the app has pauses between two answers.
async fn shows(world: &World, host: &str, text: &str) {
    let start = Instant::now();
    loop {
        let seen = world.visit(host, "/").await;
        if matches!(&seen, Ok((200, seen)) if seen.trim() == text) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{seen:?} is not {text}");
        sleep(Duration::from_millis(100)).await;
    }
}

fn url_of(world: &World, row: &deploys::Model) -> String {
    open_env(&world.cx, row).unwrap()["DATABASE_URL"].value.expose().to_owned()
}

#[test]
fn an_app_gets_in_after_every_change_of_the_password() {
    run(async {
        let world = World::new().await;
        let (database, name) = database(&world).await;
        let site = world.app("site").await;
        let parts = [("DATABASE_URL", DatabasePart::Url), ("DATABASE_HOST", DatabasePart::Host)];
        world.act(ConnectDatabase::new(&site.id, &database, parts)).await;
        let typed = "${{DATABASE_URL}}?own=1";
        let own = CreateEnvVar::new(ScopeType::Service, &site.id, "OWN_URL", typed.into());
        world.act(own).await;

        site.push(&[("Dockerfile", &app("one"))]);
        let first = site.deploy().await;
        assert_eq!((first.state, first.reason.as_deref()), (DeployState::Ready, None));
        shows(&world, "site.apps.test", "app one").await;
        assert_eq!(
            url_of(&world, &first),
            format!("postgres://app:first%2Dpassword%2D1@{name}:5432/app")
        );
        let hidden = hidden_of_deploy(&world.cx, &first.id).await.unwrap();
        assert_eq!(hidden.hide("no first-password-1 here"), "no *** here");

        new_password(&world, &database, "second-password-2").await;
        site.push(&[("Dockerfile", &app("two"))]);
        let second = site.deploy().await;
        assert_eq!((second.state, second.reason.as_deref()), (DeployState::Ready, None));
        shows(&world, "site.apps.test", "app two").await;

        // The first version still runs, with a password that opens nothing any more.
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(site.live().await.as_ref(), Some(&first.id));
        shows(&world, "site.apps.test", "app one").await;
        let hidden = hidden_of_deploy(&world.cx, &first.id).await.unwrap();
        assert_eq!(hidden.hide("no second-password-2 here"), "no *** here");
        // What uses the address is new as well.
        let again = world.deploy(&first.id).await;
        let own = open_env(&world.cx, &again).unwrap()["OWN_URL"].value.expose().to_owned();
        assert_eq!(own, format!("{}?own=1", url_of(&world, &again)));
        assert!(own.contains("second"), "{own}");

        new_password(&world, &database, "third-password-3").await;
        world.act(RestartApp { id: site.id.clone() }).await;
        world.finish().await;
        shows(&world, "site.apps.test", "app one").await;

        // The newest version still runs too, and is the next one that visitors see.
        world.act(ResumeDeploys { service_id: site.id.clone(), publish_newest: true }).await;
        world.finish().await;
        assert_eq!(site.live().await.as_ref(), Some(&second.id));
        shows(&world, "site.apps.test", "app two").await;

        // Whoever took the password away from the app does not find it there again. That it still
        // gets the host does not change that.
        let vars = env_vars::Entity::find().filter(env_vars::Column::Name.eq("DATABASE_URL"));
        let var = vars.one(world.cx.db.read()).await.unwrap().unwrap();
        world.act(DeleteEnvVar { id: var.id }).await;
        new_password(&world, &database, "fourth-password-4").await;
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        world.act(RestartApp { id: site.id.clone() }).await;
        world.finish().await;
        for id in [&first.id, &second.id] {
            assert!(!url_of(&world, &world.deploy(id).await).contains("fourth"));
        }
    });
}

#[test]
fn without_the_database_a_deploy_says_so() {
    run(async {
        let world = World::new().await;
        let (database, _) = database(&world).await;
        let site = world.app("site").await;
        let url = [("DATABASE_URL", DatabasePart::Url)];
        world.act(ConnectDatabase::new(&site.id, &database, url)).await;
        world.act(DeleteDatabase { id: database }).await;
        world.finish().await;
        site.push(&[("Dockerfile", &app("one"))]);
        let failed = site.deploy().await;
        assert_eq!(failed.state, DeployState::Failed);
        let reason = failed.reason.unwrap();
        assert!(reason.contains("DATABASE_URL") && reason.contains("not there"), "{reason}");
    });
}

#[test]
fn a_compose_project_gets_it_too() {
    run(async {
        let world = World::new().await;
        let (database, _) = database(&world).await;
        let file = "services:\n  web:\n    image: busybox:1.37\n    init: true\n    expose: [80]\n    \
                    environment:\n      KEY: ${PASSWORD}\n    command: sh -c 'mkdir /www; echo \
                    \"$$KEY\" > /www/index.html; httpd -f -h /www -p 80'\n";
        let stack = CreateCompose::new(&world.environment, "stack", Stack::new(file));
        let id = world.act(stack).await.id;
        world.remember_images(&id);
        let password = [("PASSWORD", DatabasePart::Password)];
        world.act(ConnectDatabase::new(&id, &database, password)).await;
        // Previews have theirs at the environment.
        let tx = world.cx.db.begin_write().await.unwrap();
        env_vars::Entity::update_many()
            .col_expr(env_vars::Column::ScopeType, Expr::value(ScopeType::Environment))
            .col_expr(env_vars::Column::ScopeId, Expr::value(&*world.environment))
            .filter(env_vars::Column::ScopeId.eq(&id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
        world.finish().await;
        let deploy = world.deploy(&deploy).await;
        assert_eq!((deploy.state, deploy.reason.as_deref()), (DeployState::Ready, None));
        shows(&world, "stack.apps.test", "first-password-1").await;

        new_password(&world, &database, "second-password-2").await;
        // By itself, nothing restarts.
        podnest_engine::compose::repair(&world.engine).await.unwrap();
        shows(&world, "stack.apps.test", "first-password-1").await;
        world.act(RestartCompose { id }).await;
        world.finish().await;
        shows(&world, "stack.apps.test", "second-password-2").await;
    });
}

/// Shows the password, but only as long as it starts with the right word.
const PICKY: &str = "services:\n  web:\n    image: busybox:1.37\n    init: true\n    expose: [80]\n    \
    environment:\n      KEY: ${PASSWORD}\n    command: sh -c 'echo \"got $$KEY\"; case $$KEY in \
    first*) ;; *) exit 3;; esac; mkdir /www; echo ok > /www/index.html; httpd -f -h /www -p 80'\n";

#[test]
fn a_new_password_is_not_in_the_log_of_a_project_that_crashes_with_it() {
    run(async {
        let world = World::new().await;
        let (database, _) = database(&world).await;
        let id =
            world.act(CreateCompose::new(&world.environment, "stack", Stack::new(PICKY))).await.id;
        world.remember_images(&id);
        let password = [("PASSWORD", DatabasePart::Password)];
        world.act(ConnectDatabase::new(&id, &database, password)).await;
        let first = world.act(CreateDeploy::new(&id, None)).await.id;
        world.finish().await;
        world.act(CreateDeploy::new(&id, None)).await;
        world.finish().await;
        shows(&world, "stack.apps.test", "ok").await;

        new_password(&world, &database, "second-password-2").await;
        world.act(Rollback { deploy_id: first.clone() }).await;
        world.finish().await;
        let db = world.cx.db.read();
        let logs = build_logs::Entity::find().filter(build_logs::Column::DeployId.eq(&first));
        let log = format!("{:?}", logs.all(db).await.unwrap());
        assert!(log.contains("It could not go live again") && log.contains("got ***"), "{log}");
        assert!(!log.contains("second-password-2"), "{log}");
        let jobs = format!("{:?}", jobs::Entity::find().all(db).await.unwrap());
        assert!(jobs.contains("got ***") && !jobs.contains("second-password-2"), "{jobs}");
    });
}

#[test]
fn a_new_password_cannot_raise_what_a_project_may_use() {
    run(async {
        let world = World::new().await;
        let (database, _) = database(&world).await;
        new_password(&world, &database, "00000064m").await;
        let file = "services:\n  web:\n    image: busybox:1.37\n    init: true\n    expose: [80]\n    \
                    mem_limit: ${PASSWORD}\n    command: sh -c 'mkdir /www; echo ok > \
                    /www/index.html; httpd -f -h /www -p 80'\n";
        let stack = CreateCompose::new(&world.environment, "stack", Stack::new(file));
        let id = world.act(stack).await.id;
        world.remember_images(&id);
        let password = [("PASSWORD", DatabasePart::Password)];
        world.act(ConnectDatabase::new(&id, &database, password)).await;
        let deploy = world.act(CreateDeploy::new(&id, None)).await.id;
        world.finish().await;
        let saved = async || open_env(&world.cx, &world.deploy(&deploy).await).unwrap();
        assert_eq!(saved().await["PASSWORD"].value.expose(), "00000064m");

        new_password(&world, &database, "00000064g").await;
        world.act(RestartCompose { id: id.clone() }).await;
        world.finish().await;
        let jobs = jobs::Entity::find().all(world.cx.db.read()).await.unwrap();
        let errors: Vec<_> = jobs.into_iter().filter_map(|job| job.error).collect();
        assert!(errors.iter().any(|error| error.contains("Deploy it again")), "{errors:?}");
        assert_eq!(saved().await["PASSWORD"].value.expose(), "00000064m");

        // The repair starts nothing with it either.
        podnest_engine::compose::repair(&world.engine).await.unwrap();
        shows(&world, "stack.apps.test", "ok").await;
        assert_eq!(saved().await["PASSWORD"].value.expose(), "00000064m");

        // Less is fine.
        new_password(&world, &database, "00000032m").await;
        world.act(RestartCompose { id }).await;
        world.finish().await;
        shows(&world, "stack.apps.test", "ok").await;
        assert_eq!(saved().await["PASSWORD"].value.expose(), "00000032m");
    });
}

#[test]
fn all_copies_of_a_version_have_the_same_password() {
    run(async {
        let world = World::new().await;
        let (database, _) = database(&world).await;
        let site = world.app("site").await;
        site.set("copies", json!(2)).await;
        let url = [("DATABASE_URL", DatabasePart::Url)];
        world.act(ConnectDatabase::new(&site.id, &database, url)).await;
        // It crashes at each start once that file is there.
        let page = "FROM busybox:1.37\nCMD [ ! -f /broken ] && mkdir -p /www && \
                    echo one > /www/index.html && exec httpd -f -p $PORT -h /www\n";
        site.push(&[("Dockerfile", page)]);
        let first = site.deploy().await;
        assert_eq!((first.state, first.reason.as_deref()), (DeployState::Ready, None));
        let both_have = |part: &str| {
            for name in [first.id.clone(), format!("{}-2", first.id)] {
                let has = docker(&["exec", &name, "printenv", "DATABASE_URL"]);
                assert!(has.contains(part), "{name} has {has}, not {part}");
            }
        };
        both_have("first%2D");

        // The other one still runs, so the one that repair makes again is like it.
        new_password(&world, &database, "second-password-2").await;
        docker(&["rm", "-f", &format!("{}-2", first.id)]);
        repair(&world.engine).await.unwrap();
        both_have("first%2D");
        assert!(url_of(&world, &world.deploy(&first.id).await).contains("first%2D"));

        // Also while the other one crashes and starts again and again.
        docker(&["exec", &first.id, "touch", "/broken"]);
        docker(&["restart", "-t", "0", &first.id]);
        docker(&["rm", "-f", &format!("{}-2", first.id)]);
        sleep(Duration::from_secs(3)).await;
        repair(&world.engine).await.unwrap();
        assert!(url_of(&world, &world.deploy(&first.id).await).contains("first%2D"));

        // Both are awake when somebody goes back, and both start again.
        site.push_text("two");
        assert_eq!(site.deploy().await.state, DeployState::Ready);
        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        both_have("second%2D");

        // Nobody has to deploy after all of them are gone.
        new_password(&world, &database, "third-password-3").await;
        docker(&["rm", "-f", &first.id, &format!("{}-2", first.id)]);
        repair(&world.engine).await.unwrap();
        both_have("third%2D");
    });
}
