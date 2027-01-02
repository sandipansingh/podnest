use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::*,
    kinds::{ConnectionKind, DeployState, JobState},
    sea_orm::{ActiveModelTrait, EntityTrait, IntoActiveModel, PaginatorTrait},
    testing::both,
};

use super::*;
use crate::{
    Actor, ActorKind, Outcome,
    areas::{
        compose::{CreateCompose, Stack},
        projects::CreateProject,
        templates::{InstallTemplate, Installed, UpdateTemplateService},
    },
    preview, run,
    testing::Team,
    undo,
};

const COMPOSE: &str = "services:
  web:
    image: ghost:6
    ports: ['2368']
    environment:
      url: https://${HOST}
      mail: ${MAIL}
      database__password: ${DB_PASSWORD}
    volumes: ['./nginx.conf:/nginx.conf:ro']
  db:
    image: mysql:8
    environment: { MYSQL_PASSWORD: '${DB_PASSWORD}', MYSQL_DATABASE: '${DB}' }
";

fn variable(name: &str, from: ValueFrom) -> TeamTemplateVariable {
    TeamTemplateVariable {
        name: name.into(),
        from,
        value: None,
        required: from == ValueFrom::Person,
        service: None,
    }
}

fn blog() -> TeamTemplateContent {
    let db = variable("DB", ValueFrom::Fixed);
    TeamTemplateContent {
        name: "Our blog".into(),
        description: "With our theme.".into(),
        compose: COMPOSE.into(),
        files: [("nginx.conf".to_owned(), "server_name ${HOST};".to_owned())].into(),
        variables: vec![
            variable("HOST", ValueFrom::Address),
            variable("MAIL", ValueFrom::Person),
            variable("DB_PASSWORD", ValueFrom::Password),
            TeamTemplateVariable { value: Some("ghost".into()), ..db },
        ],
        memory_mb: Some(256),
        ..Default::default()
    }
}

struct Shop {
    cx: Cx,
    team: Team,
    project: String,
    environment: String,
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let (project, environment) = place(&cx, &team).await;
        Self { cx, team, project, environment }
    }

    async fn save(&self, content: TeamTemplateContent) -> (String, String) {
        let new = CreateTeamTemplate::new(&self.team.id, content);
        let (made, event) = done(run(&self.cx, &self.team.admin, new).await);
        (made.id, event)
    }

    fn install(&self, id: &str) -> InstallTemplate {
        let mut action = InstallTemplate::new(&self.cx, id, &self.environment, "News");
        action.variables.insert("MAIL".into(), "me@example.com".into());
        action.apps_domain = Some("apps.test".into());
        action
    }

    fn update(&self, id: &str) -> UpdateTemplateService {
        let mut action = UpdateTemplateService::new(&self.cx, id);
        action.apps_domain = Some("apps.test".into());
        action
    }

    async fn found(&self, id: &str) -> OpenTeamTemplate {
        let db = self.cx.db.read();
        read(db, find(db, id).await.unwrap()).await.unwrap()
    }

    /// The last version of the only service, with its env.
    async fn last(&self) -> (deploys::Model, BTreeMap<String, String>) {
        let last = deploys::Entity::find().order_by_desc(deploys::Column::Number);
        let last = last.one(self.cx.db.read()).await.unwrap().unwrap();
        let env = open_env(&self.cx, &last).unwrap().into_iter();
        let env = env.map(|(name, value)| (name, value.value.expose().to_owned())).collect();
        (last, env)
    }

    /// Does the part of `engine`.
    async fn goes_live(&self, version: &str) {
        let (last, _) = self.last().await;
        let db = self.cx.db.read();
        let service = services::Entity::find_by_id(&last.service_id).one(db).await.unwrap();
        let tx = self.cx.db.begin_write().await.unwrap();
        let mut service = service.unwrap().into_active_model();
        service.live_deploy_id = Set(Some(last.id));
        service.version = Set(Some(version.into()));
        service.update(&*tx).await.unwrap();
        let ready = deploys::ActiveModel { state: Set(DeployState::Ready), ..Default::default() };
        deploys::Entity::update_many().set(ready).exec(&*tx).await.unwrap();
        let ended = jobs::ActiveModel { state: Set(JobState::Done), ..Default::default() };
        jobs::Entity::update_many().set(ended).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Somebody with only these rights, in the whole team or in one project.
    async fn someone(&self, permissions: &[&str], project_id: Option<&str>) -> Actor {
        let (user, role) = (new_id("usr"), new_id("role"));
        let tx = self.cx.db.begin_write().await.unwrap();
        users::Entity::insert(users::ActiveModel {
            id: Set(user.clone()),
            email: Set(format!("{user}@example.com")),
            name: Set("Sam".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set(role.clone()),
            team_id: Set(Some(self.team.id.clone())),
            name: Set(role.clone()),
            permissions: Set(Json(json!(permissions))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::insert(members::ActiveModel {
            id: Set(new_id("mem")),
            team_id: Set(self.team.id.clone()),
            user_id: Set(user.clone()),
            role_id: Set(role),
            project_id: Set(project_id.map(str::to_owned)),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        Actor { kind: ActorKind::Person, id: user, ip: None }
    }
}

async fn place(cx: &Cx, team: &Team) -> (String, String) {
    let new = CreateProject::new(&team.id, "Shop");
    let project = done(run(cx, &team.owner, new).await).0.id;
    let environment =
        environments::Entity::find().filter(environments::Column::ProjectId.eq(&project));
    let environment = environment.one(cx.db.read()).await.unwrap().unwrap().id;
    (project, environment)
}

fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn error<T>(result: Result<T>) -> Error {
    result.err().expect("an error")
}

fn refused(content: &TeamTemplateContent) -> String {
    let Err(error) = content.checked("otpl_1") else { panic!("it was not refused") };
    error.public_message()
}

#[tokio::test]
async fn a_saved_template_is_installed_with_values_of_its_own() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (id, _) = shop.save(blog()).await;
        let found = shop.found(&id).await;
        assert_eq!((found.about.summary.version, &*found.about.team_id), (1, &*shop.team.id));
        // The only service with a port is its page.
        assert_eq!(found.content.web, [Web::new("web", 2368)]);

        let plan = preview(&shop.cx, &shop.team.admin, shop.install(&id)).await.unwrap();
        assert_eq!(plan.after["images"], json!({ "db": "mysql:8", "web": "ghost:6" }));
        assert_eq!(plan.after["addresses"], json!(["news.apps.test"]));
        let (installed, _) = done(run(&shop.cx, &shop.team.admin, shop.install(&id)).await);
        let Installed { id: service_id, made } = installed;
        let (deploy, env) = shop.last().await;
        assert_eq!(env["HOST"], "news.apps.test");
        assert_eq!((&*env["MAIL"], &*env["DB"]), ("me@example.com", "ghost"));
        assert_eq!(env["DB_PASSWORD"].len(), 32);
        assert_eq!(made.keys().collect::<Vec<_>>(), ["DB_PASSWORD"]);
        let settings = crate::areas::compose::StackSettings::read(&deploy.settings.0).unwrap();
        assert_eq!((settings.memory_mb, settings.total_memory_mb), (256, Some(512)));
        assert!(!settings.open_ports && settings.server_folders.is_empty());
        let content = settings.open(&shop.cx, &service_id).unwrap();
        assert_eq!(content.files["nginx.conf"].expose(), "server_name news.apps.test;");

        // What a person typed is not shown again, whatever its name is.
        let vars = env_vars::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let secret = |name: &str| vars.iter().find(|var| var.name == name).unwrap().secret;
        assert!(secret("MAIL") && secret("DB_PASSWORD") && !secret("DB") && !secret("HOST"));

        // A second one has another password.
        let mut second = shop.install(&id);
        second.name = "More news".into();
        let (second, _) = done(run(&shop.cx, &shop.team.admin, second).await);
        assert_ne!(second.made["DB_PASSWORD"].expose(), env["DB_PASSWORD"]);
    })
    .await;
}

#[tokio::test]
async fn a_change_is_a_new_version_that_people_choose_to_take() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, admin) = (&shop.cx, &shop.team.admin);
        let (id, _) = shop.save(blog()).await;
        let service = done(run(cx, admin, shop.install(&id)).await).0.id;
        shop.goes_live("1").await;
        let (first, before) = shop.last().await;
        let same = error(run(cx, admin, shop.update(&service)).await);
        assert_eq!(same.public_message(), "It already has the newest version.");

        let mut content = blog();
        content.compose = COMPOSE.replace("ghost:6", "ghost:7");
        content.variables[3].value = Some("ghost7".into());
        let change = ChangeTeamTemplate { id: id.clone(), content };
        let plan = preview(cx, admin, change).await.unwrap();
        assert_eq!((&plan.before["version"], &plan.after["version"]), (&json!("1"), &json!("2")));
        assert_eq!(plan.warnings, ["Installed services that can then be updated: 1."]);
        let mut content = blog();
        content.compose = COMPOSE.replace("ghost:6", "ghost:7");
        content.variables[3].value = Some("ghost7".into());
        let change = ChangeTeamTemplate { id: id.clone(), content };
        let (_, event) = done(run(cx, admin, change).await);
        // Nothing happens to what runs, until somebody asks for it.
        assert_eq!(shop.last().await.0.id, first.id);

        done(run(cx, admin, shop.update(&service)).await);
        let (second, after) = shop.last().await;
        assert_ne!(second.id, first.id);
        assert_eq!((&*after["DB"], &after["MAIL"]), ("ghost7", &before["MAIL"]));
        assert_eq!(after["DB_PASSWORD"], before["DB_PASSWORD"]);
        shop.goes_live("2").await;

        // Taking it back is a third version, so that an installed one can follow.
        done(undo(cx, admin, &event).await);
        let found = shop.found(&id).await;
        assert_eq!(found.about.summary.version, 3);
        assert!(found.content.compose.contains("ghost:6"));
        assert!(preview(cx, admin, shop.update(&service)).await.is_ok());

        let (_, event) = done(run(cx, admin, DeleteTeamTemplate { id: id.clone() }).await);
        assert_eq!(error(find(cx.db.read(), &id).await).code(), "not_found");
        let left = settings::Entity::find().filter(settings::Column::Key.contains(&id));
        assert_eq!(left.count(cx.db.read()).await.unwrap(), 0);
        let gone = error(preview(cx, admin, shop.update(&service)).await);
        assert!(gone.public_message().contains("template was deleted"), "{gone}");
        done(undo(cx, admin, &event).await);
        assert_eq!(shop.found(&id).await.about.summary.version, 3);
        done(run(cx, admin, shop.update(&service)).await);
    })
    .await;
}

/// An address that holds a password from now on is hidden from now on.
#[tokio::test]
async fn an_update_hides_what_became_secret() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, admin) = (&shop.cx, &shop.team.admin);
        let (id, _) = shop.save(blog()).await;
        let service = done(run(cx, admin, shop.install(&id)).await).0.id;
        shop.goes_live("1").await;
        let is_secret = async || {
            let row = env_vars::Entity::find().filter(env_vars::Column::Name.eq("DB"));
            row.one(cx.db.read()).await.unwrap().unwrap().secret
        };
        assert!(!is_secret().await);
        for (version, value) in [("2", "mysql://app:${DB_PASSWORD}@db/app"), ("3", "ghost")] {
            let mut content = blog();
            content.variables[3].value = Some(value.into());
            done(run(cx, admin, ChangeTeamTemplate { id: id.clone(), content }).await);
            done(run(cx, admin, shop.update(&service)).await);
            // It never becomes visible again by itself.
            assert!(is_secret().await, "{version}");
            shop.goes_live(version).await;
        }
    })
    .await;
}

/// Whoever presses Update, or says yes to an AI, sees what will run.
#[tokio::test]
async fn the_plan_of_an_update_shows_what_it_brings() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, admin) = (&shop.cx, &shop.team.admin);
        let (id, _) = shop.save(blog()).await;
        let service = done(run(cx, admin, shop.install(&id)).await).0.id;
        shop.goes_live("1").await;
        let mut content = blog();
        content.open_ports = true;
        content.compose = COMPOSE
            .replace("ghost:6", "ghost:${VERSION:-7}")
            .replace("mysql:8", "${DB}:${DB_PASSWORD}");
        done(run(cx, admin, ChangeTeamTemplate { id, content }).await);
        let plan = preview(cx, admin, shop.update(&service)).await.unwrap();
        // A value that is not in the template goes by its name.
        let images = json!({ "web": "ghost:7", "db": "ghost:${DB_PASSWORD}" });
        assert_eq!((&plan.after["images"], &plan.after["open_ports"]), (&images, &json!(true)));
        assert!(plan.warnings.iter().any(|text| text.contains("opens ports")));
    })
    .await;
}

#[tokio::test]
async fn it_stays_in_its_team() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, team) = (&shop.cx, &shop.team);
        let (id, event) = shop.save(blog()).await;
        let other = Team::add(cx, "other").await;
        let (_, environment) = place(cx, &other).await;

        let ids = async |team: &Team| {
            let all = list(cx.db.read(), std::slice::from_ref(&team.id)).await.unwrap();
            all.into_iter().map(|one| one.id).collect::<Vec<_>>()
        };
        assert_eq!((ids(team).await, ids(&other).await), (vec![id.clone()], vec![]));

        let owner = &other.owner;
        let mut install = shop.install(&id);
        install.environment_id = environment.clone();
        let strange = error(run(cx, owner, install).await);
        let mut install = shop.install("otpl_none");
        install.environment_id = environment.clone();
        // An ID that exists somewhere else looks like one that does not exist.
        let missing = error(run(cx, owner, install).await);
        assert_eq!(strange.public_message(), missing.public_message());
        assert_eq!(strange.code(), "not_found");

        let change = ChangeTeamTemplate { id: id.clone(), content: blog() };
        assert_eq!(error(run(cx, owner, change).await).code(), "not_found");
        let delete = DeleteTeamTemplate { id: id.clone() };
        assert_eq!(error(run(cx, owner, delete).await).code(), "not_found");
        assert_eq!(error(undo(cx, owner, &event).await).code(), "not_found");
        let new = CreateTeamTemplate::new(&team.id, blog());
        assert_eq!(error(run(cx, owner, new).await).code(), "not_found");

        // A service whose project went to another team gets nothing more from here.
        let service = done(run(cx, &team.admin, shop.install(&id)).await).0.id;
        shop.goes_live("1").await;
        let mut content = blog();
        content.description = "New".into();
        done(run(cx, &team.admin, ChangeTeamTemplate { id: id.clone(), content }).await);
        let tx = cx.db.begin_write().await.unwrap();
        let project = projects::Entity::find_by_id(&shop.project).one(&*tx).await.unwrap();
        let mut project = project.unwrap().into_active_model();
        project.team_id = Set(other.id.clone());
        project.slug = Set("moved".into());
        project.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(error(run(cx, owner, shop.update(&service)).await).code(), "conflict");
    })
    .await;
}

/// Each of these would be a way around a right that a Compose project made by hand asks for.
#[tokio::test]
async fn it_gives_nobody_more_rights() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let cx = &shop.cx;
        let (id, _) = shop.save(blog()).await;
        let needs = |result: Result<Change>, permission: &str| {
            let error = error(result);
            assert!(
                matches!(&error, Error::Forbidden { permission: it } if it == permission),
                "{permission}: {error}"
            );
        };

        // Someone of one project does not write what the whole team installs, nor read it.
        let all = ["*.read", "services.*", "env_vars.*"];
        let inside = shop.someone(&all, Some(&shop.project)).await;
        let new = || CreateTeamTemplate::new(&shop.team.id, blog());
        needs(preview(cx, &inside, new()).await, "services.update");
        needs(preview(cx, &inside, shop.install(&id)).await, "services.read");
        let member = &shop.team.member;
        needs(preview(cx, member, new()).await, "services.update");
        needs(preview(cx, member, shop.install(&id)).await, "services.create");
        needs(preview(cx, member, DeleteTeamTemplate { id: id.clone() }).await, "services.update");

        // Its values are env vars, also when nobody typed one.
        let mut content = blog();
        content.name = "No questions".into();
        content.variables[1] = TeamTemplateVariable {
            value: Some("a@b.c".into()),
            ..variable("MAIL", ValueFrom::Fixed)
        };
        let (quiet, _) = shop.save(content).await;
        let mut install = shop.install(&quiet);
        install.variables.clear();
        let some = shop.someone(&["*.read", "services.*"], None).await;
        needs(preview(cx, &some, install).await, "env_vars.create");

        // Another version can name other images, which a saved login would then get.
        let service = done(run(cx, &shop.team.admin, shop.install(&id)).await).0.id;
        shop.goes_live("1").await;
        done(run(cx, &shop.team.admin, ChangeTeamTemplate { id, content: blog() }).await);
        needs(preview(cx, &some, shop.update(&service)).await, "env_vars.create");
        let tx = cx.db.begin_write().await.unwrap();
        connections::Entity::insert(connections::ActiveModel {
            id: Set("con_1".into()),
            team_id: Set(shop.team.id.clone()),
            kind: Set(ConnectionKind::Registry),
            provider: Set("docker_hub".into()),
            name: Set("Hub".into()),
            settings_sealed: Set("x".to_owned().into()),
            status: Set("ok".into()),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let row = services::Entity::find_by_id(&service).one(&*tx).await.unwrap().unwrap();
        let mut settings = row.settings.0.clone();
        settings["registries"] = json!(["con_1"]);
        let mut row = row.into_active_model();
        row.settings = Set(Json(settings));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let may = ["services.*", "env_vars.*"];
        let no_logins = shop.someone(&may, None).await;
        needs(preview(cx, &no_logins, shop.update(&service)).await, "connections.read");
        let may = ["services.*", "env_vars.*", "connections.read"];
        let with_logins = shop.someone(&may, None).await;
        preview(cx, &with_logins, shop.update(&service)).await.unwrap();

        // An AI may only ask.
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        let content = TeamTemplateContent { name: "Third".into(), ..blog() };
        let renamed = CreateTeamTemplate::new(&shop.team.id, content);
        assert!(matches!(run(cx, &ai, renamed).await, Ok(Outcome::Waiting { .. })));
        assert_eq!(list(cx.db.read(), std::slice::from_ref(&shop.team.id)).await.unwrap().len(), 2);
    })
    .await;
}

#[test]
fn it_never_holds_a_secret() {
    let with = |change: fn(&mut TeamTemplateContent)| {
        let mut content = blog();
        change(&mut content);
        content
    };
    let all = [
        with(|c| c.compose = COMPOSE.replace("'${DB_PASSWORD}'", "hunter2")),
        with(|c| c.compose = COMPOSE.replace("'${DB_PASSWORD}'", "'${DB_PASSWORD:-hunter2}'")),
        // Only visible after the YAML is read.
        with(|c| {
            c.compose = COMPOSE
                .replace("MYSQL_PASSWORD: '${DB_PASSWORD}'", "\"MYSQL_PASS\\u0057ORD\": 'hunter2'")
        }),
        with(|c| c.compose = format!("# old password: hunter2\n{COMPOSE}")),
        with(|c| drop(c.files.insert("app.ini".into(), "[db]\npassword = hunter2".into()))),
        with(|c| c.description = "Sign in with password: hunter2".into()),
        with(|c| {
            c.variables[2] = TeamTemplateVariable {
                value: Some("hunter2".into()),
                ..variable("DB_PASSWORD", ValueFrom::Fixed)
            }
        }),
        with(|c| {
            c.variables[2] = TeamTemplateVariable {
                value: Some("hunter2".into()),
                ..variable("DB_PASSWORD", ValueFrom::Person)
            }
        }),
        with(|c| c.variables[3].value = Some("mysql://root:hunter2@db/x".into())),
    ];
    for content in all {
        let message = refused(&content);
        assert!(message.contains("must not hold"), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}

#[tokio::test]
async fn a_project_is_saved_without_its_values() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, team) = (&shop.cx, &shop.team);
        let mut stack = Stack::new(COMPOSE);
        for (name, value) in [
            ("HOST", "x"),
            ("MAIL", "boss@example.com"),
            ("DB_PASSWORD", "tr0ub4dor"),
            ("DB", "ghost"),
        ] {
            stack.env.insert(name.into(), value.into());
        }
        let new = CreateCompose::new(&shop.environment, "Blog", stack);
        let project = done(run(cx, &team.admin, new).await).0.id;
        let save = |content: TeamTemplateContent| {
            let mut new = CreateTeamTemplate::new(&team.id, content);
            new.from_service_id = Some(project.clone());
            new
        };
        // No name gives these away, so only the project's own values can.
        for (place, value) in [("tr0ub4dor", "DB_PASSWORD"), ("boss@example.com", "MAIL")] {
            let mut content = blog();
            content.compose = COMPOSE.replace("ghost:6", &format!("ghost:6 # {place}"));
            let message = error(run(cx, &team.admin, save(content)).await).public_message();
            assert!(message.contains(&format!("${{{value}}}")), "{message}");
            assert!(!message.contains(place), "{message}");
        }
        let half = shop.someone(&["*.read", "services.*"], None).await;
        let refused = error(preview(cx, &half, save(blog())).await);
        assert!(refused.public_message().contains("env_vars.update"), "{refused}");
        let mut lost = save(blog());
        lost.from_service_id = Some("svc_none".into());
        assert_eq!(error(preview(cx, &team.admin, lost).await).code(), "not_found");

        let id = done(run(cx, &team.admin, save(blog())).await).0.id;
        let rows = settings::Entity::find().filter(settings::Column::Key.contains(&id));
        let text = format!("{:?}", rows.all(cx.db.read()).await.unwrap());
        assert!(!text.contains("tr0ub4dor") && !text.contains("boss@"), "{text}");
    })
    .await;
}

#[test]
fn a_wrong_template_is_refused_with_a_reason() {
    let with = |change: fn(&mut TeamTemplateContent), words: &str| {
        let mut content = blog();
        change(&mut content);
        let message = refused(&content);
        assert!(message.contains(words), "{message}");
    };
    with(|c| c.compose = "services: {}".into(), "no services");
    with(|c| c.compose = COMPOSE.replace("./nginx.conf", "/etc"), "folders of the server");
    with(|c| c.compose = COMPOSE.replace("image: ghost:6", "build: ."), "ready-made images");
    with(
        |c| c.compose = COMPOSE.replace("    ports", "    privileged: true\n    ports"),
        "privileged",
    );
    with(|c| c.files.extend([("../x".into(), "a".into())]), "../x");
    with(|c| c.compose += &"#".repeat(MOST_BYTES), "512 KB");
    with(|c| c.web = vec![Web::new("nothing", 80)], "nothing");
    with(|c| c.web = vec![Web { host: Some("a.example".into()), ..Web::new("web", 80) }], "domain");
    with(|c| c.variables.push(variable("MAIL", ValueFrom::Person)), "twice");
    with(|c| c.variables[1].name = "not a name".into(), "letters A to Z");
    with(|c| c.variables[0].service = Some("db".into()), "HOST");
    with(|c| c.variables[2].value = Some("${X}".into()), "Podnest makes");
    with(|c| c.memory_mb = Some(1), "between");
    with(|c| c.name = " ".into(), "");
}

#[test]
fn it_says_what_is_missing() {
    let mut content = blog();
    content.variables.remove(1);
    let (_, shown) = content.checked("otpl_1").unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(shown.warnings, ["The file uses these, and nothing says what they get: MAIL."]);
}

#[test]
fn each_page_has_an_address() {
    let mut content = blog();
    content.web = vec![Web::new("web", 2368), Web::new("db", 8080)];
    content.variables.push(TeamTemplateVariable {
        service: Some("db".into()),
        ..variable("SECOND", ValueFrom::Address)
    });
    let definition = content.definition("otpl_1", 1);
    let own = Own {
        slug: "news",
        apps_domain: Some("apps.test"),
        seed: &"seed".into(),
        now_ms: 0,
        given: &[("MAIL".to_owned(), "a@b.c".into())].into(),
        kept: &Values::new(),
    };
    let filled = fill(&definition, &own).unwrap();
    assert_eq!(filled.addresses, ["news.apps.test", "news--db.apps.test"]);
    assert_eq!(filled.stack.env["HOST"].expose(), "news.apps.test");
    assert_eq!(filled.stack.env["SECOND"].expose(), "news--db.apps.test");
    assert_eq!(filled.stack.web.len(), 2);
}

#[tokio::test]
async fn an_own_template_cannot_take_the_servers_own_network() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut content = blog();
        content.compose =
            content.compose.replace("    ports:", "    network_mode: host\n    ports:");
        let new = CreateTeamTemplate::new(&shop.team.id, content);
        let refused = run(&shop.cx, &shop.team.owner, new).await.map(drop).unwrap_err();
        assert!(refused.public_message().contains("network_mode"), "{refused}");
    })
    .await;
}
