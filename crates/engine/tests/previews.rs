//! A pull request gets a copy of the app: from the message of a Git host, through `web` and the
//! queue, to a visitor's answer, and until nothing of it is left on the server. They need Docker.

mod git_host;
mod world;

use std::{fs, sync::atomic::Ordering, time::Duration};

use git_host::{HOOK_SECRET, Pull, Shop, TOKEN, deleted_message, pull_message};
use podnest_actions::{
    Outcome,
    areas::{
        deploys::CreateDeploy,
        env_vars::CreateEnvVar,
        previews::{
            ApprovePreview, BRANCHES, Branches, Details, RequestPreview, SetPreviewVars,
            SetPreviews, VarValue, WantedVar, all_details, refused,
        },
        volumes::{CreateFile, WriteConfigFile},
    },
    run as act,
};
use podnest_core::{Secret, new_id};
use podnest_db::{
    entities::{deploys, environments, jobs, previews, sources},
    kinds::{DeployState, JobState, ScopeType},
    sea_orm::{
        ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder, sea_query::Expr,
    },
    testing::both,
};
use podnest_engine::previews::look;
use serde_json::{Value, json};
use world::{SITE, World, docker, git, registry::Registry, run};

const ADDRESS: &str = "shop-pr-7.apps.test";

/// Shows what a build can see.
const SPY: &str = "FROM busybox:1.37\nARG OF_TEAM\nARG OF_APP\nARG PODNEST_PULL_REQUEST\nCOPY . /app\n\
                   RUN env > /app/www/build.txt\nCMD env > /app/www/run.txt; \
                   exec httpd -f -p $PORT -h /app/www\n";

/// An app that is live, has a secret of its own and one of its team, and gets previews.
async fn shop<'a>(world: &'a World, provider: &'static str) -> Shop<'a> {
    let shop = Shop::new(world, provider).await;
    let team = (ScopeType::Team, world.team.id.as_str());
    world.act(CreateEnvVar::new(team.0, team.1, "OF_TEAM", Secret::from("team-hunter2"))).await;
    shop.app.env("OF_APP", "app-hunter2").await;
    let commit = shop.app.push(&[("Dockerfile", SPY), ("www/index.html", "main")]);
    shop.pushed(&commit).await;
    shop.shows("/", "main").await;
    world.act(SetPreviews::of_pulls(shop.app.id.clone(), true)).await;
    shop
}

#[test]
fn a_preview_can_read_the_config_file_of_its_app() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let (id, place) = (shop.app.id.as_str(), "/app/www/config.txt");
        let file = CreateFile::new(id, "config", place, Secret::from("color: red"));
        let file = world.act(file).await.id;
        tell(&shop, &change(&shop, "blue"), &shop.repo, true).await;
        shop.shows_at(ADDRESS, "/config.txt", "color: red").await;
        let content = Secret::from("color: green");
        world.act(WriteConfigFile { service_id: id.into(), id: file, content }).await;
        tell(&shop, &change(&shop, "blue two"), &shop.repo, true).await;
        shop.shows_at(ADDRESS, "/config.txt", "color: green").await;
    });
}

#[test]
fn a_preview_builds_with_its_own_address() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        shop.app.env("APP_URL", "https://shop.com").await;
        let vars = vec![WantedVar {
            name: "APP_URL".into(),
            value: Some(VarValue("${PODNEST_URL}/#${PODNEST_PULL_REQUEST}".into())),
            secret: false,
            build_time: true,
        }];
        world.act(SetPreviewVars { service_id: shop.app.id.clone(), vars }).await;
        change(&shop, "blue");
        let build = SPY.replace("RUN env", "RUN --mount=type=secret,id=APP_URL,env=APP_URL env");
        let commit = shop.app.push(&[("Dockerfile", &build), ("www/index.html", "two")]);
        tell(&shop, &commit, &shop.repo, true).await;
        shop.shows_at(ADDRESS, "/", "two").await;
        let env = visit(&shop, "/run.txt").await.1;
        assert!(env.contains(&format!("APP_URL=https://{ADDRESS}/#7\n")), "{env}");
        // The first build sees it too, which a frontend needs.
        let env = visit(&shop, "/build.txt").await.1;
        assert!(env.contains(&format!("APP_URL=https://{ADDRESS}/#7\n")), "{env}");
    });
}

/// A commit on another branch than `main`.
fn change(shop: &Shop<'_>, text: &str) -> String {
    let folder = &shop.app.folder;
    if git(folder, &["branch", "--show-current"]) == "main" {
        git(folder, &["checkout", "-q", "-B", "blue"]);
    }
    shop.app.push(&[("Dockerfile", SPY), ("www/index.html", text)])
}

/// The host keeps the commits of forks here, and the branch is in another repository.
fn from_fork(shop: &Shop<'_>, commit: &str) {
    let folder = &shop.app.folder;
    for place in ["refs/pull/7/head", "refs/merge-requests/7/head"] {
        git(folder, &["update-ref", place, commit]);
    }
    git(folder, &["checkout", "-q", "-f", "main"]);
    git(folder, &["branch", "-q", "-D", "blue"]);
}

async fn tell(shop: &Shop<'_>, commit: &str, from: &str, open: bool) {
    let pull = Pull { number: 7, branch: "blue", commit, from, open, at: None };
    let message = pull_message(shop.provider, HOOK_SECRET, &shop.repo, &pull);
    assert_eq!(shop.send(message).await, (200, json!({ "accepted": true })));
    let (row, details) = preview(shop).await;
    // So that everything is removed with the world, also if the test fails.
    shop.world.more.lock().unwrap().push(row.environment_id);
    let images = shop.app.folder.parent().unwrap().join("images").join(details.copy_id);
    fs::create_dir_all(images).unwrap();
    shop.world.finish().await;
}

async fn preview(shop: &Shop<'_>) -> (previews::Model, Details) {
    let db = shop.world.cx.db.read();
    let [row] = previews::Entity::find().all(db).await.unwrap().try_into().unwrap();
    let details = all_details(db, [&*row.id]).await.unwrap().remove(&row.id).unwrap();
    (row, details)
}

async fn deploys_of(shop: &Shop<'_>, id: &str) -> Vec<deploys::Model> {
    deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(id))
        .order_by_asc(deploys::Column::Number)
        .all(shop.world.cx.db.read())
        .await
        .unwrap()
}

async fn visit(shop: &Shop<'_>, path: &str) -> (u16, String) {
    match shop.world.visit(ADDRESS, path).await {
        Ok(answer) => answer,
        Err(error) => {
            let copy = preview(shop).await.1.copy_id;
            let mut all = String::new();
            for row in deploys_of(shop, &copy).await {
                let log = shop.world.log(&row.id).await.join("\n");
                all += &format!("{:?} {:?}\n{log}\n", row.state, row.reason);
            }
            panic!("{error}\n{all}")
        }
    }
}

/// What Docker has of a preview: containers, images and networks.
async fn left(shop: &Shop<'_>) -> [String; 3] {
    let (row, details) = preview(shop).await;
    let label = format!("label=dev.podnest.service={}", details.copy_id);
    let network = format!("name=podnest-{}", row.environment_id);
    [
        docker(&["ps", "-aq", "--filter", &label]),
        docker(&["images", "-q", &format!("podnest-app/{}", details.copy_id)]),
        docker(&["network", "ls", "-q", "--filter", &network]),
    ]
}

/// All that was written on pull requests: the method with the path, and the text.
fn comments(shop: &Shop<'_>) -> Vec<(String, String)> {
    let text = |body: &Value| {
        let places = ["/body", "/content/raw", "/content", "/comments/0/content"];
        places.iter().find_map(|place| body.pointer(place)?.as_str()).unwrap().to_owned()
    };
    let all = shop.host.comments.lock().unwrap();
    all.iter().map(|(place, body)| (place.clone(), text(body))).collect()
}

fn last_comment(shop: &Shop<'_>) -> String {
    comments(shop).pop().unwrap().1
}

async fn follows_its_pull_request(provider: &'static str) {
    let world = World::new().await;
    let shop = shop(&world, provider).await;
    let own = shop.repo.clone();

    world.wants(json!(["deploy.live"])).await;
    let one = change(&shop, "blue one");
    tell(&shop, &one, &own, true).await;
    shop.shows_at(ADDRESS, "/", "blue one").await;
    shop.shows("/", "main").await;
    // Tests of a fresh preview can take its address from the message.
    let told = world.told_of("deploy.live").await;
    let facts = told.last().unwrap()["facts"].as_array().unwrap();
    for (name, value) in
        [("Commit", &one[..7]), ("Pull request", "#7"), ("Address", &format!("https://{ADDRESS}"))]
    {
        assert!(facts.contains(&json!({ "name": name, "value": value })), "{name}: {facts:?}");
    }
    let answer = world.ask("GET", ADDRESS, "/").send().await.unwrap();
    assert_eq!(answer.headers()["x-robots-tag"], "noindex", "a search could find it");
    // The code is as trusted as the app itself, so it gets the same.
    let env = visit(&shop, "/run.txt").await.1;
    assert!(env.contains("OF_APP=app-hunter2") && env.contains("OF_TEAM=team-hunter2"), "{env}");

    // The build and the container know the number, and the app itself has none.
    for file in ["/build.txt", "/run.txt"] {
        let env = visit(&shop, file).await.1;
        assert!(env.contains("PODNEST_PULL_REQUEST=7\n"), "{file}: {env}");
        let (_, env) = shop.app.visit(file).await;
        assert!(env.contains("PATH=") && !env.contains("PULL_REQUEST"), "{file}: {env}");
    }

    let ready = |commit: &str| {
        let commit = &commit[..7];
        format!("**Preview of `shop`**\n\nReady: https://{ADDRESS}\n\nIt shows commit `{commit}`.")
    };
    assert_eq!(last_comment(&shop), ready(&one));

    let two = change(&shop, "blue two");
    tell(&shop, &two, &own, true).await;
    shop.shows_at(ADDRESS, "/", "blue two").await;
    assert_eq!(last_comment(&shop), ready(&two));
    // Twice, as hosts do when an answer got lost.
    tell(&shop, &two, &own, true).await;
    let copy = preview(&shop).await.1.copy_id;
    assert_eq!(deploys_of(&shop, &copy).await.len(), 2);
    assert!(left(&shop).await.iter().all(|found| !found.is_empty()));

    tell(&shop, &two, &own, false).await;
    assert_eq!(left(&shop).await, ["", "", ""]);
    assert!(
        world.visit(ADDRESS, "/").await.map_or(true, |(status, _)| matches!(status, 404 | 502))
    );
    shop.shows("/", "main").await;
    let environment = preview(&shop).await.0.environment_id;
    let environment = environments::Entity::find_by_id(environment).one(world.cx.db.read()).await;
    assert_eq!(environment.unwrap().unwrap().network_subnet, None);
    assert_eq!(last_comment(&shop), "The preview of `shop` was removed.");

    // Opened again, it is back at the same address.
    tell(&shop, &two, &own, true).await;
    shop.shows_at(ADDRESS, "/", "blue two").await;
    assert_eq!(last_comment(&shop), ready(&two));
    // It was always the same comment.
    let all = comments(&shop);
    assert_eq!(all.iter().filter(|(place, _)| place.starts_with("POST ")).count(), 1, "{all:?}");
    assert!(all[0].0.starts_with("POST ") && all[0].0.contains("/7/"), "{all:?}");
}

#[test]
fn github_has_a_button_that_opens_the_preview() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let own = shop.repo.clone();
        let url = format!("https://{ADDRESS}");
        let is = |commit: &str, state: &str, url: &str| (commit.into(), state.into(), url.into());
        let one = change(&shop, "blue one");
        tell(&shop, &one, &own, true).await;
        assert_eq!(shop.host.deployments.all(), [is(&one, "success", &url)]);
        assert!(shop.host.deployments.was_asked());

        // While the next one is built, and if that fails, the button opens what is there.
        let bad = shop.app.push(&[("Dockerfile", "FROM busybox:1.37\nRUN false\n")]);
        tell(&shop, &bad, &own, true).await;
        assert_eq!(shop.host.deployments.all(), [is(&one, "success", &url)]);
        let two = change(&shop, "blue two");
        tell(&shop, &two, &own, true).await;
        let after = [is(&one, "inactive", ""), is(&two, "success", &url)];
        assert_eq!(shop.host.deployments.all(), after);

        tell(&shop, &two, &own, false).await;
        let after = [is(&one, "inactive", ""), is(&two, "inactive", "")];
        assert_eq!(shop.host.deployments.all(), after);
    });
}

#[test]
fn a_preview_works_when_it_may_not_be_told_in_a_comment() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        shop.host.refuses.store(true, Ordering::Relaxed);
        let one = change(&shop, "blue one");
        tell(&shop, &one, &shop.repo, true).await;
        shop.shows_at(ADDRESS, "/", "blue one").await;
        // It is tried a few times and then left alone.
        for _ in 0..6 {
            shop.wait().await;
        }
        let waits = jobs::Entity::find().filter(jobs::Column::State.eq(JobState::Waiting));
        let waits = waits.all(world.cx.db.read()).await.unwrap();
        assert!(
            waits.iter().all(|job| job.payload.0["handler"] != "previews.comment"),
            "{waits:?}"
        );
        assert!(comments(&shop).is_empty());

        // With the next push it may.
        shop.host.refuses.store(false, Ordering::Relaxed);
        let two = change(&shop, "blue two");
        tell(&shop, &two, &shop.repo, true).await;
        assert!(last_comment(&shop).contains(ADDRESS));

        // The reason of a failure stays in Podnest, because anyone can read a public repository.
        let bad = shop.app.push(&[("Dockerfile", "FROM scratch\nCOPY nothing /\n")]);
        tell(&shop, &bad, &shop.repo, true).await;
        let text = last_comment(&shop);
        assert!(
            text.contains("The version before it is still there: https://")
                && text.contains(&bad[..7])
        );
        assert!(!text.contains("nothing"), "{text}");

        // An app that visitors cannot open has no address to tell.
        shop.app.set("reach", json!("private")).await;
        let closed = change(&shop, "blue closed");
        tell(&shop, &closed, &shop.repo, true).await;
        assert_eq!(last_comment(&shop), "The preview of `shop` has no address.");
        shop.app.set("reach", json!("public")).await;

        let quiet = SetPreviews {
            service_id: shop.app.id.clone(),
            on: None,
            branches: None,
            comments: Some(false),
            only_touched: None,
            label: None,
            any_base: None,
        };
        world.act(quiet).await;
        let before = comments(&shop).len();
        let three = change(&shop, "blue three");
        tell(&shop, &three, &shop.repo, true).await;
        shop.shows_at(ADDRESS, "/", "blue three").await;
        assert_eq!(comments(&shop).len(), before);
    });
}

async fn approve(shop: &Shop<'_>, commit: &str) {
    let id = preview(shop).await.0.id;
    let commit_sha = commit.to_owned();
    shop.world.act(ApprovePreview { id, commit_sha, actor_id: None }).await;
}

async fn asks_before_it_runs_a_fork(provider: &'static str) {
    let world = World::new().await;
    let shop = shop(&world, provider).await;
    let one = change(&shop, "from a stranger");
    from_fork(&shop, &one);
    tell(&shop, &one, "stranger/shop", true).await;
    shop.wait().await;
    let copy = preview(&shop).await.1.copy_id;
    assert!(deploys_of(&shop, &copy).await.is_empty());
    assert!(comments(&shop).is_empty());
    assert_eq!(left(&shop).await, ["", "", ""]);

    approve(&shop, &one).await;
    world.finish().await;
    shop.shows_at(ADDRESS, "/", "from a stranger").await;
    // Neither the build nor the app sees anything of the team.
    let [deploy] = deploys_of(&shop, &copy).await.try_into().unwrap();
    let seen = [
        visit(&shop, "/build.txt").await.1,
        visit(&shop, "/run.txt").await.1,
        docker(&["inspect", &deploy.id]),
        world.log(&deploy.id).await.join("\n"),
    ];
    assert!(seen[0].contains("PATH=") && seen[1].contains("PORT="), "{seen:?}");
    for secret in ["hunter2", TOKEN, HOOK_SECRET] {
        assert!(seen.iter().all(|text| !text.contains(secret)), "{secret} is in {seen:?}");
    }

    // The next commit waits again, and the approved one stays.
    let two = change(&shop, "something bad");
    from_fork(&shop, &two);
    tell(&shop, &two, "stranger/shop", true).await;
    assert_eq!(deploys_of(&shop, &copy).await.len(), 1);
    shop.shows_at(ADDRESS, "/", "from a stranger").await;

    tell(&shop, &two, "stranger/shop", false).await;
    assert_eq!(left(&shop).await, ["", "", ""]);
    assert!(!shop.host.deployments.was_asked(), "a fork got the button");
}

const OF_BRANCH: &str = "shop-git-blue.apps.test";

/// The host tells about a push to a branch, and all work that is due gets done.
async fn push(shop: &Shop<'_>, branch: &str, commit: &str) {
    assert_eq!(shop.send(shop.message(branch, commit)).await.0, 200);
    shop.world.finish().await;
}

async fn all(shop: &Shop<'_>) -> Vec<previews::Model> {
    let rows = previews::Entity::find().order_by_asc(previews::Column::Id);
    rows.all(shop.world.cx.db.read()).await.unwrap()
}

/// So that everything is removed with the world, also if the test fails.
async fn remember(shop: &Shop<'_>) {
    let copy = preview(shop).await.1.copy_id;
    let environment = preview(shop).await.0.environment_id;
    shop.world.more.lock().unwrap().push(environment);
    let images = shop.app.folder.parent().unwrap().join("images").join(copy);
    fs::create_dir_all(images).unwrap();
}

async fn want_branches(shop: &Shop<'_>, names: &[&str]) {
    let names = names.iter().map(|name| (*name).to_owned()).collect();
    let branches = Branches { on: true, names, most: 1 };
    shop.world.act(SetPreviews::of_branches(&shop.app.id, branches)).await;
}

async fn follows_a_branch(provider: &'static str) {
    let world = World::new().await;
    let shop = shop(&world, provider).await;
    want_branches(&shop, &["blue"]).await;
    let one = change(&shop, "blue one");
    push(&shop, "blue", &one).await;
    remember(&shop).await;
    shop.shows_at(OF_BRANCH, "/", "blue one").await;
    shop.shows("/", "main").await;
    let copy = preview(&shop).await.1.copy_id;

    // The new env var of the app comes with the push.
    shop.app.env("LATER", "from-the-app").await;
    let two = change(&shop, "blue two");
    push(&shop, "blue", &two).await;
    push(&shop, "blue", &two).await;
    shop.shows_at(OF_BRANCH, "/", "blue two").await;
    assert_eq!(deploys_of(&shop, &copy).await.len(), 2);
    let env = world.visit(OF_BRANCH, "/run.txt").await.unwrap().1;
    assert!(env.contains("OF_APP=app-hunter2") && env.contains("LATER=from-the-app"), "{env}");

    // Neither the app's own branch nor one that does not fit gets one.
    git(&shop.app.folder, &["branch", "-q", "red"]);
    push(&shop, "red", &two).await;
    let main = git(&shop.app.folder, &["rev-parse", "main"]);
    push(&shop, "main", &main).await;
    assert_eq!(all(&shop).await.len(), 1);

    git(&shop.app.folder, &["checkout", "-q", "-f", "main"]);
    git(&shop.app.folder, &["branch", "-q", "-D", "blue"]);
    let message = deleted_message(provider, HOOK_SECRET, &shop.repo, "blue");
    assert_eq!(shop.send(message).await, (200, json!({ "accepted": true })));
    world.finish().await;
    // One look is not enough to throw something away.
    assert!(preview(&shop).await.0.closed_at.is_none());
    shop.wait().await;
    assert!(preview(&shop).await.0.closed_at.is_some());
    assert_eq!(left(&shop).await, ["", "", ""]);
    shop.shows("/", "main").await;
}

/// The names under which the host shows how the deploys of a commit went.
fn checks_of(shop: &Shop<'_>, commit: &str) -> Vec<String> {
    let all = shop.host.statuses.lock().unwrap();
    let of_commit = all.iter().filter(|(path, _)| path.contains(commit));
    let mut names: Vec<_> =
        of_commit.map(|(_, body)| body["context"].as_str().unwrap().to_owned()).collect();
    names.sort();
    names.dedup();
    names
}

#[test]
fn every_preview_of_an_app_has_the_same_check() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let main = git(&shop.app.folder, &["rev-parse", "main"]);
        let [own] = checks_of(&shop, &main).try_into().unwrap();

        // First a branch without a pull request, which the pull request then takes over.
        want_branches(&shop, &["blue"]).await;
        let one = change(&shop, "blue one");
        push(&shop, "blue", &one).await;
        remember(&shop).await;
        let mut wanted = Vec::new();
        for (number, text) in [(7, "blue two"), (8, "blue three")] {
            let commit = &change(&shop, text);
            let from = &*shop.repo;
            let pull = Pull { number, branch: "blue", commit, from, open: true, at: None };
            let message = pull_message(shop.provider, HOOK_SECRET, &shop.repo, &pull);
            assert_eq!(shop.send(message).await.0, 200);
            for row in all(&shop).await {
                let mut more = shop.world.more.lock().unwrap();
                if !more.contains(&row.environment_id) {
                    more.push(row.environment_id);
                }
            }
            world.finish().await;
            wanted.push(checks_of(&shop, commit));
        }
        assert_eq!(wanted, vec![vec![format!("{own}/preview")]; 2]);
        assert_eq!(checks_of(&shop, &one), [format!("{own}/preview")]);
    });
}

/// These hosts have no place in the repository itself from where a fork can be read.
async fn never_runs_a_fork(provider: &'static str) {
    let world = World::new().await;
    let shop = shop(&world, provider).await;
    let one = change(&shop, "from a stranger");
    tell(&shop, &one, "stranger/shop", true).await;
    shop.wait().await;
    let (row, details) = preview(&shop).await;
    let action = ApprovePreview { id: row.id, commit_sha: details.commit, actor_id: None };
    let refused = act(&world.cx, &world.team.owner, action).await.unwrap_err();
    assert!(refused.public_message().contains("Push the branch"), "{refused}");
    assert_eq!(left(&shop).await, ["", "", ""]);
}

macro_rules! hosts {
    ($test:ident: $($name:ident $provider:literal),*) => {$(
        #[test]
        fn $name() {
            run($test($provider));
        }
    )*};
}

hosts!(follows_its_pull_request:
    github_gets_previews "github",
    gitlab_gets_previews "gitlab",
    gitea_gets_previews "gitea",
    forgejo_gets_previews "forgejo",
    azure_devops_gets_previews "azure_devops",
    bitbucket_gets_previews "bitbucket"
);

hosts!(follows_a_branch:
    github_gets_previews_of_branches "github",
    gitlab_gets_previews_of_branches "gitlab",
    gitea_gets_previews_of_branches "gitea",
    forgejo_gets_previews_of_branches "forgejo",
    azure_devops_gets_previews_of_branches "azure_devops",
    bitbucket_gets_previews_of_branches "bitbucket",
    plain_git_gets_previews_of_branches "plain"
);

hosts!(asks_before_it_runs_a_fork:
    github_asks_about_forks "github",
    gitlab_asks_about_forks "gitlab",
    gitea_asks_about_forks "gitea",
    forgejo_asks_about_forks "forgejo"
);

hosts!(never_runs_a_fork:
    azure_devops_never_runs_forks "azure_devops",
    bitbucket_never_runs_forks "bitbucket"
);

#[test]
fn a_fork_cannot_read_other_private_code_or_change_after_the_yes() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = shop(&world, "github").await;
        // The same connection can read this one too.
        let private = shop.app.folder.parent().unwrap().join("private");
        fs::create_dir(&private).unwrap();
        git(&private, &["init", "-q", "-b", "main"]);
        fs::write(private.join("plans.txt"), "secret plans").unwrap();
        git(&private, &["add", "."]);
        git(&private, &["commit", "-q", "-m", "private"]);
        let secret = git(&private, &["rev-parse", "HEAD"]);
        // Not even if the app itself may.
        let named = json!([{ "repo": "acme/private", "connection_id": shop.connection }]);
        shop.app.set("submodules", named).await;

        let folder = &shop.app.folder;
        change(&shop, "thief");
        let module = format!(
            "[submodule \"www/private\"]\n\tpath = www/private\n\turl = {}/acme/private.git\n",
            shop.host.address
        );
        fs::write(folder.join(".gitmodules"), module).unwrap();
        let entry = format!("160000,{secret},www/private");
        git(folder, &["add", ".gitmodules"]);
        git(folder, &["update-index", "--add", "--cacheinfo", &entry]);
        git(folder, &["commit", "-q", "-m", "a harmless change"]);
        let thief = git(folder, &["rev-parse", "HEAD"]);
        from_fork(&shop, &thief);
        tell(&shop, &thief, "stranger/shop", true).await;
        approve(&shop, &thief).await;
        world.wants_messages().await;
        world.finish().await;
        let copy = preview(&shop).await.1.copy_id;
        let last = async || deploys_of(&shop, &copy).await.pop().unwrap();
        let deploy = last().await;
        assert_eq!(deploy.state, DeployState::Failed);
        assert!(deploy.reason.as_ref().unwrap().contains("submodule"), "{deploy:?}");
        let told = world.told_of_failures().await;
        assert_eq!(told.len(), 1);
        let of_preview = |fact: &serde_json::Value| {
            fact["name"] == "Environment" && fact["value"] != "Production"
        };
        assert!(told[0]["facts"].as_array().unwrap().iter().any(of_preview), "{told:?}");

        // A person looks at one commit, and the stranger replaces it before it is built.
        let seen = change(&shop, "looks good");
        from_fork(&shop, &seen);
        tell(&shop, &seen, "stranger/shop", true).await;
        approve(&shop, &seen).await;
        let other = change(&shop, "something bad");
        from_fork(&shop, &other);
        world.finish().await;
        let deploy = last().await;
        assert_eq!((deploy.state, deploy.commit_sha), (DeployState::Failed, Some(seen.clone())));
        assert!(
            world.visit(ADDRESS, "/").await.map_or(true, |(status, _)| matches!(status, 404 | 502))
        );

        // The yes for the old commit is worth nothing any more.
        for commit in [None, Some(thief), Some(other)] {
            let answer = act(&world.cx, &world.team.owner, CreateDeploy::new(&copy, commit)).await;
            assert!(!matches!(answer, Ok(Outcome::Done { .. })));
        }
    }));
}

#[test]
fn closing_stops_a_build_and_removes_what_it_made() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let folder = &shop.app.folder;
        git(folder, &["checkout", "-q", "-B", "blue"]);
        let slow = format!("{SITE}RUN sleep 60\n");
        let commit = shop.app.push(&[("Dockerfile", &slow), ("www/index.html", "slow")]);
        let pull = Pull {
            number: 7,
            branch: "blue",
            commit: &commit,
            from: &shop.repo,
            open: true,
            at: None,
        };
        shop.send(pull_message("github", HOOK_SECRET, &shop.repo, &pull)).await;
        let (row, details) = preview(&shop).await;
        world.more.lock().unwrap().push(row.environment_id);
        for _ in 0..200 {
            world.work.look().await.unwrap();
            let all = deploys_of(&shop, &details.copy_id).await;
            if all.iter().any(|deploy| deploy.state == DeployState::Building) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        tell(&shop, &commit, &shop.repo, false).await;
        assert_eq!(left(&shop).await, ["", "", ""]);
        let all = deploys_of(&shop, &details.copy_id).await;
        assert_eq!(all.iter().map(|one| one.state).collect::<Vec<_>>(), [DeployState::Canceled]);
        shop.shows("/", "main").await;
    });
}

#[test]
fn a_late_message_does_not_bring_back_a_closed_preview() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let commit = change(&shop, "blue");
        let mut pull = Pull {
            number: 7,
            branch: "blue",
            commit: &commit,
            from: &shop.repo,
            open: true,
            at: Some("2026-12-31T00:00:01Z"),
        };
        let send = async |pull: &Pull<'_>| {
            let answer = shop.send(pull_message("github", HOOK_SECRET, &shop.repo, pull)).await;
            if let Some(environment) = previews::Entity::find()
                .one(world.cx.db.read())
                .await
                .unwrap()
                .map(|row| row.environment_id)
            {
                world.more.lock().unwrap().push(environment);
            }
            world.finish().await;
            answer.1["accepted"] == json!(true)
        };
        assert!(send(&pull).await);
        assert_eq!(preview(&shop).await.1.author.as_deref(), Some("ada"));
        assert_eq!(preview(&shop).await.1.from_repo.as_deref(), Some("acme/shop"));
        pull.open = false;
        pull.at = Some("2026-12-31T00:00:03Z");
        assert!(send(&pull).await);
        pull.open = true;
        pull.at = Some("2026-12-31T00:00:02Z");
        assert!(!send(&pull).await);
        assert_eq!(left(&shop).await, ["", "", ""]);
    });
}

/// The message about it never arrives, such as while Podnest is off.
#[test]
fn a_pull_request_that_closed_unnoticed_loses_its_preview() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let commit = change(&shop, "blue");
        let opened = async |at| {
            let from = &shop.repo;
            let pull =
                Pull { number: 7, branch: "blue", commit: &commit, from, open: true, at: Some(at) };
            let answer = shop.send(pull_message("github", HOOK_SECRET, &shop.repo, &pull)).await;
            assert_eq!(answer, (200, json!({ "accepted": true })));
            remember(&shop).await;
            world.finish().await;
        };
        let look = async || {
            shop.check("previews.pulls").await;
            preview(&shop).await.0.closed_at.is_none()
        };
        let says = |open, at| shop.host.pulls.lock().unwrap().insert(7, (open, at));
        opened("2026-12-31T00:00:02Z").await;
        shop.shows_at(ADDRESS, "/", "blue").await;

        // Only a clear answer counts.
        assert!(look().await, "not found");
        says(true, "2026-12-31T00:00:03Z");
        assert!(look().await, "still open");
        says(false, "2026-12-31T00:00:04Z");
        shop.host.down.store(true, Ordering::Relaxed);
        assert!(look().await, "host down");
        shop.host.down.store(false, Ordering::Relaxed);
        shop.host.refuses.store(true, Ordering::Relaxed);
        assert!(look().await, "access taken away");
        shop.host.refuses.store(false, Ordering::Relaxed);
        // The host's answer is older than the message that it is open again.
        opened("2026-12-31T00:00:05Z").await;
        assert!(look().await, "open again");
        shop.shows_at(ADDRESS, "/", "blue").await;

        says(false, "2026-12-31T00:00:06Z");
        assert!(!look().await);
        assert_eq!(left(&shop).await, ["", "", ""]);
        shop.shows("/", "main").await;
    });
}

/// One from a fork that nobody approved goes too.
#[test]
fn a_fork_that_closed_unnoticed_does_not_wait_for_ever() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let commit = change(&shop, "blue");
        from_fork(&shop, &commit);
        tell(&shop, &commit, "stranger/shop", true).await;
        shop.host.pulls.lock().unwrap().insert(7, (false, "2026-12-31T00:00:03Z"));
        shop.check("previews.pulls").await;
        assert!(preview(&shop).await.0.closed_at.is_some());
    });
}

/// The same name and number at a GitHub of their own is another pull request.
#[test]
fn a_public_repository_is_never_asked_for_at_another_github() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let commit = change(&shop, "blue");
        tell(&shop, &commit, &shop.repo, true).await;
        let copy = preview(&shop).await.1.copy_id;
        let tx = world.cx.db.begin_write().await.unwrap();
        sources::Entity::update_many()
            .col_expr(sources::Column::ConnectionId, Expr::value(None::<String>))
            .filter(sources::Column::ServiceId.eq(copy))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        shop.host.pulls.lock().unwrap().insert(7, (false, "2026-12-31T00:00:03Z"));
        shop.check("previews.pulls").await;
        assert!(preview(&shop).await.0.closed_at.is_none());
    });
}

#[test]
fn a_team_with_many_apps_asks_for_one_after_another() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let commit = change(&shop, "blue");
        tell(&shop, &commit, &shop.repo, true).await;
        let other = world.app("other").await;
        let mut row = preview(&shop).await.0;
        row.id = new_id("prv");
        row.service_id = other.id.clone();
        let tx = world.cx.db.begin_write().await.unwrap();
        previews::Entity::insert(row.into_active_model())
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // The second time takes the place of the first one.
        for _ in 0..2 {
            shop.order("previews.pulls").await;
        }
        let waiting = jobs::Entity::find()
            .filter(jobs::Column::State.eq(JobState::Waiting))
            .filter(jobs::Column::GroupKey.eq(format!("previews.pulls:{}", world.team.id)));
        let waiting = waiting.all(world.cx.db.read()).await.unwrap();
        let mut apps: Vec<_> = waiting
            .iter()
            .map(|job| job.payload.0["service_id"].as_str().unwrap().to_owned())
            .collect();
        apps.sort();
        let mut both = [shop.app.id.clone(), other.id.clone()];
        both.sort();
        assert_eq!(apps, both);
    });
}

#[test]
fn a_person_gets_the_preview_of_a_branch_while_previews_are_off() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        world.act(SetPreviews::of_pulls(shop.app.id.clone(), false)).await;
        let ask = async |branch: &str| {
            world.act(RequestPreview::of_branch(&shop.app.id, branch)).await;
            world.finish().await;
            refused(&world.cx, world.cx.db.read(), &shop.app.id).await.unwrap()
        };
        let [never] = ask("never-was").await.try_into().unwrap();
        assert_eq!(never.branch.as_deref(), Some("never-was"));
        assert!(never.reason.contains("no such branch"), "{}", never.reason);

        change(&shop, "blue one");
        assert_eq!(ask("blue").await, [never]);
        remember(&shop).await;
        shop.shows_at(OF_BRANCH, "/", "blue one").await;
        // It follows its branch, and ends with it.
        let two = change(&shop, "blue two");
        push(&shop, "blue", &two).await;
        shop.shows_at(OF_BRANCH, "/", "blue two").await;
        git(&shop.app.folder, &["checkout", "-q", "-f", "main"]);
        git(&shop.app.folder, &["branch", "-q", "-D", "blue"]);
        let message = deleted_message("github", HOOK_SECRET, &shop.repo, "blue");
        assert_eq!(shop.send(message).await.0, 200);
        shop.wait().await;
        assert!(preview(&shop).await.0.closed_at.is_some());
    });
}

#[test]
fn a_message_about_a_branch_is_only_a_hint() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = shop(&world, "github").await;
        // The main branch of the repository is the app's own, also if the app does not name it.
        shop.follow(|source| source.branch = None).await;
        want_branches(&shop, &[]).await;
        let main = git(&shop.app.folder, &["rev-parse", "main"]);
        push(&shop, "main", &main).await;
        push(&shop, "never-was", &main).await;
        shop.wait().await;
        assert!(all(&shop).await.is_empty());

        // The host does not answer for a while.
        let one = change(&shop, "blue one");
        // What is checked out in the folder is the main branch of the host.
        git(&shop.app.folder, &["checkout", "-q", "main"]);
        shop.host.down.store(true, std::sync::atomic::Ordering::Relaxed);
        push(&shop, "blue", &one).await;
        assert!(all(&shop).await.is_empty());
        shop.host.down.store(false, std::sync::atomic::Ordering::Relaxed);
        // What the host lists now counts, not the older commit in the message.
        let two = change(&shop, "blue two");
        git(&shop.app.folder, &["checkout", "-q", "main"]);
        shop.wait().await;
        remember(&shop).await;
        assert_eq!(preview(&shop).await.1.commit, two);

        // An unreachable host says nothing about which branches are gone.
        shop.host.down.store(true, std::sync::atomic::Ordering::Relaxed);
        let gone = deleted_message("github", HOOK_SECRET, &shop.repo, "blue");
        assert_eq!(shop.send(gone).await.0, 200);
        shop.wait().await;
        assert!(preview(&shop).await.0.closed_at.is_none());
    }));
}

/// Everything in a repository, as its host lists it.
fn list_branches(shop: &Shop<'_>, names: impl Iterator<Item = String>, commit: &str) {
    let mut names: Vec<_> = names.collect();
    names.sort();
    let lines: String = names.iter().map(|name| format!("{commit} refs/heads/{name}\n")).collect();
    let header = "# pack-refs with: peeled fully-peeled sorted \n";
    let folder = shop.app.folder.join(".git");
    fs::remove_dir_all(folder.join("refs/heads")).unwrap();
    fs::create_dir(folder.join("refs/heads")).unwrap();
    fs::write(folder.join("packed-refs"), format!("{header}{lines}")).unwrap();
}

#[test]
fn a_strange_list_of_branches_removes_nothing() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = shop(&world, "github").await;
        want_branches(&shop, &["blue", "main"]).await;
        let one = change(&shop, "blue one");
        git(&shop.app.folder, &["checkout", "-q", "main"]);
        push(&shop, "blue", &one).await;
        remember(&shop).await;
        let gone = async || {
            let gone = deleted_message("github", HOOK_SECRET, &shop.repo, "blue");
            assert_eq!(shop.send(gone).await.0, 200);
            world.finish().await;
            shop.wait().await;
            preview(&shop).await.0.closed_at.is_some()
        };
        // None at all, and more than Podnest reads.
        list_branches(&shop, [].into_iter(), &one);
        assert!(!gone().await);
        let many = |last: &str| {
            let filler = "a".repeat(200);
            (0..20_000).map(move |n| format!("{filler}{n:05}")).chain([last.to_owned()])
        };
        list_branches(&shop, many("main"), &one);
        assert!(!gone().await);

        // The app follows it itself now, so a copy is of no use.
        list_branches(&shop, ["main".to_owned(), "blue".to_owned()].into_iter(), &one);
        shop.follow(|source| source.branch = Some("blue".into())).await;
        assert!(gone().await);

        // An old Git server does not say which one is the main branch.
        shop.follow(|source| source.branch = None).await;
        git(&shop.app.folder, &["symbolic-ref", "HEAD", "refs/heads/nowhere"]);
        push(&shop, "main", &one).await;
        assert_eq!(all(&shop).await.len(), 1);
        assert!(preview(&shop).await.0.closed_at.is_some());
    }));
}

#[test]
fn many_made_up_branches_take_one_place() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = shop(&world, "github").await;
        want_branches(&shop, &[]).await;
        let main = git(&shop.app.folder, &["rev-parse", "main"]);
        for number in 0..100 {
            let message = shop.message(&format!("made-up-{number}"), &main);
            assert_eq!(shop.send(message).await.0, 200);
        }
        let looks = async || {
            let jobs = jobs::Entity::find().all(world.cx.db.read()).await.unwrap();
            jobs.iter().filter(|job| job.payload.0["handler"] == BRANCHES).count()
        };
        assert_eq!(looks().await, 1);
        world.finish().await;
        shop.wait().await;
        // One look for all of them, and four more for the case that the host is late.
        assert_eq!(looks().await, 5);
        assert!(all(&shop).await.is_empty());
    }));
}

#[test]
fn only_apps_that_a_pull_request_touches_get_a_preview() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let id = &shop.app.id;
        shop.follow(|source| source.watch_paths = vec!["www".into(), "Dockerfile".into()]).await;
        world.act(SetPreviews::of_touched(id, true)).await;
        let folder = &shop.app.folder;
        let none = async || {
            world.finish().await;
            all(&shop).await.is_empty()
        };
        let send = async |commit: &str| {
            let pull =
                Pull { number: 7, branch: "blue", commit, from: &shop.repo, open: true, at: None };
            let message = pull_message("github", HOOK_SECRET, &shop.repo, &pull);
            assert_eq!(shop.send(message).await, (200, json!({ "accepted": true })));
        };

        git(folder, &["checkout", "-q", "-B", "blue"]);
        let site = [("Dockerfile", SPY), ("www/index.html", "main")];
        let one = shop.app.push(&[&site[..], &[("api/index.js", "of another app")]].concat());
        // What others changed in the target meanwhile is not a change of the pull request.
        git(folder, &["checkout", "-q", "main"]);
        shop.app.push(&[("Dockerfile", SPY), ("www/index.html", "main two")]);
        git(folder, &["checkout", "-q", "blue"]);
        send(&one).await;
        assert!(none().await);

        // A commit can say so for itself.
        change(&shop, "quiet");
        git(folder, &["commit", "-q", "--amend", "-m", "Later [skip preview]"]);
        let quiet = git(folder, &["rev-parse", "HEAD"]);
        send(&quiet).await;
        assert!(none().await);

        // A later push that touches it brings the preview.
        let two = change(&shop, "blue two");
        send(&two).await;
        for _ in 0..50 {
            world.work.look().await.unwrap();
            if !all(&shop).await.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        remember(&shop).await;
        world.finish().await;
        shop.shows_at(ADDRESS, "/", "blue two").await;
    });
}

/// One preview too many is better than one that is missing.
#[test]
fn a_pull_request_that_cannot_be_compared_gets_its_preview() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        shop.follow(|source| source.watch_paths = vec!["www".into()]).await;
        world.act(SetPreviews::of_touched(&shop.app.id, true)).await;
        let commit = &"1".repeat(40);
        let pull =
            Pull { number: 7, branch: "blue", commit, from: &shop.repo, open: true, at: None };
        shop.send(pull_message("github", HOOK_SECRET, &shop.repo, &pull)).await;
        world.finish().await;
        assert!(all(&shop).await.is_empty(), "the host may not show the commit yet");
        shop.wait().await;
        remember(&shop).await;
        assert_eq!(preview(&shop).await.1.commit, *commit);
    });
}

#[test]
fn a_commit_that_says_no_is_not_built() {
    run(async {
        let world = World::new().await;
        let shop = shop(&world, "github").await;
        let say = |text: &str, message: &str| {
            change(&shop, text);
            git(&shop.app.folder, &["commit", "-q", "--amend", "--allow-empty", "-m", message]);
            git(&shop.app.folder, &["rev-parse", "HEAD"])
        };
        tell(&shop, &say("one", "One [skip ci]"), &shop.repo, true).await;
        let copy = preview(&shop).await.1.copy_id;
        assert!(deploys_of(&shop, &copy).await.is_empty());
        tell(&shop, &say("two", "Two"), &shop.repo, true).await;
        shop.shows_at(ADDRESS, "/", "two").await;
        tell(&shop, &say("three", "Three [Skip Preview]"), &shop.repo, true).await;
        assert_eq!(deploys_of(&shop, &copy).await.len(), 1);
        tell(&shop, &say("three", "Three"), &shop.repo, false).await;

        // A branch gets none either.
        world.act(SetPreviews::of_pulls(&shop.app.id, false)).await;
        want_branches(&shop, &[]).await;
        git(&shop.app.folder, &["checkout", "-q", "-B", "green"]);
        let quiet = say("green", "Green [skip preview]");
        push(&shop, "green", &quiet).await;
        assert!(all(&shop).await.iter().all(|row| row.closed_at.is_some()));
    });
}

#[test]
fn a_ready_image_runs_as_a_preview_until_nobody_asks_any_more() {
    run(async {
        let world = World::new().await;
        let registry = Registry::start().await;
        let app = world.image_app("shop", &registry.publish("shop:v1", "main")).await;
        app.deploy().await;
        registry.publish("shop:pr-7", "blue one");
        let ask = async || {
            let id = world.act(RequestPreview::of_image(&app.id, "pr-7", 7, Some(3))).await.id;
            world.finish().await;
            id
        };
        let id = ask().await;
        assert_eq!(world.visit(ADDRESS, "/").await.unwrap(), (200, "blue one".into()));
        // The same tag with a newer image.
        registry.publish("shop:pr-7", "blue two");
        world.team.clock.advance(Duration::from_secs(2 * 24 * 3600));
        assert_eq!(ask().await, id);
        assert_eq!(world.visit(ADDRESS, "/").await.unwrap(), (200, "blue two".into()));
        assert_eq!(app.visit("/").await.1, "main");

        let is_open = async |days: u64| {
            world.team.clock.advance(Duration::from_secs(days * 24 * 3600));
            look(&world.engine).await.unwrap();
            world.finish().await;
            let row = previews::Entity::find_by_id(&id).one(world.cx.db.read()).await;
            row.unwrap().unwrap().closed_at.is_none()
        };
        assert!(is_open(2).await);
        assert!(!is_open(1).await);
        let gone = world.visit(ADDRESS, "/").await;
        assert!(gone.map_or(true, |(status, _)| matches!(status, 404 | 502)));
        assert_eq!(app.visit("/").await.1, "main");
    });
}
