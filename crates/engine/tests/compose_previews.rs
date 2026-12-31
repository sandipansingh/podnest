//! A pull request gets a copy of a whole Compose project, with its own empty volumes, until nothing
//! of it is left on the server. They need Docker.

mod git_host;
mod world;

use std::fs;

use git_host::{HOOK_SECRET, Pull, Shop, TOKEN, pull_message};
use podnest_actions::areas::{
    compose::{CreateCompose, Stack, Web},
    deploys::CreateDeploy,
    env_vars::CreateEnvVar,
    previews::{ApprovePreview, Details, SetPreviews, all_details},
    services::SourceSpec,
};
use podnest_core::Secret;
use podnest_db::{
    entities::{deploys, jobs, previews, volumes},
    kinds::{DeployState, ScopeType, SourceKind},
    sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder},
};
use serde_json::json;
use world::{World, docker, git, run};

const PAGE: &str = "site-pr-7.apps.test";
const ADMIN: &str = "site-pr-7--admin.apps.test";

/// A website that shows what a part without a page of its own keeps in a volume.
const FILE: &str = r#"
services:
  web:
    build: { context: ., args: { NUMBER: "${PODNEST_PULL_REQUEST:-none}" } }
    init: true
    environment: { KEY: "${KEY:-none}", NUMBER: "${PODNEST_PULL_REQUEST:-none}" }
    ports: [ "8080:80" ]
    depends_on: [ store ]
  admin:
    image: busybox:1.37
    init: true
    expose: [ 81 ]
    command: sh -c 'mkdir /www; echo admin > /www/index.html; httpd -f -p 81 -h /www'
  store:
    image: busybox:1.37
    init: true
    command: httpd -f -p 90 -h /data
    volumes: [ "data:/data", "./notes:/notes" ]
volumes: { data: {} }
"#;

/// `/say?word` saves a word in the other part's volume. `/kept` reads it over the network.
const DOCKERFILE: &str = "FROM busybox:1.37\nARG NUMBER\nCOPY index.html /www/\n\
    RUN echo built for $NUMBER > /www/built\n\
    RUN mkdir -p /www/cgi-bin && printf '#!/bin/sh\\necho; wget -qO- http://store:90/word || echo nothing\\n' \
    > /www/cgi-bin/kept && chmod +x /www/cgi-bin/kept\n\
    CMD env > /www/env; exec httpd -f -h /www\n";

struct Site<'a> {
    /// Has the repository, the Git host and the connection. Its app is never deployed.
    shop: Shop<'a>,
    id: String,
}

impl<'a> Site<'a> {
    async fn new(world: &'a World) -> Self {
        let shop = Shop::new(world, "github").await;
        let mut stack = Stack::new("");
        stack.web = vec![Web::new("web", 80), Web::new("admin", 81)];
        let mut new = CreateCompose::new(&world.environment, "site", stack);
        new.source = Some(SourceSpec {
            connection_id: Some(shop.connection.clone()),
            repo: Some(shop.repo.clone()),
            branch: Some("main".into()),
            ..SourceSpec::of(SourceKind::Github)
        });
        let id = world.act(new).await.id;
        let site = Self { shop, id };
        site.images_of(&site.id);
        let key = Secret::from("hunter2");
        world.act(CreateEnvVar::new(ScopeType::Service, &site.id, "KEY", key)).await;
        site.push("main");
        let deploy = world.act(CreateDeploy::new(&site.id, None)).await.id;
        world.finish().await;
        site.works(&deploy).await;
        world.act(SetPreviews::of_pulls(site.id.clone(), true)).await;
        site
    }

    fn world(&self) -> &'a World {
        self.shop.world
    }

    /// So that the images are removed with the world, also if the test fails.
    fn images_of(&self, id: &str) {
        let images = self.shop.app.folder.parent().unwrap().join("images").join(id);
        fs::create_dir_all(images).unwrap();
    }

    fn push(&self, text: &str) -> String {
        let files = [
            ("compose.yaml", FILE),
            ("Dockerfile", DOCKERFILE),
            ("index.html", text),
            ("notes/a", "a note"),
        ];
        self.shop.app.push(&files)
    }

    /// A commit on another branch than `main`.
    fn change(&self, text: &str) -> String {
        let folder = &self.shop.app.folder;
        if git(folder, &["branch", "--show-current"]) == "main" {
            git(folder, &["checkout", "-q", "-B", "blue"]);
        }
        self.push(text)
    }

    async fn tell(&self, commit: &str, from: &str, open: bool) {
        let pull = Pull { number: 7, branch: "blue", commit, from, open, at: None };
        let message = pull_message("github", HOOK_SECRET, &self.shop.repo, &pull);
        assert_eq!(self.shop.send(message).await, (200, json!({ "accepted": true })));
        let (row, details) = self.preview().await;
        self.world().more.lock().unwrap().push(row.environment_id);
        self.images_of(&details.copy_id);
        self.world().finish().await;
    }

    async fn preview(&self) -> (previews::Model, Details) {
        let db = self.world().cx.db.read();
        let [row] = previews::Entity::find().all(db).await.unwrap().try_into().unwrap();
        let details = all_details(db, [&*row.id]).await.unwrap().remove(&row.id).unwrap();
        (row, details)
    }

    async fn newest(&self, id: &str) -> deploys::Model {
        deploys::Entity::find()
            .filter(deploys::Column::ServiceId.eq(id))
            .order_by_desc(deploys::Column::Number)
            .one(self.world().cx.db.read())
            .await
            .unwrap()
            .expect("no deploy")
    }

    async fn works(&self, deploy: &str) {
        let deploy = self.world().deploy(deploy).await;
        let log = self.world().log(&deploy.id).await.join("\n");
        assert_eq!((deploy.state, &deploy.reason), (DeployState::Ready, &None), "{log}");
    }

    async fn shows(&self, host: &str, path: &str, text: &str) {
        self.shop.shows_at(host, path, &format!("{text}\n")).await;
    }

    /// Saves a word in the volume of the part without a page.
    fn keep(&self, id: &str, word: &str) {
        let script = format!("echo {word} > /data/word");
        docker(&["exec", &format!("{id}-store"), "sh", "-c", &script]);
    }
}

/// What Docker has of a project: containers, images and volumes.
fn left(id: &str, volumes: &[String]) -> [String; 3] {
    let label = format!("label=dev.podnest.service={id}");
    let there = docker(&["volume", "ls", "-q"]);
    let there: Vec<&str> =
        there.lines().filter(|name| volumes.iter().any(|own| own == name)).collect();
    [
        docker(&["ps", "-aq", "--filter", &label]),
        docker(&["images", "-q", &format!("podnest-app/{id}")]),
        there.join(" "),
    ]
}

async fn volumes_of(world: &World, id: &str) -> Vec<String> {
    let rows = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(id));
    let rows = rows.all(world.cx.db.read()).await.unwrap();
    rows.into_iter().map(|row| row.id).collect()
}

#[test]
fn a_whole_project_follows_its_pull_request() {
    run(async {
        let world = World::new().await;
        let site = Site::new(&world).await;
        site.keep(&site.id, "live");
        site.shows("site.apps.test", "/cgi-bin/kept", "live").await;

        let one = site.change("blue one");
        site.tell(&one, &site.shop.repo, true).await;
        let copy = site.preview().await.1.copy_id;
        site.works(&site.newest(&copy).await.id).await;
        site.shop.shows_at(PAGE, "/", "blue one").await;
        site.shows(ADMIN, "/", "admin").await;
        site.shows(PAGE, "/built", "built for 7").await;
        let env = world.visit(PAGE, "/env").await.unwrap().1;
        assert!(env.contains("KEY=hunter2\n") && env.contains("NUMBER=7\n"), "{env}");

        // Its parts reach each other, and it starts with nothing of the live data.
        site.shows(PAGE, "/cgi-bin/kept", "nothing").await;
        site.keep(&copy, "preview");
        site.shows(PAGE, "/cgi-bin/kept", "preview").await;
        site.shows("site.apps.test", "/cgi-bin/kept", "live").await;
        site.shop.shows_at("site.apps.test", "/", "main").await;

        let comment = site.shop.host.comments.lock().unwrap().last().unwrap().1.to_string();
        for page in [PAGE, ADMIN] {
            assert!(comment.contains(&format!("https://{page}")), "{comment}");
        }

        // A push keeps what the preview saved.
        let two = site.change("blue two");
        site.tell(&two, &site.shop.repo, true).await;
        site.shop.shows_at(PAGE, "/", "blue two").await;
        site.shows(PAGE, "/cgi-bin/kept", "preview").await;

        let (own, live) = (volumes_of(&world, &copy).await, volumes_of(&world, &site.id).await);
        assert_eq!((own.len(), live.len()), (2, 2));
        assert!(left(&copy, &own).iter().all(|found| !found.is_empty()));
        site.tell(&two, &site.shop.repo, false).await;
        assert_eq!(left(&copy, &own), ["", "", ""]);
        assert!(volumes_of(&world, &copy).await.is_empty());
        let network = format!("name=podnest-{}", site.preview().await.0.environment_id);
        assert_eq!(docker(&["network", "ls", "-q", "--filter", &network]), "");
        site.shows("site.apps.test", "/cgi-bin/kept", "live").await;
        assert_eq!(volumes_of(&world, &site.id).await, live);

        // Nothing is left to do, and nothing comes back by itself.
        let (row, details) = site.preview().await;
        assert!(row.closed_at.is_some() && details.cleaned == row.closed_at);
        let cleans = async || {
            let all = jobs::Entity::find().all(world.cx.db.read()).await.unwrap();
            all.iter().filter(|job| job.payload.0["handler"] == "previews.clean").count()
        };
        let before = cleans().await;
        site.shop.check("previews").await;
        assert_eq!(cleans().await, before);
        assert_eq!(left(&copy, &own), ["", "", ""]);

        // Opened again, it starts from nothing.
        site.tell(&two, &site.shop.repo, true).await;
        site.shop.shows_at(PAGE, "/", "blue two").await;
        site.shows(PAGE, "/cgi-bin/kept", "nothing").await;
    });
}

#[test]
fn a_project_from_a_fork_waits_for_a_yes_and_gets_no_secrets() {
    run(async {
        let world = World::new().await;
        let site = Site::new(&world).await;
        site.keep(&site.id, "live");
        let one = site.change("from a stranger");
        let folder = &site.shop.app.folder;
        git(folder, &["update-ref", "refs/pull/7/head", &one]);
        git(folder, &["checkout", "-q", "-f", "main"]);
        git(folder, &["branch", "-q", "-D", "blue"]);
        site.tell(&one, "stranger/shop", true).await;
        site.shop.wait().await;
        let (row, details) = site.preview().await;
        let copy = details.copy_id;
        let of_copy = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(&copy));
        assert_eq!(of_copy.count(world.cx.db.read()).await.unwrap(), 0);
        assert_eq!(left(&copy, &[]), ["", "", ""]);

        world.act(ApprovePreview { id: row.id, commit_sha: one, actor_id: None }).await;
        world.finish().await;
        let deploy = site.newest(&copy).await;
        site.works(&deploy.id).await;
        site.shop.shows_at(PAGE, "/", "from a stranger").await;
        site.shows(PAGE, "/cgi-bin/kept", "nothing").await;
        let seen = [
            world.visit(PAGE, "/env").await.unwrap().1,
            docker(&["inspect", &format!("{copy}-web"), &format!("{copy}-store")]),
            world.log(&deploy.id).await.join("\n"),
        ];
        assert!(seen[0].contains("KEY=none\n") && seen[0].contains("NUMBER=7\n"), "{seen:?}");
        for secret in ["hunter2", TOKEN, HOOK_SECRET] {
            assert!(seen.iter().all(|text| !text.contains(secret)), "{secret} is in {seen:?}");
        }
        site.shows("site.apps.test", "/cgi-bin/kept", "live").await;
    });
}

#[test]
fn a_file_with_folders_of_the_server_gets_no_preview_of_them() {
    run(async {
        let world = World::new().await;
        let site = Site::new(&world).await;
        let file = FILE.replace("data:/data", "/etc:/data");
        git(&site.shop.app.folder, &["checkout", "-q", "-B", "blue"]);
        let one = site.shop.app.push(&[("compose.yaml", &file)]);
        site.tell(&one, &site.shop.repo, true).await;
        let copy = site.preview().await.1.copy_id;
        let deploy = site.newest(&copy).await;
        assert_eq!(deploy.state, DeployState::Failed);
        assert!(deploy.reason.unwrap().contains("folders of the server"));
        assert_eq!(left(&copy, &[])[0], "");
    });
}
