use std::collections::BTreeMap;

use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::{self, *},
    kinds::{ConnectionKind, DeployState, ServiceKind},
    sea_orm::EntityTrait,
    testing::both,
};
use serde_json::{Value, json};

use super::*;
use crate::{
    Actor, ActorKind, Outcome,
    areas::{
        connections::{CreateConnection, DeleteConnection},
        crons::{ChangeCron, CreateCron, CronSpec},
        deploys::{CreateDeploy, open_env},
        domains::CreateDomain,
        projects::CreateProject,
        teams::limits::{Amounts, CreateLimit},
    },
    preview, run,
    testing::Team,
    undo,
};

const FILE: &str = "services:\n  web:\n    image: shop:1\n    ports: ['8080:3000']\n    environment: { KEY: '${KEY}', LATER: '${LATER:?}' }\n";

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await);
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap().id;
        Self { cx, team, environment }
    }

    fn create(&self, stack: Stack) -> CreateCompose {
        CreateCompose::new(&self.environment, "Shop", stack)
    }

    async fn made(&self) -> String {
        let mut stack = Stack::new(FILE);
        stack.env.insert("KEY".into(), "hunter2".into());
        stack.files.insert("files/app.conf".into(), "token=sesame".into());
        done(run(&self.cx, &self.team.admin, self.create(stack)).await).0
    }

    async fn service(&self, id: &str) -> services::Model {
        services::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn stack(&self, id: &str) -> Content {
        let service = self.service(id).await;
        StackSettings::read(&service.settings.0).unwrap().open(&self.cx, id).unwrap()
    }
}

fn done(outcome: Result<Outcome<Ref>>) -> (String, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value.id, audit_event_id),
        outcome => panic!("{outcome:?}"),
    }
}

#[tokio::test]
async fn a_project_is_made_and_its_secrets_are_sealed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.made().await;
        let service = shop.service(&id).await;
        assert_eq!((service.kind, &*service.slug), (ServiceKind::Compose, "shop"));
        let stack = shop.stack(&id).await;
        assert_eq!(stack.compose.expose(), FILE);
        assert_eq!(stack.files["files/app.conf"].expose(), "token=sesame");
        let vars = env_vars::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert_eq!((vars.len(), &*vars[0].name, vars[0].secret), (1, "KEY", true));

        // Nothing readable is left anywhere, the history included.
        let events = audit_events::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let text = format!("{:?} {events:?} {vars:?}", service.settings);
        for secret in ["hunter2", "sesame", "shop:1"] {
            assert!(!text.contains(secret) || secret == "shop:1", "{secret}");
        }

        // A deploy keeps what it was made with.
        let deploy = done(run(&shop.cx, &shop.team.member, CreateDeploy::new(&id, None)).await).0;
        let row = deploys::Entity::find_by_id(&deploy).one(shop.cx.db.read()).await.unwrap();
        let row = row.unwrap();
        assert_eq!(row.settings, service.settings);
        assert_eq!(open_env(&shop.cx, &row).unwrap()["KEY"].value.expose(), "hunter2");
    })
    .await;
}

#[tokio::test]
async fn a_wrong_file_makes_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let web = |service: &str| Web::new(service, 3000);
        let mut wrong = vec![Stack::new("services: { web: { image: x, privileged: true } }")];
        wrong.push(Stack { web: vec![web("other")], ..Stack::new(FILE) });
        wrong.push(Stack { web: vec![Web { port: 0, ..web("web") }], ..Stack::new(FILE) });
        wrong.push(Stack { web: vec![Web { path: "x".into(), ..web("web") }], ..Stack::new(FILE) });
        wrong.push(Stack { memory_mb: 1, ..Stack::new(FILE) });
        let mut outside = Stack::new(FILE);
        outside.files.insert("../x".into(), "".into());
        wrong.push(outside);
        for stack in wrong {
            let text = format!("{stack:?}");
            let error = run(&shop.cx, &shop.team.owner, shop.create(stack)).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{text}");
        }
        assert!(services::Entity::find().one(shop.cx.db.read()).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn a_look_first_names_the_variables_without_a_value() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let stack = Stack::new(
            "services: { db: { image: 'mariadb:11', environment: ['A=${DB_PASSWORD}'] } }",
        );
        let owner = &shop.team.owner;
        let told = async |stack: &Stack| {
            let plan = preview(&shop.cx, owner, shop.create(stack.clone())).await.unwrap();
            plan.warnings.iter().any(|text| text.contains("DB_PASSWORD"))
        };
        assert!(told(&stack).await);
        let with = Stack { env: [("DB_PASSWORD".to_owned(), "a".into())].into(), ..stack.clone() };
        assert!(!told(&with).await);
        let files = [(".env".to_owned(), "DB_PASSWORD=a".into())].into();
        assert!(!told(&Stack { files, ..stack.clone() }).await);
        // Also if the file cannot be read yet without another one.
        let text = "services: { db: { image: '${IMAGE}', environment: ['A=${DB_PASSWORD}'] } }";
        assert!(told(&Stack::new(text)).await);
        // One from around the project is as good.
        let var = CreateEnvVar::new(ScopeType::Team, &shop.team.id, "DB_PASSWORD", "a".into());
        done(run(&shop.cx, owner, var).await);
        assert!(!told(&stack).await);
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_the_install_may_use_folders_of_the_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let text = "services: { web: { image: x, volumes: ['/mnt/films:/films'] } }";
        let folders = |all: &[&str]| all.iter().map(|one| one.to_string()).collect::<Vec<_>>();
        let stack = |all: &[&str]| Stack { server_folders: folders(all), ..Stack::new(text) };
        let admin = &shop.team.admin;
        let refused = run(&shop.cx, &shop.team.owner, shop.create(stack(&[]))).await;
        assert_eq!(refused.unwrap_err().code(), "invalid");
        // The yes is for exactly these folders.
        for other in [&["/mnt"], &["/mnt/films:ro"], &["mnt/films"], &["/mnt/../mnt/films"]] {
            let refused = run(&shop.cx, &shop.team.owner, shop.create(stack(other))).await;
            assert_eq!(refused.unwrap_err().code(), "invalid", "{other:?}");
        }
        let refused = run(&shop.cx, admin, shop.create(stack(&["/mnt/films"]))).await;
        assert!(
            matches!(refused, Err(Error::Forbidden { permission }) if permission == "servers.mount")
        );
        // The Owner of another team does not own the server.
        let other = Team::add(&shop.cx, "other").await;
        let project = done(run(&shop.cx, &other.owner, CreateProject::new(&other.id, "X")).await).0;
        let all = environments::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let environment = all.into_iter().find(|one| one.project_id == project).unwrap().id;
        let create = CreateCompose::new(environment, "X", stack(&["/mnt/films"]));
        assert!(run(&shop.cx, &other.owner, create).await.is_err());

        let create = || shop.create(stack(&["/mnt/films"]));
        let plan = preview(&shop.cx, &shop.team.owner, create()).await.unwrap();
        assert_eq!(plan.after["server_folders"], json!(["/mnt/films"]));
        assert!(plan.warnings.iter().any(|text| text.contains("/mnt/films")), "{plan:?}");
        let create = create();
        let id = done(run(&shop.cx, &shop.team.owner, create).await).0;
        // Nobody else may then change what runs with these folders.
        let mut change = ChangeCompose::new(&id);
        change.compose = Some(text.replace("image: x", "image: evil").into());
        assert_eq!(run(&shop.cx, admin, change).await.unwrap_err().code(), "forbidden");
        let mut change = ChangeCompose::new(&id);
        change.name = Some("Films".into());
        done(run(&shop.cx, admin, change).await);
        // A new folder in the file needs a new yes, also from the owner.
        let mut change = ChangeCompose::new(&id);
        change.compose = Some(text.replace("/mnt/films", "/mnt/more").into());
        let refused = run(&shop.cx, &shop.team.owner, change).await.unwrap_err();
        assert!(refused.public_message().contains("/mnt/more"), "{refused}");
        // Giving the folders up is fine. Undo would bring them back, so it needs the permission.
        let mut change = ChangeCompose::new(&id);
        change.compose = Some(FILE.into());
        change.server_folders = Some(Vec::new());
        let event = done(run(&shop.cx, admin, change).await).1;
        assert_eq!(undo(&shop.cx, admin, &event).await.unwrap_err().code(), "forbidden");
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert!(shop.stack(&id).await.compose.expose().contains("/mnt/films"));
    })
    .await;
}

#[tokio::test]
async fn a_change_can_be_undone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.made().await;
        let before = shop.service(&id).await;
        let mut change = ChangeCompose::new(&id);
        change.compose = Some(FILE.replace("shop:1", "shop:2").into());
        change.web = Some(vec![Web::new("web", 3000)]);
        let event = done(run(&shop.cx, &shop.team.admin, change).await).1;
        let content = shop.stack(&id).await;
        assert!(content.compose.expose().contains("shop:2"));
        // What was not named stays.
        assert_eq!(content.files["files/app.conf"].expose(), "token=sesame");
        undo(&shop.cx, &shop.team.admin, &event).await.unwrap();
        assert_eq!(shop.service(&id).await.settings, before.settings);

        let delete = DeleteCompose { id: id.clone() };
        let event = done(run(&shop.cx, &shop.team.admin, delete).await).1;
        assert!(shop.service(&id).await.deleted_at.is_some());
        undo(&shop.cx, &shop.team.admin, &event).await.unwrap();
        assert!(shop.service(&id).await.deleted_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn an_ai_and_a_member_cannot_choose_what_runs() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let member = run(&shop.cx, &shop.team.member, shop.create(Stack::new(FILE))).await;
        assert_eq!(member.unwrap_err().code(), "forbidden");
        let id = shop.made().await;
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        let mut change = ChangeCompose::new(&id);
        change.compose = Some(FILE.replace("shop:1", "evil:1").into());
        let Outcome::Waiting { change, .. } = run(&shop.cx, &ai, change).await.unwrap() else {
            panic!("it did not ask")
        };
        // The person who approves sees which images would run.
        assert_eq!(change.after["images"], json!({ "web": "evil:1" }), "{change:?}");
    })
    .await;
}

#[tokio::test]
async fn a_version_is_saved_for_a_ready_made_service() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.made().await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let mut stack = Stack::new(FILE);
        stack.env.insert("KEY".into(), "two".into());
        let first = save_version(&shop.cx, &tx, &id, &stack).await.unwrap();
        let second = save_version(&shop.cx, &tx, &id, &stack).await.unwrap();
        let bad = Stack::new("services: { web: { image: x, pid: host } }");
        assert_eq!(save_version(&shop.cx, &tx, &id, &bad).await.unwrap_err().code(), "invalid");
        tx.commit().await.unwrap();
        let db = shop.cx.db.read();
        let find = async |id: &str| deploys::Entity::find_by_id(id).one(db).await.unwrap().unwrap();
        let (first, second) = (find(&first).await, find(&second).await);
        assert_eq!((first.number, second.number), (1, 2));
        assert_eq!(first.state, DeployState::Canceled, "it has not run yet");
        assert_eq!(open_env(&shop.cx, &second).unwrap()["KEY"].value.expose(), "two");
        assert!(jobs::Entity::find().one(db).await.unwrap().is_none());
    })
    .await;
}

#[test]
fn every_page_has_its_own_address() {
    let all = |own: &str, webs: &[(&str, u16)]| {
        let webs: Vec<_> = webs.iter().map(|(service, port)| Web::new(*service, *port)).collect();
        let short = |name: Option<String>| {
            name.map(|name| name.strip_suffix(".apps.test").unwrap().to_owned())
        };
        page_addresses(own, "apps.test", &webs).into_iter().map(short).collect::<Vec<_>>()
    };
    let named = |names: &[&str]| names.iter().map(|n| Some((*n).to_owned())).collect::<Vec<_>>();
    // No slug has two dashes, so no other service can have these addresses.
    assert_eq!(all("shop", &[("app", 80), ("API_v2", 80)]), named(&["shop", "shop--api-v2"]));
    // A service with two pages, and two names that look the same in an address.
    assert_eq!(
        all("shop", &[("web", 80), ("minio", 9000), ("minio", 9001), ("my_api", 1), ("my-api", 2)]),
        named(&["shop", "shop--minio", "shop--minio-9001", "shop--my-api", "shop--my-api-2"])
    );
    // A clash takes no address from a page that has it already.
    assert_eq!(
        all("shop", &[("web", 80), ("a", 1), ("a", 2), ("a-2", 3)]),
        named(&["shop", "shop--a", "shop--a-2-2", "shop--a-2"])
    );
    // The same page for two domains is still one page.
    assert_eq!(
        all("shop", &[("web", 80), ("a", 1), ("a", 1)]),
        named(&["shop", "shop--a", "shop--a"])
    );
    // Names with dashes in the third and fourth place are kept for other alphabets.
    assert_eq!(all("ab", &[("web", 80), ("api", 80)])[1], None);
    assert_eq!(all(&"a".repeat(52), &[("web", 80), ("a-long-name", 80)])[1], None);
    assert_eq!(all("shop", &[]), []);
}

#[tokio::test]
async fn the_domain_of_a_page_is_saved_like_any_other() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let with = |host: &str| vec![Web { host: Some(host.into()), ..Web::new("web", 3000) }];
        let saved = async |id: &str| {
            let settings = shop.service(id).await.settings.0;
            StackSettings::read(&settings).unwrap().web[0].host.clone().unwrap()
        };
        let mut stack = Stack::new(FILE);
        stack.web = with(" API.shop.com. ");
        let id = done(run(&shop.cx, &shop.team.admin, shop.create(stack)).await).0;
        assert_eq!(saved(&id).await, "api.shop.com");

        let change = |host: &str| {
            let mut change = ChangeCompose::new(&id);
            change.web = Some(with(host));
            change
        };
        // Nobody added it yet, or it has a typing error.
        let said = preview(&shop.cx, &shop.team.admin, change("WWW.shop.com")).await.unwrap();
        let warnings = said.warnings.join(" ");
        assert!(warnings.contains("www.shop.com"), "{warnings}");
        let domain = CreateDomain::new(&id, "www.shop.com");
        done(run(&shop.cx, &shop.team.admin, domain).await);
        let said = preview(&shop.cx, &shop.team.admin, change("WWW.shop.com")).await.unwrap();
        assert_eq!(said.warnings, [""; 0]);
        done(run(&shop.cx, &shop.team.admin, change("WWW.shop.com")).await);
        assert_eq!(saved(&id).await, "www.shop.com");

        for wrong in ["shop", "https://shop.com", "b\u{fc}cher.de"] {
            let error = preview(&shop.cx, &shop.team.admin, change(wrong)).await.map(drop);
            assert_eq!(error.unwrap_err().code(), "invalid", "{wrong}");
        }
    })
    .await;
}

#[test]
fn a_stack_does_not_print_its_secrets() {
    let mut stack = Stack::new("password: hunter2");
    stack.env.insert("KEY".into(), Secret::from("hunter2"));
    let saved: Value = serde_json::to_value(&stack).unwrap();
    assert!(!format!("{stack:?}").contains("hunter2"));
    // Saved arguments of an action are sealed, so they hold the values.
    assert_eq!(serde_json::from_value::<Stack>(saved).unwrap(), stack);
}

#[tokio::test]
async fn a_project_is_stopped_started_and_restarted() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.made().await;
        let state = async || StackSettings::read(&shop.service(&id).await.settings.0).unwrap();
        let (cx, team) = (&shop.cx, &shop.team);
        assert!(run(cx, &team.owner, StartCompose { id: id.clone() }).await.is_err());
        let (_, event) = done(run(cx, &team.owner, StopCompose { id: id.clone() }).await);
        assert!(state().await.stopped);
        assert!(run(cx, &team.owner, StopCompose { id: id.clone() }).await.is_err());
        assert!(run(cx, &team.owner, RestartCompose::new(&id)).await.is_err());

        // Taking back an older change does not start it.
        let mut change = ChangeCompose::new(&id);
        change.memory_mb = Some(300);
        let (_, changed) = done(run(cx, &team.owner, change).await);
        done(run(cx, &team.owner, StartCompose { id: id.clone() }).await);
        undo(cx, &team.owner, &changed).await.unwrap();
        assert!(!state().await.stopped);
        assert_eq!(shop.stack(&id).await.compose.expose(), FILE);
        assert!(undo(cx, &team.owner, &event).await.is_err());

        // A member may restart, but not stop.
        done(run(cx, &team.member, RestartCompose::new(&id)).await);
        assert!(state().await.restarted_at.is_some());
        // Nothing runs yet, so there is no service to restart alone.
        let part = Some("web".to_owned());
        let alone = RestartCompose { id: id.clone(), part };
        let error = run(cx, &team.member, alone).await.unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert!(run(cx, &team.member, StopCompose { id: id.clone() }).await.is_err());
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let asked = run(cx, &ai, StopCompose { id: id.clone() }).await.unwrap();
        assert!(!matches!(asked, Outcome::Done { .. }));
    })
    .await;
}

#[tokio::test]
async fn a_stranger_cannot_tell_that_a_service_exists() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let project = shop.made().await;
        let app = shop.made().await;
        let mut row = shop.service(&app).await.into_active_model();
        row.kind = Set(ServiceKind::App);
        let tx = shop.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let stranger = Team::add(&shop.cx, "other").await.owner;
        for id in [project, app, "svc_none".into()] {
            let mut change = ChangeCompose::new(&id);
            change.name = Some("Mine".into());
            let changed = run(&shop.cx, &stranger, change).await.unwrap_err();
            let deleted = run(&shop.cx, &stranger, DeleteCompose { id }).await.unwrap_err();
            for error in [changed, deleted] {
                assert_eq!(error.public_message(), "This service was not found.");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_limit_from_a_variable_counts_as_what_it_will_be() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, team) = (&shop.cx, &shop.team);
        let counts = async |id: &str| {
            let now = StackSettings::read(&shop.service(id).await.settings.0).unwrap();
            now.total_memory_mb
        };
        let file = |more: &str| {
            format!("services: {{ a: {{ image: x, mem_limit: '${{SIZE:-2g}}'{more} }} }}")
        };
        let change = async |id: &str, text: String| {
            let mut change = ChangeCompose::new(id);
            change.compose = Some(text.into());
            done(run(cx, &team.admin, change).await);
        };
        let id = done(run(cx, &team.admin, shop.create(Stack::new(file("")))).await).0;
        assert_eq!(counts(&id).await, Some(2048));
        // Another value that is still missing changes nothing about it.
        change(&id, file(", command: '${WORD:?}', cpus: '${CPUS}'")).await;
        assert_eq!(counts(&id).await, Some(2048));

        // The value of the project wins, and a near one over one of the team.
        for (scope, scope_id, size) in
            [(ScopeType::Team, &team.id, "5g"), (ScopeType::Service, &id, "3g")]
        {
            let var = CreateEnvVar::new(scope, scope_id, "SIZE", size.into());
            done(run(cx, &team.admin, var).await);
            change(&id, file("")).await;
            let size: u64 = size[..1].parse().unwrap();
            assert_eq!(counts(&id).await, Some(size * 1024));
        }

        // So does one that is there from the start, also in the file beside it.
        let mut stack = Stack::new(file(""));
        stack.files.insert(".env".into(), "SIZE=4g".into());
        let id = done(run(cx, &team.admin, shop.create(stack.clone())).await).0;
        assert_eq!(counts(&id).await, Some(4096));
        stack.env.insert("SIZE".into(), "6g".into());
        let id = done(run(cx, &team.admin, shop.create(stack)).await).0;
        assert_eq!(counts(&id).await, Some(6144));
    })
    .await;
}

#[tokio::test]
async fn a_project_counts_in_the_limits_with_its_whole_file() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, team) = (&shop.cx, &shop.team);
        let state =
            async |id: &str| StackSettings::read(&shop.service(id).await.settings.0).unwrap();
        let file =
            "services:\n  a: { image: x, mem_limit: 2g, cpus: 0.5 }\n  b: { image: x, cpus: 1 }\n";
        let id = done(run(cx, &team.admin, shop.create(Stack::new(file))).await).0;
        let now = state(&id).await;
        assert_eq!((now.total_memory_mb, now.total_cpu_milli), (Some(2048 + 1024), Some(1500)));
        // One without a processor limit may take everything.
        let mut change = ChangeCompose::new(&id);
        change.compose = Some(file.replace(", cpus: 1 ", " ").into());
        change.memory_mb = Some(100);
        done(run(cx, &team.admin, change).await);
        let now = state(&id).await;
        assert_eq!((now.total_memory_mb, now.total_cpu_milli), (Some(2048 + 100), None));

        let scope = (ScopeType::Environment, shop.environment.clone());
        let amounts =
            Amounts { services_max: Some(1), memory_mb: Some(4000), ..Amounts::default() };
        done(run(cx, &team.owner, CreateLimit::new(scope.0, scope.1, amounts)).await);
        let refused = run(cx, &team.admin, shop.create(Stack::new(file))).await.unwrap_err();
        assert!(refused.public_message().contains("1 services"), "{refused}");
        let mut change = ChangeCompose::new(&id);
        change.memory_mb = Some(5000);
        assert_eq!(run(cx, &team.admin, change).await.unwrap_err().code(), "conflict");

        // One in the bin does not count, and cannot come back into a full environment.
        done(run(cx, &team.admin, DeleteCompose { id: id.clone() }).await);
        let other = done(run(cx, &team.admin, shop.create(Stack::new(file))).await).0;
        let back = || run(cx, &team.admin, RestoreCompose { id: id.clone() });
        assert_eq!(back().await.unwrap_err().code(), "conflict");
        done(run(cx, &team.admin, DeleteCompose { id: other }).await);
        done(back().await);
    })
    .await;
}

#[test]
fn a_folder_inside_one_that_may_be_written_is_refused() {
    let check = |folders: &[&str]| {
        let server_folders = folders.iter().map(|one| one.to_string()).collect();
        StackSettings { server_folders, ..Default::default() }.check()
    };
    for wrong in [&["/mnt/a", "/mnt/a/b"], &["/mnt/a/b:ro", "/mnt//a/"], &["/mnt", "/mnt/a/b"]] {
        assert_eq!(check(wrong).unwrap_err().code(), "invalid", "{wrong:?}");
    }
    for fine in [&["/mnt/a:ro", "/mnt/a/b"], &["/mnt/a", "/mnt/ab"], &["/mnt/a", "/mnt/a:ro"]] {
        check(fine).unwrap();
    }
}

#[test]
fn the_larger_of_two_versions_counts() {
    let of = |total_memory_mb, total_cpu_milli| StackSettings {
        total_memory_mb,
        total_cpu_milli,
        ..Default::default()
    };
    let both = |mut new: StackSettings, live: StackSettings| {
        new.count_at_least(&live);
        (new.total_memory_mb, new.total_cpu_milli)
    };
    assert_eq!(both(of(Some(1), Some(5)), of(Some(9), Some(2))), (Some(9), Some(5)));
    // No processor limit is more than any limit.
    assert_eq!(both(of(Some(1), None), of(Some(9), Some(2))), (Some(9), None));
    assert_eq!(both(of(Some(1), Some(5)), of(Some(9), None)), (Some(9), None));
    // Nothing is known of a new file from Git.
    assert_eq!(both(of(None, None), of(Some(9), Some(2))), (Some(9), Some(2)));
    assert_eq!(both(of(Some(1), Some(5)), of(None, None)), (Some(1), Some(5)));

    let is_more = |new: StackSettings, old| new.is_more_than(&old);
    assert!(!is_more(of(Some(9), Some(2)), of(Some(9), Some(2))));
    assert!(!is_more(of(Some(1), Some(5)), of(Some(9), None)));
    assert!(!is_more(of(Some(9), None), of(Some(9), None)));
    assert!(is_more(of(Some(10), Some(2)), of(Some(9), Some(2))));
    assert!(is_more(of(Some(1), Some(5)), of(Some(9), Some(2))));
    assert!(is_more(of(Some(1), None), of(Some(9), Some(2))));
    assert!(is_more(of(Some(1), None), of(None, None)));
}

/// Whoever takes code through a connection can read that code.
#[tokio::test]
async fn a_git_connection_needs_the_right_to_use_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut source = SourceSpec::of(SourceKind::Github);
        source.connection_id = Some("con_1".into());
        source.repo = Some("shop/secret".into());
        let names = |needs: Vec<(String, Target)>| {
            needs.into_iter().map(|(name, _)| name).collect::<Vec<_>>()
        };
        let mut stack = Stack::new("");
        stack.server_folders = vec!["/mnt/films".into()];
        let create = CreateCompose { source: Some(source.clone()), ..shop.create(stack) };
        let mut change = ChangeCompose::new(shop.made().await);
        change.source = Some(source);
        let tx = shop.cx.db.begin_write().await.unwrap();
        assert_eq!(names(create.needs(&tx).await.unwrap()), ["connections.read", "servers.mount"]);
        assert_eq!(names(change.needs(&tx).await.unwrap()), ["connections.read"]);
    })
    .await;
}

/// A job that an Admin saved before the owner of the install allowed a folder must not use it.
#[tokio::test]
async fn new_folders_of_the_server_switch_the_scheduled_jobs_off() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.made().await;
        let job = |name: &str, enabled| {
            let part = Some("web".to_owned());
            let spec = CronSpec { part, enabled, ..CronSpec::new(name, "0 * * * *", "true") };
            CreateCron::new(&id, spec)
        };
        let on = done(run(&shop.cx, &shop.team.admin, job("Tidy", true)).await).0;
        let off = done(run(&shop.cx, &shop.team.admin, job("Old", false)).await).0;
        let is_on = async |id: &str| {
            let row = entities::crons::Entity::find_by_id(id)
                .one(shop.cx.db.read())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.enabled, row.next_at.is_some());
            row.enabled
        };
        let change = |folders: &[&str]| {
            let mut change = ChangeCompose::new(&id);
            change.server_folders = Some(folders.iter().map(|one| one.to_string()).collect());
            change
        };
        let owner = &shop.team.owner;
        let plan = preview(&shop.cx, owner, change(&["/mnt/films"])).await.unwrap();
        let told = plan.warnings.iter().find(|text| text.contains("Tidy")).expect("a warning");
        assert!(!told.contains("Old"), "{told}");
        let event = done(run(&shop.cx, owner, change(&["/mnt/films"])).await).1;
        assert!(!is_on(&on).await && !is_on(&off).await);
        // Without a folder there is nothing to protect any more.
        // But what runs now may still have it, so the jobs come back only with the owner's yes.
        let refused = undo(&shop.cx, &shop.team.admin, &event).await.unwrap_err();
        assert_eq!(refused.code(), "forbidden");
        undo(&shop.cx, owner, &event).await.unwrap();
        assert!(is_on(&on).await && !is_on(&off).await);

        done(run(&shop.cx, owner, change(&["/mnt/films"])).await);
        let mut start = ChangeCron::new(&on);
        start.enabled = Some(true);
        done(run(&shop.cx, owner, start).await);
        // The same folders again change nothing, and neither do fewer.
        done(run(&shop.cx, owner, change(&["/mnt/films"])).await);
        done(run(&shop.cx, owner, change(&[])).await);
        assert!(is_on(&on).await);
    })
    .await;
}

/// Saves a connection and returns its ID.
async fn connect(
    shop: &Shop,
    kind: ConnectionKind,
    provider: &str,
    settings: &[(&str, &str)],
) -> String {
    let fields = settings.iter().map(|(id, value)| ((*id).to_owned(), Some(Secret::from(*value))));
    let (team, name) = (shop.team.id.clone(), provider.to_owned());
    let new = CreateConnection::new(team, kind, name.clone(), name, fields.collect());
    match run(&shop.cx, &shop.team.owner, new).await.unwrap() {
        Outcome::Done { value, .. } => value.id,
        outcome => panic!("{outcome:?}"),
    }
}

/// Whoever chooses the image can read every one that the login may read.
#[tokio::test]
async fn private_images_need_the_right_to_use_their_connection() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, owner) = (&shop.cx, &shop.team.owner);
        let connect = async |kind, provider: &str, settings: &[(&str, &str)]| {
            connect(&shop, kind, provider, settings).await
        };
        let login = [("username", "dana"), ("password", "hunter2")];
        let hub = connect(ConnectionKind::Registry, "docker_hub", &login).await;
        let github = connect(ConnectionKind::Registry, "github", &login).await;
        let ai = connect(ConnectionKind::Ai, "mistral", &[("api_key", "x")]).await;

        let refused = async |registries: &[&str]| {
            let mut stack = Stack::new(FILE);
            stack.registries = registries.iter().map(|id| (*id).to_owned()).collect();
            preview(cx, owner, shop.create(stack)).await.unwrap_err()
        };
        assert_eq!(refused(&["con_of_somebody_else"]).await.code(), "not_found");
        for wrong in [vec![&*ai], vec![&*hub, &*hub]] {
            let error = refused(&wrong).await;
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "registries"));
        }

        let mut stack = Stack::new(FILE);
        stack.registries = vec![hub.clone()];
        let id = done(run(cx, owner, shop.create(stack.clone())).await).0;
        let needs = async |change: ChangeCompose| {
            let tx = cx.db.begin_write().await.unwrap();
            let needs = change.needs(&tx).await.unwrap();
            needs.into_iter().map(|(name, target)| (name, target.id.unwrap())).collect::<Vec<_>>()
        };
        let read = |id: &str| ("connections.read".to_owned(), id.to_owned());
        {
            let tx = cx.db.begin_write().await.unwrap();
            let needs = shop.create(stack).needs(&tx).await.unwrap();
            assert_eq!(needs[0].0, "connections.read");
        }
        let change = |edit: fn(&mut ChangeCompose)| {
            let mut change = ChangeCompose::new(&id);
            edit(&mut change);
            change
        };
        assert_eq!(needs(change(|c| c.name = Some("Other".into()))).await, []);
        assert_eq!(needs(change(|c| c.memory_mb = Some(512))).await, []);
        assert_eq!(needs(change(|c| c.registries = Some(vec![]))).await, []);
        // Another image through the same login.
        assert_eq!(needs(change(|c| c.compose = Some(FILE.into()))).await, [read(&hub)]);
        assert_eq!(needs(change(|c| c.path = Some("b/compose.yml".into()))).await, [read(&hub)]);
        let mut more = ChangeCompose::new(&id);
        more.registries = Some(vec![hub.clone(), github.clone()]);
        assert_eq!(needs(more).await, [read(&github)]);

        // Without it, the project could not be deployed again.
        let delete = |id: &str| DeleteConnection { id: id.to_owned() };
        let error = preview(cx, owner, delete(&hub)).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        let event = done(run(cx, owner, change(|c| c.registries = Some(vec![]))).await).1;
        preview(cx, owner, delete(&hub)).await.unwrap();
        undo(cx, owner, &event).await.unwrap();
        let settings = StackSettings::read(&shop.service(&id).await.settings.0).unwrap();
        assert_eq!(settings.registries, [hub]);
    })
    .await;
}

/// They are named one by one, so only a new one needs the right.
#[tokio::test]
async fn a_build_server_is_chosen_and_taken_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.made().await;
        let place =
            async || StackSettings::read(&shop.service(&id).await.settings.0).unwrap().build_on;
        let change = |place| {
            let mut change = ChangeCompose::new(&id);
            change.build_on = Some(place);
            run(&shop.cx, &shop.team.owner, change)
        };
        assert_eq!(place().await, BuildPlace::Server);
        let (_, event) = done(change(BuildPlace::BuildServer).await);
        assert_eq!(place().await, BuildPlace::BuildServer);
        assert_eq!(change(BuildPlace::Github).await.unwrap_err().code(), "invalid");
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(place().await, BuildPlace::Server);
    })
    .await;
}

#[tokio::test]
async fn private_base_images_need_the_right_to_use_their_connection() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, owner) = (&shop.cx, &shop.team.owner);
        let login = [("username", "dana"), ("password", "hunter2")];
        let github = connect(&shop, ConnectionKind::Registry, "github", &login).await;
        let ai = connect(&shop, ConnectionKind::Ai, "mistral", &[("api_key", "x")]).await;
        let base = |image: &str, id: &str| BaseImage {
            image: image.to_owned(),
            connection_id: id.to_owned(),
        };
        let with = |images: &[BaseImage]| {
            let mut stack = Stack::new(FILE);
            stack.base_images = images.to_vec();
            shop.create(stack)
        };
        let first = base("ghcr.io/acme/base", &github);
        for wrong in [
            base("ghcr.io/acme/base:1", &github),
            base("ghcr.io/acme/base", &ai),
            base("ghcr.io/acme/base", "con_of_somebody_else"),
        ] {
            assert!(
                preview(cx, owner, with(std::slice::from_ref(&wrong))).await.is_err(),
                "{wrong:?}"
            );
        }

        let tx = cx.db.begin_write().await.unwrap();
        let needs = with(std::slice::from_ref(&first)).needs(&tx).await.unwrap();
        assert_eq!(needs[0].0, "connections.read");
        drop(tx);
        let id = done(run(cx, owner, with(std::slice::from_ref(&first))).await).0;
        let change = |images: &[BaseImage]| {
            let mut change = ChangeCompose::new(&id);
            change.base_images = Some(images.to_vec());
            change
        };
        assert!(preview(cx, owner, change(&[base("ghcr.io/acme/*", &github)])).await.is_err());
        assert!(preview(cx, owner, change(&[base("ghcr.io/acme/base", &ai)])).await.is_err());
        let needs = async |change: ChangeCompose| {
            let tx = cx.db.begin_write().await.unwrap();
            let needs = change.needs(&tx).await.unwrap();
            needs.into_iter().map(|(name, target)| (name, target.id.unwrap())).collect::<Vec<_>>()
        };
        let read = [("connections.read".to_owned(), github.clone())];
        let second = base("ghcr.io/acme/other", &github);
        assert_eq!(needs(change(&[first.clone(), second])).await, read);
        assert_eq!(needs(change(std::slice::from_ref(&first))).await, []);
        assert_eq!(needs(change(&[])).await, []);
        let mut file = ChangeCompose::new(&id);
        file.compose = Some(FILE.into());
        assert_eq!(needs(file).await, []);

        // Without its connection, the project could not be built again.
        let delete = || DeleteConnection { id: github.clone() };
        assert_eq!(preview(cx, owner, delete()).await.unwrap_err().code(), "conflict");
        let event = done(run(cx, owner, change(&[])).await).1;
        preview(cx, owner, delete()).await.unwrap();
        undo(cx, owner, &event).await.unwrap();
        let settings = StackSettings::read(&shop.service(&id).await.settings.0).unwrap();
        assert_eq!(settings.base_images, [first]);
    })
    .await;
}

#[tokio::test]
async fn a_project_moves_from_a_pasted_file_to_git_and_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, admin) = (&shop.cx, &shop.team.admin);
        let id = shop.made().await;
        let from = async || {
            let tx = cx.db.begin_write().await.unwrap();
            let source = SourceSpec::find(&*tx, &id).await.unwrap().unwrap();
            (source.kind, source.repo)
        };
        let mut source = SourceSpec::of(SourceKind::Github);
        source.repo = Some("acme/shop".into());
        let mut change = ChangeCompose::new(&id);
        change.source = Some(source);
        let event = done(run(cx, admin, change).await).1;
        assert_eq!(from().await, (SourceKind::Github, Some("acme/shop".into())));
        undo(cx, admin, &event).await.unwrap();
        assert_eq!(from().await, (SourceKind::Inline, None));
        assert_eq!(shop.stack(&id).await.compose.expose(), FILE);

        let mut source = SourceSpec::of(SourceKind::Github);
        source.repo = Some("acme/shop".into());
        let mut change = ChangeCompose::new(&id);
        change.source = Some(source);
        done(run(cx, admin, change).await);
        let mut change = ChangeCompose::new(&id);
        change.compose = Some("services: { web: { image: 'shop:2' } }".into());
        change.files = Some(Default::default());
        let event = done(run(cx, admin, change).await).1;
        assert_eq!(from().await, (SourceKind::Inline, None));
        assert!(shop.stack(&id).await.compose.expose().contains("shop:2"));
        assert!(shop.stack(&id).await.files.is_empty());
        undo(cx, admin, &event).await.unwrap();
        assert_eq!(from().await.0, SourceKind::Github);

        // Files of its own, next to those from Git. None came over from the pasted one.
        let shown = async || {
            let show = ShowCompose { id: id.clone() };
            let Outcome::Done { value: Shown { compose, files }, .. } =
                run(cx, admin, show).await.unwrap()
            else {
                panic!("it was not shown")
            };
            assert_eq!(compose, "");
            files
        };
        assert_eq!(shown().await, BTreeMap::new());
        let mut change = ChangeCompose::new(&id);
        change.files = Some([("conf/a".to_owned(), "swordfish".into())].into());
        done(run(cx, admin, change).await);
        let own = BTreeMap::from([("conf/a".to_owned(), "swordfish".to_owned())]);
        assert_eq!(shown().await, own);
        let mut source = SourceSpec::of(SourceKind::Github);
        source.repo = Some("acme/other".into());
        let mut change = ChangeCompose::new(&id);
        change.source = Some(source);
        done(run(cx, admin, change).await);
        assert_eq!(shown().await, own, "another repository keeps them");
        let mut change = ChangeCompose::new(&id);
        change.files = Some([("../a".to_owned(), "x".into())].into());
        assert!(run(cx, admin, change).await.is_err());
    })
    .await;
}
