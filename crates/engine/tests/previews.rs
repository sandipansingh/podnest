//! A pull request gets a copy of the app: from the message of a Git host, through `web` and the
//! queue, to a visitor's answer, and until nothing of it is left on the server. They need Docker.

mod git_host;
mod world;

use std::fs;

use git_host::{HOOK_SECRET, Pull, Shop, TOKEN, pull_message};
use podnest_actions::{
    Outcome,
    areas::{
        deploys::CreateDeploy,
        env_vars::CreateEnvVar,
        previews::{ApprovePreview, Details, SetPreviews, all_details},
    },
    run as act,
};
use podnest_core::Secret;
use podnest_db::{
    entities::{deploys, environments, previews},
    kinds::{DeployState, ScopeType},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use serde_json::json;
use world::{SITE, World, docker, git, run};

const ADDRESS: &str = "shop-pr-7.apps.test";

/// Shows what a build can see.
const SPY: &str = "FROM busybox:1.37\nARG OF_TEAM\nARG OF_APP\nCOPY . /app\n\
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
    world.act(SetPreviews { service_id: shop.app.id.clone(), on: true }).await;
    shop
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

async fn follows_its_pull_request(provider: &'static str) {
    let world = World::new().await;
    let shop = shop(&world, provider).await;
    let own = shop.repo.clone();

    let one = change(&shop, "blue one");
    tell(&shop, &one, &own, true).await;
    shop.shows_at(ADDRESS, "/", "blue one").await;
    shop.shows("/", "main").await;
    // The code is as trusted as the app itself, so it gets the same.
    let env = visit(&shop, "/run.txt").await.1;
    assert!(env.contains("OF_APP=app-hunter2") && env.contains("OF_TEAM=team-hunter2"), "{env}");

    let two = change(&shop, "blue two");
    tell(&shop, &two, &own, true).await;
    shop.shows_at(ADDRESS, "/", "blue two").await;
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

    // Opened again, it is back at the same address.
    tell(&shop, &two, &own, true).await;
    shop.shows_at(ADDRESS, "/", "blue two").await;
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
