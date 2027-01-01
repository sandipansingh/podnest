//! One-click services from the list to a visitor's answer, and updates that break. They need
//! Docker.

mod world;

use std::{
    process::Command,
    time::{Duration, Instant},
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        compose::StopCompose,
        deploys::CancelDeploy,
        teams::limits::{Amounts, CreateLimit},
        templates::{
            ChangeTeamTemplate, ChangeTemplateRegistries, CreateTeamTemplate, Definition,
            DeleteTemplateService, InstallTemplate, RestoreTemplateService, TeamTemplateContent,
            TemplateSettings, UpdateTemplateService, template_id,
        },
    },
};
use podnest_db::{
    entities::{deploys, domains, jobs, services, templates},
    kinds::{DeployState, JobState, ScopeType},
    queue::{Recovered, recover as recover_jobs},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
    values::Json,
};
use serde_json::json;
use tokio::{sync::Mutex, time::sleep};
use world::{
    World, docker,
    registry::{PASSWORD, Registry},
    run, runs,
};

/// Counts its starts in a volume and shows them, as a program that changes its data does.
const WORKS: &str = "echo VERSION >> /data/starts; cp /data/starts /www/index.html";
/// The first page is fine, but the program stops soon after.
const FALLS_OVER: &str = "(sleep 8; kill 1) &";

fn blog(version: &str, script: &str, volumes: &str) -> Definition {
    let script = script.replace("VERSION", version);
    let compose = format!(
        "services:\n  app:\n    image: busybox:1.37\n    init: true\n    environment: [KEY]\n    \
         volumes: [{volumes}]\n    command:\n      - sh\n      - -c\n      - |\n        \
         mkdir -p /www\n        {script}\n        exec httpd -f -p 80 -h /www\n\
         volumes: {{ data: {{}}, more: {{}} }}\n"
    );
    let definition = json!({
        "slug": "blog", "name": "Blog", "version": version,
        "source": { "collection": "dokploy", "path": "p", "commit": "c", "license": "MIT" },
        "variables": [{ "name": "HOST", "make": "domain" }, { "name": "KEY", "make": "password" }],
        "web": [{ "service": "app", "port": 80, "domain": "HOST" }],
        "compose": compose,
    });
    Definition::read(&definition.to_string()).unwrap()
}

struct Blog<'a> {
    world: &'a World,
    id: String,
}

/// Puts this version in the list, in place of the one before.
async fn list(world: &World, template: &Definition) {
    let tx = world.cx.db.begin_write().await.unwrap();
    templates::Entity::delete_many().exec(&*tx).await.unwrap();
    templates::Entity::insert(templates::ActiveModel {
        id: Set(template_id(&template.slug)),
        slug: Set(template.slug.clone()),
        name: Set(template.name.clone()),
        version: Set(template.version.clone()),
        source: Set("https://example.com".into()),
        license: Set("MIT".into()),
        definition: Set(serde_json::to_string(template).unwrap()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

impl<'a> Blog<'a> {
    async fn install(world: &'a World, template: &Definition) -> Self {
        // The first start of `engine` fills the list in one step. Before that, it would replace this
        // one.
        world.finish().await;
        let start = Instant::now();
        while templates::Entity::find().one(world.cx.db.read()).await.unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(60), "the list stays empty");
            sleep(Duration::from_millis(100)).await;
        }
        list(world, template).await;
        let mut action = InstallTemplate::new(&world.cx, "blog", &world.environment, "Blog");
        action.apps_domain = Some("apps.test".into());
        let id = world.act(action).await.id;
        Self { world, id }
    }

    async fn update(&self, template: &Definition) {
        list(self.world, template).await;
        let mut action = UpdateTemplateService::new(&self.world.cx, &self.id);
        action.apps_domain = Some("apps.test".into());
        self.world.act(action).await;
    }

    async fn page(&self) -> String {
        let mut answer = self.world.visit("blog.apps.test", "/").await;
        // Caddy makes the certificate of a new site just after it has the site.
        for _ in 0..50 {
            if !answer.as_ref().is_err_and(|error| error.is_connect()) {
                break;
            }
            sleep(Duration::from_millis(100)).await;
            answer = self.world.visit("blog.apps.test", "/").await;
        }
        let (status, text) = answer.unwrap();
        if status != 200 {
            let trouble = self.world.trouble().await;
            let later = self.world.visit("blog.apps.test", "/").await;
            panic!("{status} {text}, and later {later:?}\n{trouble}");
        }
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    async fn service(&self) -> services::Model {
        let row = services::Entity::find_by_id(&self.id).one(self.world.cx.db.read()).await;
        row.unwrap().unwrap()
    }

    async fn last(&self) -> deploys::Model {
        deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(&self.id))
            .order_by_desc(deploys::Column::Number)
            .one(self.world.cx.db.read())
            .await
            .unwrap()
            .unwrap()
    }

    /// Nothing is left of an update: no mark, no copies.
    async fn is_tidy(&self) {
        let settings = TemplateSettings::of(&self.service().await).unwrap();
        assert_eq!(settings.update, None);
        let volumes = self.docker_volumes();
        assert!(!volumes.contains("before-update"), "{volumes}");
        assert_eq!(runs(&format!("copy-{}", self.id)), None);
    }

    async fn is_over(&self) -> bool {
        TemplateSettings::of(&self.service().await).unwrap().update.is_none()
    }

    fn docker_volumes(&self) -> String {
        let label = format!("label=dev.podnest.environment={}", self.world.environment);
        docker(&["volume", "ls", "-q", "--filter", &label])
    }

    fn key(&self) -> String {
        docker(&["exec", &format!("{}-app", self.id), "sh", "-c", "echo $KEY"])
    }

    /// The versions that have images of their own.
    fn images(&self) -> Vec<String> {
        let name = format!("podnest-app/{}", self.id);
        let tags = docker(&["images", "--format", "{{.Tag}}", &name]);
        tags.lines().map(|tag| tag.trim_end_matches("-app").to_owned()).collect()
    }
}

const DATA: &str = "'data:/data'";

#[test]
fn a_service_is_installed_and_updated() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
        world.finish().await;
        assert_eq!((blog.last().await.state, blog.last().await.reason), (DeployState::Ready, None));
        assert_eq!(blog.page().await, "1");
        let key = blog.key();
        assert_eq!(key.len(), 32);

        blog.update(&self::blog("2", WORKS, DATA)).await;
        world.finish().await;
        assert_eq!(blog.page().await, "1 2");
        assert_eq!(blog.key(), key);
        let service = blog.service().await;
        assert_eq!(service.version.as_deref(), Some("2"));
        assert_eq!(service.live_deploy_id, Some(blog.last().await.id));
        blog.is_tidy().await;
    }));
}

/// A page with two other programs below it, as Rybbit and OpenPanel have them.
#[test]
fn parts_of_a_service_answer_at_one_address() {
    run(async {
        let world = World::new().await;
        let part = |files: &str| {
            format!(
                "{{ image: 'busybox:1.37', init: true, command: [sh, -c, 'mkdir -p /w/api/live; \
                 cd /w; {files}; exec httpd -f -p 80 -h /w'] }}"
            )
        };
        let compose = format!(
            "services:\n  api: {}\n  live: {}\n  front: {}\n",
            part("echo ok > index.html; echo api > users"),
            part("echo live > api/live/now; echo ok > api/live/index.html"),
            part("echo front > index.html; echo front > apis; echo wrong > api/users"),
        );
        let definition = json!({
            "slug": "blog", "name": "Blog", "version": "1",
            "source": { "collection": "dokploy", "path": "p", "commit": "c", "license": "MIT" },
            "variables": [{ "name": "HOST", "make": "domain" }],
            "web": [
                { "service": "api", "port": 80, "domain": "HOST", "path": "/api", "strip": true },
                { "service": "live", "port": 80, "domain": "HOST", "path": "/api/live" },
                { "service": "front", "port": 80, "domain": "HOST" },
            ],
            "compose": compose,
        });
        let template = Definition::read(&definition.to_string()).unwrap();
        let blog = Blog::install(&world, &template).await;
        let tx = world.cx.db.begin_write().await.unwrap();
        let own = domains::ActiveModel {
            id: Set("dom_1".into()),
            service_id: Set(blog.id.clone()),
            host: Set("own.test".into()),
            path: Set("/".into()),
            headers: Set(Json(json!({}))),
            access_rules: Set(Json(json!({}))),
            status: Set("active".into()),
            ..Default::default()
        };
        domains::Entity::insert(own).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        world.finish().await;
        assert_eq!((blog.last().await.state, blog.last().await.reason), (DeployState::Ready, None));
        assert_eq!(blog.page().await, "front");
        for host in ["blog.apps.test", "own.test"] {
            for _ in 0..50 {
                if world.visit(host, "/").await.is_ok() {
                    break;
                }
                sleep(Duration::from_millis(100)).await;
            }
            let pages = [
                ("/", "front"),
                ("/apis", "front"),
                ("/api/users", "api"),
                ("/api/live/now", "live"),
            ];
            for (path, wanted) in pages {
                let (status, text) = world.visit(host, path).await.unwrap();
                assert_eq!((status, text.trim()), (200, wanted), "{host}{path}");
            }
        }
    });
}

#[test]
fn a_broken_update_goes_back_with_its_data() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
        world.finish().await;
        let before = blog.service().await;
        let volumes = blog.docker_volumes();

        // It changes the data, adds a volume, answers, and only then falls over.
        let script = format!("{WORKS}; echo x > /more/x; {FALLS_OVER}");
        blog.update(&self::blog("2", &script, "'data:/data', 'more:/more'")).await;
        world.wants_messages().await;
        world.finish().await;
        assert_eq!(world.told_of_failures().await.len(), 1);
        let failed = blog.last().await;
        assert_eq!(failed.state, DeployState::Failed);
        assert!(failed.reason.is_some());
        // The old version started twice, and nothing of the second version is left.
        assert_eq!(blog.page().await, "1 1");
        assert_eq!(blog.service().await, before);
        assert_eq!(blog.docker_volumes(), volumes);
        blog.is_tidy().await;

        // One that cannot be downloaded does not even stop the old version.
        let mut missing = self::blog("3", WORKS, DATA);
        missing.compose = missing.compose.replace("busybox:1.37", "busybox:no-such-version");
        blog.update(&missing).await;
        world.finish().await;
        assert_eq!(blog.last().await.state, DeployState::Failed);
        assert_eq!(blog.page().await, "1 1");
        blog.is_tidy().await;

        // After that, one that works is installed as usual.
        blog.update(&self::blog("4", WORKS, DATA)).await;
        world.finish().await;
        let last = blog.last().await;
        assert_eq!(last.state, DeployState::Ready, "{:?}", last.reason);
        assert_eq!(blog.page().await, "1 1 4");
        blog.is_tidy().await;
    }));
}

/// The same program, as a team writes it.
fn own(version: &str, script: &str) -> TeamTemplateContent {
    let from_list = blog(version, &format!("{script}; cat /page.txt >> /www/index.html"), DATA);
    let compose = from_list.compose.replace("[KEY]", "[KEY, NAME]");
    let compose = compose.replace("'data:/data'", "'data:/data', './page.txt:/page.txt:ro'");
    serde_json::from_value(json!({
        "name": "Blog", "compose": compose,
        "files": { "page.txt": "${GREETING} at ${HOST}" },
        "variables": [
            { "name": "HOST", "from": "address" },
            { "name": "KEY", "from": "password" },
            { "name": "NAME", "from": "person", "required": true },
            { "name": "GREETING", "from": "fixed", "value": "Hello ${NAME}" },
        ],
        "web": [{ "service": "app", "port": 80 }],
    }))
    .unwrap()
}

#[test]
fn a_team_installs_and_updates_a_template_of_its_own() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.finish().await;
        let content = own("1", WORKS);
        let id = world.act(CreateTeamTemplate::new(&world.team.id, content)).await.id;
        let mut action = InstallTemplate::new(&world.cx, &id, &world.environment, "Blog");
        action.apps_domain = Some("apps.test".into());
        action.variables.insert("NAME".into(), "Ada".into());
        let blog = Blog { world: &world, id: world.act(action).await.id };
        world.finish().await;
        let last = blog.last().await;
        assert_eq!((last.state, last.reason), (DeployState::Ready, None));
        assert_eq!(blog.page().await, "1 Hello Ada at blog.apps.test");
        let key = blog.key();
        assert_eq!(key.len(), 32);

        let update = async |version: &str, script: &str| {
            let content = own(version, script);
            world.act(ChangeTeamTemplate { id: id.clone(), content }).await;
            // Nothing happens to the service until somebody updates it.
            world.finish().await;
            let before = blog.last().await.id;
            let mut action = UpdateTemplateService::new(&world.cx, &blog.id);
            action.apps_domain = Some("apps.test".into());
            world.act(action).await;
            world.finish().await;
            assert_ne!(blog.last().await.id, before);
            blog.is_tidy().await;
            blog.last().await.state
        };
        assert_eq!(update("2", WORKS).await, DeployState::Ready);
        assert_eq!(blog.page().await, "1 2 Hello Ada at blog.apps.test");
        assert_eq!(blog.key(), key);
        assert_eq!(blog.service().await.version.as_deref(), Some("2"));

        // One that breaks goes back, with its data.
        assert_eq!(update("3", &format!("{WORKS}; {FALLS_OVER}")).await, DeployState::Failed);
        assert_eq!(blog.page().await, "1 2 2 Hello Ada at blog.apps.test");
        assert_eq!(blog.service().await.version.as_deref(), Some("2"));
        assert_eq!(blog.key(), key);
    }));
}

/// An image that is only on the server can belong to another team, so everything is downloaded.
/// Versions that failed leave no images.
#[test]
fn an_image_of_somebody_else_is_never_used() {
    run(async {
        let world = World::new().await;
        let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
        world.finish().await;
        let first = blog.last().await.id;
        assert_eq!(blog.images(), std::slice::from_ref(&first));

        let private = format!("private-{}:1", blog.id.to_lowercase().replace('_', "-"));
        docker(&["tag", "busybox:1.37", &private]);
        let mut theirs = self::blog("2", WORKS, DATA);
        theirs.compose = theirs.compose.replace("busybox:1.37", &private);
        blog.update(&theirs).await;
        world.finish().await;
        docker(&["rmi", &private]);
        assert_eq!(blog.last().await.state, DeployState::Failed);
        // It was noticed before the old version stopped.
        assert_eq!(blog.page().await, "1");
        assert_eq!(blog.images(), std::slice::from_ref(&first));

        blog.update(&self::blog("3", &format!("{WORKS}; exit 1"), DATA)).await;
        world.finish().await;
        assert_eq!(blog.last().await.state, DeployState::Failed);
        assert_eq!(blog.images(), [first]);
        blog.is_tidy().await;
    });
}

/// A limit counts for the next change, not for what ran already.
#[test]
fn a_lowered_limit_does_not_stop_the_old_version_from_coming_back() {
    run(async {
        let world = World::new().await;
        let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
        world.finish().await;
        let before = blog.service().await;
        let amounts = Amounts { memory_mb: Some(600), ..Amounts::default() };
        let limit = CreateLimit::new(ScopeType::Environment, &world.environment, amounts);
        world.act(limit).await;

        // The new version needs less, so it is allowed. The old one is over the limit.
        let mut smaller = self::blog("2", &format!("{WORKS}; exit 1"), DATA);
        smaller.compose =
            smaller.compose.replace("    init: true", "    init: true\n    mem_limit: 64m");
        blog.update(&smaller).await;
        world.finish().await;
        assert_eq!(blog.last().await.state, DeployState::Failed);
        assert_eq!(blog.page().await, "1 1");
        assert_eq!(blog.service().await, before);
        blog.is_tidy().await;
    });
}

/// Whoever stopped it does not want an update that breaks to start it.
#[test]
fn a_stopped_service_is_only_started_by_an_update_that_works() {
    run(async {
        let world = World::new().await;
        let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
        world.finish().await;
        let app = format!("{}-app", blog.id);
        world.act(StopCompose { id: blog.id.clone() }).await;
        world.finish().await;
        assert_eq!(runs(&app), None);

        let mut larger = self::blog("2", &format!("{WORKS}; exit 1"), DATA);
        larger.compose = larger.compose.replace("init: true", "init: true\n    mem_limit: 2g");
        blog.update(&larger).await;
        world.finish().await;
        assert_eq!(blog.last().await.state, DeployState::Failed);
        assert_eq!(runs(&app), None);
        blog.is_tidy().await;
        // Only the version that is left counts in the limits.
        let settings = TemplateSettings::of(&blog.service().await).unwrap();
        assert_eq!(settings.total_memory_mb, Some(1024));

        blog.update(&self::blog("3", WORKS, DATA)).await;
        world.finish().await;
        assert_eq!(blog.page().await, "1 3");
        assert_eq!(runs(&app), Some(true));
        blog.is_tidy().await;
    });
}

#[test]
fn an_install_that_does_not_work_can_be_tried_again() {
    run(async {
        let world = World::new().await;
        let mut broken = self::blog("1", WORKS, DATA);
        broken.compose = broken.compose.replace("busybox:1.37", "busybox:no-such-version");
        let blog = Blog::install(&world, &broken).await;
        world.finish().await;
        let failed = blog.last().await;
        assert_eq!(failed.state, DeployState::Failed);
        assert!(failed.reason.unwrap().contains("no-such-version"));
        assert!(blog.images().is_empty());
        assert_eq!(blog.service().await.live_deploy_id, None);
        blog.update(&self::blog("2", WORKS, DATA)).await;
        world.finish().await;
        assert_eq!(blog.page().await, "2");
        assert_eq!(blog.service().await.version.as_deref(), Some("2"));
    });
}

/// Waits until the new version has changed the data, and stops `engine` right there.
async fn crash(world: &World, id: &str) {
    until_changed(world, id).await;
    world.work.kill();
}

async fn until_changed(world: &World, id: &str) {
    let app = format!("{id}-app");
    world.work.look().await.unwrap();
    for _ in 0..600 {
        let found = runs(&app) == Some(true)
            && docker(&["inspect", "-f", "{{.Config.Cmd}}", &app]).contains("echo 2")
            && std::process::Command::new("docker")
                .args(["exec", &app, "grep", "2", "/data/starts"])
                .output()
                .unwrap()
                .status
                .success();
        if found {
            return;
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("the new version never started");
}

/// Finds the job that was interrupted.
async fn recover(world: &World) -> Recovered {
    world.team.clock.advance(Duration::from_secs(31));
    recover_jobs(&world.cx.db, &*world.cx.clock, LOCAL_SERVER).await.unwrap()
}

#[test]
fn an_update_survives_a_crash() {
    run(async {
        let mut world = World::new().await;
        let id = {
            let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
            world.finish().await;
            blog.update(&self::blog("2", WORKS, DATA)).await;
            blog.id
        };
        crash(&world, &id).await;
        let blog = Blog { world: &world, id: id.clone() };
        assert!(TemplateSettings::of(&blog.service().await).unwrap().update.is_some());

        // The job runs once more, on the data from before. The first try left no trace.
        assert_eq!(recover(&world).await.again.len(), 1);
        world.restart_engine();
        world.finish().await;
        let blog = Blog { world: &world, id };
        assert_eq!(blog.page().await, "1 2");
        assert_eq!(blog.service().await.version.as_deref(), Some("2"));
        blog.is_tidy().await;
    });
}

#[test]
fn an_update_nobody_works_on_goes_back() {
    run(async {
        let mut world = World::new().await;
        let id = {
            let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
            world.finish().await;
            blog.update(&self::blog("2", WORKS, DATA)).await;
            blog.id
        };
        crash(&world, &id).await;
        // As if it was interrupted once before.
        let tx = world.cx.db.begin_write().await.unwrap();
        jobs::Entity::update_many()
            .set(jobs::ActiveModel { tries: Set(2), ..Default::default() })
            .filter(jobs::Column::State.eq(JobState::Running))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(recover(&world).await.gave_up.len(), 1);
        world.restart_engine();
        world.work.look().await.unwrap();
        for _ in 0..300 {
            let service = Blog { world: &world, id: id.clone() }.service().await;
            if TemplateSettings::of(&service).unwrap().update.is_none() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        world.finish().await;
        let blog = Blog { world: &world, id };
        assert_eq!(blog.page().await, "1 1");
        assert_eq!(blog.last().await.state, DeployState::Failed);
        assert_eq!(blog.service().await.version.as_deref(), Some("1"));
        blog.is_tidy().await;
    });
}

#[test]
fn a_canceled_update_goes_back() {
    run(async {
        let world = World::new().await;
        let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
        world.finish().await;
        blog.update(&self::blog("2", WORKS, DATA)).await;
        until_changed(&world, &blog.id).await;
        world.act(CancelDeploy { id: blog.last().await.id }).await;
        for _ in 0..600 {
            // The worker hears of it with its next heartbeat.
            if runs(&format!("{}-app", blog.id)) == Some(true) && blog.is_over().await {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(blog.page().await, "1 1");
        assert_eq!(blog.last().await.state, DeployState::Canceled);
        assert_eq!(blog.service().await.version.as_deref(), Some("1"));
        blog.is_tidy().await;
    });
}

/// The bin only knows the volumes themselves, so the copies must not wait until it is emptied.
#[test]
fn a_service_deleted_during_its_update_leaves_no_copies() {
    run(async {
        let mut world = World::new().await;
        let id = {
            let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
            world.finish().await;
            blog.update(&self::blog("2", WORKS, DATA)).await;
            blog.id
        };
        crash(&world, &id).await;
        // That cancels the job, so the next look at what is unfinished takes the update back.
        world.act(DeleteTemplateService { id: id.clone() }).await;
        assert_eq!(recover(&world).await.again.len(), 0);
        world.restart_engine();
        world.work.look().await.unwrap();
        let blog = Blog { world: &world, id: id.clone() };
        for _ in 0..300 {
            if blog.is_over().await {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        blog.is_tidy().await;
        assert_eq!(runs(&format!("{id}-app")), None);

        world.act(RestoreTemplateService { id }).await;
        world.finish().await;
        assert_eq!(blog.page().await, "1 1");
    });
}

#[test]
fn a_service_deleted_while_its_update_runs_comes_back_with_its_data() {
    run(async {
        let world = World::new().await;
        let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
        world.finish().await;
        blog.update(&self::blog("2", WORKS, DATA)).await;
        until_changed(&world, &blog.id).await;
        world.act(DeleteTemplateService { id: blog.id.clone() }).await;
        for _ in 0..600 {
            // The worker hears of it with its next heartbeat.
            if blog.is_over().await && runs(&format!("{}-app", blog.id)).is_none() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(blog.last().await.state, DeployState::Canceled);
        blog.is_tidy().await;
        assert_eq!(runs(&format!("{}-app", blog.id)), None);

        world.act(RestoreTemplateService { id: blog.id.clone() }).await;
        world.finish().await;
        assert_eq!(blog.page().await, "1 1");
        assert_eq!(blog.service().await.version.as_deref(), Some("1"));
    });
}

/// Waits until the copies are being written.
async fn until_copying(world: &World, id: &str) {
    world.work.look().await.unwrap();
    let copy = format!("copy-{id}");
    for _ in 0..1200 {
        if runs(&copy) == Some(true)
            && docker(&["inspect", "-f", "{{.Config.Cmd}}", &copy]).contains("touch")
        {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("nothing was copied");
}

/// Each of these copies fills 4 GB of the disk. Several at once would find no room on GitHub's
/// machines, and the update would rightly be refused.
static MUCH_DATA: Mutex<()> = Mutex::const_new(());

async fn with_much_data(world: &World) -> Blog<'_> {
    let blog = Blog::install(world, &self::blog("1", WORKS, DATA)).await;
    world.finish().await;
    docker(&["exec", &format!("{}-app", blog.id), "truncate", "-s", "4G", "/data/large"]);
    blog.update(&self::blog("2", WORKS, DATA)).await;
    until_copying(world, &blog.id).await;
    blog
}

#[test]
fn a_copy_that_fails_is_removed() {
    run(async {
        let _alone = MUCH_DATA.lock().await;
        let world = World::new().await;
        let blog = with_much_data(&world).await;
        docker(&["kill", &format!("copy-{}", blog.id)]);
        world.finish().await;
        assert_eq!(blog.last().await.state, DeployState::Failed);
        blog.page().await;
        blog.is_tidy().await;
    });
}

/// As Linux does when the memory runs out: only the program inside is ended.
#[test]
fn a_copy_without_enough_memory_says_so() {
    run(async {
        let _alone = MUCH_DATA.lock().await;
        let world = World::new().await;
        let blog = with_much_data(&world).await;
        let end = "until killall -9 cp 2>/dev/null; do :; done";
        // The container ends with it and can take this command along, so its result says nothing.
        let copy = format!("copy-{}", blog.id);
        Command::new("docker").args(["exec", &copy, "sh", "-c", end]).output().unwrap();
        world.finish().await;
        let last = blog.last().await;
        assert_eq!(last.state, DeployState::Failed);
        let reason = last.reason.unwrap();
        assert!(reason.contains("may be short of memory"), "{reason}");
        blog.is_tidy().await;
    });
}

#[test]
fn an_update_canceled_while_it_copies_leaves_nothing() {
    run(async {
        let _alone = MUCH_DATA.lock().await;
        let world = World::new().await;
        let blog = with_much_data(&world).await;
        // So that it still copies when the worker hears of it.
        docker(&["pause", &format!("copy-{}", blog.id)]);
        world.act(CancelDeploy { id: blog.last().await.id }).await;
        world.finish().await;
        assert_eq!(blog.last().await.state, DeployState::Canceled);
        // The worker hears of it with its next heartbeat.
        for _ in 0..600 {
            if world.visit("blog.apps.test", "/").await.is_ok_and(|(status, _)| status == 200)
                && blog.is_over().await
            {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        blog.page().await;
        // Whatever still has to be removed.
        sleep(Duration::from_secs(3)).await;
        blog.is_tidy().await;
    });
}

#[test]
fn repair_leaves_a_half_done_update_alone() {
    run(async {
        let mut world = World::new().await;
        let id = {
            let blog = Blog::install(&world, &self::blog("1", WORKS, DATA)).await;
            world.finish().await;
            blog.update(&self::blog("2", WORKS, DATA)).await;
            blog.id
        };
        crash(&world, &id).await;
        world.restart_engine();
        let settings =
            TemplateSettings::of(&Blog { world: &world, id: id.clone() }.service().await);
        assert!(settings.unwrap().update.is_some());
        podnest_engine::compose::repair(&world.engine).await.unwrap();
        let app = format!("{id}-app");
        let runs_old = runs(&app) == Some(true)
            && docker(&["inspect", "-f", "{{.Config.Cmd}}", &app]).contains("echo 1");
        assert!(!runs_old, "the old version runs on the data of the new one");
    });
}

#[test]
fn a_crash_while_it_copies_starts_the_copy_again() {
    run(async {
        let _alone = MUCH_DATA.lock().await;
        let mut world = World::new().await;
        let id = with_much_data(&world).await.id;
        world.work.kill();
        let blog = Blog { world: &world, id: id.clone() };
        let mark = TemplateSettings::of(&blog.service().await).unwrap().update.unwrap();
        assert!(!mark.copied);
        assert_eq!(recover(&world).await.again.len(), 1);
        world.restart_engine();
        world.finish().await;
        let blog = Blog { world: &world, id };
        let last = blog.last().await;
        assert_eq!((last.state, last.reason), (DeployState::Ready, None));
        assert_eq!(blog.page().await, "1 2");
        blog.is_tidy().await;
    });
}

#[test]
fn a_private_image_gets_the_login_that_was_chosen() {
    run(async {
        let world = World::new().await;
        let registry = Registry::private().await;
        let first = registry.publish("acme/blog:1", "one");
        let second = registry.publish("acme/blog:2", "two");
        let blog = |version: &str, image: &str| {
            let mut blog = self::blog(version, WORKS, DATA);
            let own = format!("services:\n  own:\n    image: {image}\n");
            blog.compose = blog.compose.replace("services:\n", &own);
            blog
        };
        let other = world.connect("registry.example.com", PASSWORD).await;
        let right = world.connect(&registry.address, PASSWORD).await;
        let installed = Blog::install(&world, &blog("1", &first)).await;
        let choose = async |registries: Vec<String>| {
            let id = installed.id.clone();
            world.act(ChangeTemplateRegistries { id, registries }).await;
        };
        let again = async |version: &Definition| {
            installed.update(version).await;
            world.finish().await;
            installed.last().await
        };
        world.finish().await;
        // Neither without a login, nor with one that is for another registry.
        assert!(installed.last().await.reason.unwrap().contains(&first));
        choose(vec![other.clone()]).await;
        assert!(again(&blog("1", &first)).await.reason.unwrap().contains(&first));

        choose(vec![other, right]).await;
        let deploy = again(&blog("1", &first)).await;
        assert_eq!((deploy.state, deploy.reason), (DeployState::Ready, None));
        let deploy = again(&blog("2", &second)).await;
        assert_eq!((deploy.state, deploy.reason), (DeployState::Ready, None));
        assert!(!world.log(&deploy.id).await.join("\n").contains(PASSWORD));

        // A registry that was taken away is not used any more, and the old version stays.
        choose(vec![]).await;
        let failed = again(&blog("3", &first)).await;
        assert!(failed.reason.unwrap().contains(&first));
        assert_eq!(installed.service().await.live_deploy_id, Some(deploy.id));
    });
}

/// The old version is needed again, but its image is gone and nobody may download it.
#[test]
fn going_back_without_the_login_keeps_the_data() {
    run(async {
        let world = World::new().await;
        let registry = Registry::private().await;
        let image = registry.publish("acme/blog:1", "one");
        let with_own = |mut blog: Definition| {
            let own = format!("services:\n  own:\n    image: {image}\n");
            blog.compose = blog.compose.replace("services:\n", &own);
            blog
        };
        let right = world.connect(&registry.address, PASSWORD).await;
        let blog = Blog::install(&world, &with_own(self::blog("1", WORKS, DATA))).await;
        world.finish().await;
        let choose = async |registries: Vec<String>| {
            let id = blog.id.clone();
            world.act(ChangeTemplateRegistries { id, registries }).await;
        };
        choose(vec![right.clone()]).await;
        blog.update(&with_own(self::blog("1", WORKS, DATA))).await;
        world.finish().await;
        let old = blog.last().await;
        assert_eq!((old.state, blog.page().await), (DeployState::Ready, "1".to_owned()));

        choose(vec![]).await;
        let own = format!("{}-own", blog.id);
        docker(&["rm", "-f", &own]);
        docker(&["rmi", "-f", &format!("podnest-app/{}:{}-own", blog.id, old.id)]);
        blog.update(&self::blog("2", FALLS_OVER, DATA)).await;
        world.finish().await;
        let failed = blog.last().await;
        assert_eq!(failed.state, DeployState::Failed);
        assert_eq!(blog.service().await.live_deploy_id, Some(old.id));
        assert_eq!(runs(&own), None);

        // With the login again, repair starts it with the data it had.
        choose(vec![right]).await;
        podnest_engine::compose::repair(&world.engine).await.unwrap();
        assert!(runs(&own).is_some());
        assert_eq!(blog.page().await, "1 1");
        blog.is_tidy().await;
    });
}
