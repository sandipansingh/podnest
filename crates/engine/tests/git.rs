//! A push deploys: from the message of a Git host, through `web` and the queue, to a visitor's
//! answer. A stand-in takes the place of each host, and only gives out code for the right token.
//! They need Docker.

mod git_host;
mod world;

use std::{fs, sync::atomic::Ordering, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use git_host::{HOOK_SECRET, Shop, TOKEN, message};
use podnest_actions::{
    Actor, LOCAL_SERVER, Outcome,
    areas::{
        deploys::Rollback,
        git::{PushJob, enqueue, webhooks::CreateWebhook},
    },
};
use podnest_db::{
    entities::{audit_events, connections, deploys, jobs},
    kinds::{DeployState, DeployTrigger, JobState},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use world::{World, docker, git, run};

async fn deploys_a_push(provider: &'static str) {
    let world = World::new().await;
    let shop = Shop::new(&world, provider).await;
    let commit = shop.app.push_text("version one");
    // The same message twice, as hosts do when an answer got lost.
    for _ in 0..2 {
        let answer = shop.send(shop.message("main", &commit)).await;
        assert_eq!(answer, (200, json!({ "accepted": true })));
    }
    world.finish().await;
    let all = shop.deploys().await;
    let [deploy] = &all[..] else { panic!("not one deploy: {all:?}") };
    let log = world.log(&deploy.id).await.join("\n");
    assert_eq!(deploy.state, DeployState::Ready, "{:?}\n{log}", deploy.reason);
    assert_eq!(deploy.trigger, DeployTrigger::Push);
    assert_eq!(deploy.commit_sha.as_deref(), Some(&*commit));
    assert_eq!(deploy.branch.as_deref(), Some("main"));
    shop.shows("/", "version one").await;

    // It also counts once if it comes again after the deploy.
    shop.pushed(&commit).await;
    assert_eq!(shop.deploys().await.len(), 1);

    // The token is nowhere to be seen.
    let kept = format!(
        "{log}\n{deploy:?}\n{}\n{}\n{}\n{:?}\n{:?}",
        docker(&["inspect", &deploy.id]),
        docker(&["history", "--no-trunc", &image_of(&deploy.id)]),
        docker(&["exec", &deploy.id, "sh", "-c", "env; ls -aR /app; cat /app/Dockerfile"]),
        jobs::Entity::find().all(world.cx.db.read()).await.unwrap(),
        audit_events::Entity::find().all(world.cx.db.read()).await.unwrap(),
    );
    let encoded = BASE64_STANDARD.encode(format!("git:{TOKEN}"));
    for secret in [TOKEN, HOOK_SECRET, &encoded] {
        assert!(!kept.contains(secret), "{secret} is in: {kept}");
    }

    // Someone else's message changes nothing.
    let next = shop.app.push_text("version two");
    let forged = message(provider, "a guess", &shop.repo, "main", &next);
    let (status, answer) = shop.send(forged).await;
    assert_eq!((status, &answer["error"]["code"]), (400, &json!("invalid")), "{answer}");
    world.finish().await;
    assert_eq!(shop.deploys().await.len(), 1);
    // A push to another branch neither. Two hosts tell about several branches in one message, so
    // there Podnest looks at the service's own branch as well.
    let several = ["azure_devops", "bitbucket"].contains(&provider);
    let (status, answer) = shop.send(shop.message("next", &next)).await;
    assert_eq!((status, answer), (200, json!({ "accepted": several })));

    shop.pushed(&next).await;
    let all = shop.deploys().await;
    let last = all.last().unwrap();
    let log = world.log(&last.id).await.join("\n");
    assert_eq!((all.len(), last.state), (2, DeployState::Ready), "{all:?}\n{log}");
    shop.shows("/", "version two").await;
}

fn image_of(container: &str) -> String {
    docker(&["inspect", "-f", "{{.Image}}", container])
}

/// Creates the webhook of `acme/shop`, and returns what the host was told and the job's end.
async fn makes_a_webhook(
    provider: &'static str,
    refused: bool,
) -> (Vec<(String, Value)>, JobState) {
    let mut world = World::new().await;
    world.has_dashboard();
    let shop = Shop::new(&world, provider).await;
    shop.host.refuses.store(refused, Ordering::Relaxed);
    let row = connections::Entity::find().one(world.cx.db.read()).await.unwrap().unwrap();
    let action = CreateWebhook { connection_id: row.id.clone(), repo: shop.repo.clone() };
    let done = podnest_actions::run(&world.cx, &Actor::system("test"), action).await.unwrap();
    let Outcome::Done { value, .. } = done else { panic!("it waits") };
    world.finish().await;
    let job = jobs::Entity::find_by_id(&value.job_id).one(world.cx.db.read()).await;
    let job = job.unwrap().unwrap();
    assert!(!format!("{job:?}").contains(HOOK_SECRET), "{job:?}");
    let told = shop.host.comments.lock().unwrap().clone();
    for (_, body) in &told {
        assert!(body.to_string().contains(&format!("/api/v1/hooks/git/{}", row.id)), "{body}");
        assert!(body.to_string().contains(HOOK_SECRET), "{body}");
    }
    (told, job.state)
}

#[test]
fn a_webhook_is_created_at_the_host() {
    run(async {
        let (told, end) = makes_a_webhook("gitlab", false).await;
        assert_eq!((&*told[0].0, end), ("POST /api/v4/projects/acme%2Fshop/hooks", JobState::Done));
        let (told, end) = makes_a_webhook("gitea", false).await;
        assert_eq!((&*told[0].0, end), ("POST /api/v1/repos/acme/shop/hooks", JobState::Done));
        let (told, end) = makes_a_webhook("forgejo", true).await;
        assert_eq!((told.len(), end), (0, JobState::Failed));
    });
}

#[test]
fn github_deploys_a_push() {
    run(deploys_a_push("github"));
}

#[test]
fn any_git_address_deploys_a_push() {
    run(deploys_a_push("plain"));
}

#[test]
fn gitlab_deploys_a_push() {
    run(deploys_a_push("gitlab"));
}

#[test]
fn gitea_deploys_a_push() {
    run(deploys_a_push("gitea"));
}

#[test]
fn forgejo_deploys_a_push() {
    run(deploys_a_push("forgejo"));
}

#[test]
fn azure_devops_deploys_a_push() {
    run(deploys_a_push("azure_devops"));
}

#[test]
fn bitbucket_deploys_a_push() {
    run(deploys_a_push("bitbucket"));
}

/// So that a new Git host cannot come without its own test here.
#[test]
fn every_git_host_is_tested() {
    let mut all: Vec<_> = podnest_integrations::all()
        .into_iter()
        .filter(|provider| provider.kind == podnest_integrations::Kind::Git)
        .map(|provider| provider.id)
        .collect();
    all.sort_unstable();
    let tested = ["azure_devops", "bitbucket", "forgejo", "gitea", "github", "gitlab", "plain"];
    assert_eq!(all, tested);
}

#[test]
fn a_commit_that_is_not_on_the_branch_is_never_deployed() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = Shop::new(&world, "github").await;
        let good = shop.app.push_text("good");
        shop.pushed(&good).await;
        git(&shop.app.folder, &["checkout", "-q", "-b", "next"]);
        let other = shop.app.push_text("not on main");
        // The signature is right, but the message says something that the host does not.
        shop.pushed(&other).await;
        shop.wait().await;
        let all: Vec<_> = shop.deploys().await.into_iter().filter_map(|d| d.commit_sha).collect();
        assert_eq!(all, [good]);
        shop.shows("/", "good").await;
    }));
}

#[test]
fn messages_in_the_wrong_order_end_with_the_newest_commit() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let one = shop.app.push_text("one");
        let two = shop.app.push_text("two");
        shop.pushed(&two).await;
        shop.pushed(&one).await;
        shop.wait().await;
        shop.shows("/", "two").await;
        assert_eq!(shop.deploys().await.len(), 1);
    });
}

#[test]
fn a_message_that_comes_again_does_not_undo_a_rollback() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let one = shop.app.push_text("one");
        shop.pushed(&one).await;
        let first = shop.deploys().await[0].id.clone();
        let two = shop.app.push_text("two");
        shop.pushed(&two).await;
        world.act(Rollback { deploy_id: first }).await;
        world.finish().await;
        shop.shows("/", "one").await;
        shop.pushed(&two).await;
        assert_eq!(shop.deploys().await.len(), 2);
        shop.shows("/", "one").await;
    });
}

#[test]
fn a_host_that_is_down_is_asked_again() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let commit = shop.app.push_text("one");
        shop.host.down.store(true, Ordering::Relaxed);
        shop.pushed(&commit).await;
        assert_eq!(shop.deploys().await.len(), 0);
        shop.host.down.store(false, Ordering::Relaxed);
        shop.wait().await;
        shop.shows("/", "one").await;

        // If it stays down, the person sees a failed deploy with the reason.
        let commit = shop.app.push_text("two");
        shop.host.down.store(true, Ordering::Relaxed);
        shop.pushed(&commit).await;
        shop.wait().await;
        let all = shop.deploys().await;
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[1].state, DeployState::Failed);
        assert_eq!(all[1].commit_sha, Some(commit));
        let reason = all[1].reason.as_deref().unwrap();
        assert!(reason.contains("GitHub") && !reason.contains(TOKEN), "{reason}");
        shop.shows("/", "one").await;
    });
}

#[test]
fn a_push_while_podnest_was_off_is_found() {
    run(async {
        let mut world = World::new().await;
        let (id, folder) = {
            let shop = Shop::new(&world, "github").await;
            shop.app.push_text("one");
            // Nobody has deployed it yet, so Podnest does not start by itself.
            world.finish().await;
            assert_eq!(shop.deploys().await.len(), 0);
            shop.app.deploy().await;
            shop.shows("/", "one").await;
            (shop.app.id.clone(), shop.app.folder.clone())
        };
        fs::write(folder.join("www/index.html"), "two").unwrap();
        git(&folder, &["commit", "-qam", "while it was off"]);
        world.restart_engine();
        // The look itself only saves jobs, so wait for them.
        for _ in 0..100 {
            world.finish().await;
            if world.visit("shop.apps.test", "/").await.unwrap().1 == "two" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(world.visit("shop.apps.test", "/").await.unwrap(), (200, "two".into()));
        let rows = deploys::Entity::find().filter(deploys::Column::ServiceId.eq(id));
        let rows = rows.order_by_desc(deploys::Column::Number).all(world.cx.db.read()).await;
        let rows = rows.unwrap();
        assert_eq!((rows.len(), rows[0].trigger), (2, DeployTrigger::Push));
    });
}

#[test]
fn a_message_that_comes_again_does_not_undo_what_a_person_chose() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let one = shop.app.push_text("one");
        shop.app.deploy().await;
        let two = shop.app.push_text("two");
        shop.app.deploy().await;
        shop.app.deploy_commit(&one).await;
        shop.pushed(&two).await;
        assert_eq!(shop.deploys().await.len(), 3);
        shop.shows("/", "one").await;

        // A forced push back to an earlier commit is a new choice, though.
        let three = shop.app.push_text("three");
        shop.pushed(&three).await;
        shop.shows("/", "three").await;
        git(&shop.app.folder, &["reset", "-q", "--hard", &two]);
        shop.pushed(&two).await;
        shop.shows("/", "two").await;
    });
}

#[test]
fn one_push_to_several_branches_deploys_all_of_them() {
    run(async {
        for provider in ["azure_devops", "bitbucket"] {
            let world = World::new().await;
            let shop = Shop::new(&world, provider).await;
            shop.app.push_text("one");
            shop.app.deploy().await;
            // The message names another branch first.
            let two = shop.app.push_text("two");
            shop.send(shop.message("next", &two)).await;
            world.finish().await;
            shop.shows("/", "two").await;
        }
    });
}

/// A second private repository at the same host, and a submodule of the shop that leads there.
fn payroll(shop: &Shop) -> String {
    let private = shop.app.folder.parent().unwrap().join("payroll");
    fs::create_dir(&private).unwrap();
    fs::write(private.join("index.html"), "from the submodule").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["commit", "-qm", "x"]] {
        git(&private, args);
    }
    git(&private, &["rev-parse", "HEAD"])
}

async fn deploy_with(shop: &Shop<'_>, submodule: &str, url: &str) -> deploys::Model {
    let modules = format!("[submodule \"p\"]\n\tpath = www/p\n\turl = {url}\n");
    let index = ("www/index.html", "one");
    shop.app.push(&[("Dockerfile", world::SITE), index, (".gitmodules", &modules)]);
    let link = format!("160000,{submodule},www/p");
    git(&shop.app.folder, &["update-index", "--add", "--cacheinfo", &link]);
    git(&shop.app.folder, &["commit", "-qm", "a submodule"]);
    shop.pushed(&git(&shop.app.folder, &["rev-parse", "HEAD"])).await;
    shop.deploys().await.pop().unwrap()
}

#[test]
fn a_submodule_never_gets_the_token() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "gitlab").await;
        let commit = payroll(&shop);
        let address = &shop.host.address;
        // The second one could use a key of the server.
        for url in [format!("{address}/acme/payroll.git"), "ssh://git@127.0.0.1/payroll".into()] {
            let deploy = deploy_with(&shop, &commit, &url).await;
            let reason = deploy.reason.unwrap_or_default();
            assert_eq!(deploy.state, DeployState::Failed, "{url}");
            assert!(reason.contains("submodule") && reason.contains("public"), "{reason}");
            assert!(!reason.contains(TOKEN), "{reason}");
        }
        let deploy = deploy_with(&shop, &commit, &format!("{address}/public/payroll.git")).await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        shop.shows("/p/", "from the submodule").await;
    });
}

#[test]
fn a_private_submodule_that_a_person_named_is_deployed() {
    run(async {
        for provider in ["azure_devops", "bitbucket", "forgejo", "gitea", "github", "gitlab"] {
            let world = World::new().await;
            let shop = Shop::new(&world, provider).await;
            let commit = payroll(&shop);
            let folder = if provider == "azure_devops" { "acme/_git" } else { "acme" };
            let url = format!("{}/{folder}/payroll", shop.host.address);
            let named = |repo: &str| json!([{ "repo": repo, "connection_id": shop.connection }]);

            shop.app.set("submodules", named("acme/other")).await;
            let deploy = deploy_with(&shop, &commit, &url).await;
            assert_eq!(deploy.state, DeployState::Failed, "{provider}");

            shop.app.set("submodules", named("acme/payroll")).await;
            // GitHub has no sign-in for it, so the server builds the app.
            shop.app.set("build_on", json!("github")).await;
            let deploy = deploy_with(&shop, &commit, &url).await;
            let log = world.log(&deploy.id).await.join("\n");
            assert_eq!(deploy.state, DeployState::Ready, "{provider}: {:?}", deploy.reason);
            assert!(log.contains("private submodules") && !log.contains(TOKEN), "{log}");
            shop.shows("/p/", "from the submodule").await;

            // Taking the name back counts from the next deploy on.
            shop.app.set("submodules", json!([])).await;
            shop.app.set("build_on", json!("server")).await;
            let deploy = deploy_with(&shop, &commit, &format!("{url}.git")).await;
            assert_eq!(deploy.state, DeployState::Failed, "{provider}");
        }
    });
}

#[test]
fn a_new_tag_deploys_at_every_host() {
    run(async {
        for provider in
            ["azure_devops", "bitbucket", "forgejo", "gitea", "github", "gitlab", "plain"]
        {
            let world = World::new().await;
            let shop = Shop::new(&world, provider).await;
            shop.follow(|source| {
                source.branch = None;
                source.tag_pattern = Some("v*".into());
            })
            .await;
            let one = shop.app.push_text("one");
            shop.send(shop.message("main", &one)).await;
            world.finish().await;
            assert_eq!(shop.deploys().await.len(), 0, "{provider}: a push without a tag");
            shop.tagged("other").await;
            assert_eq!(shop.deploys().await.len(), 0, "{provider}: a tag that does not fit");
            shop.tagged("v1.9").await;
            let all = shop.deploys().await;
            assert_eq!(all.len(), 1, "{provider}");
            assert_eq!(all[0].state, DeployState::Ready, "{provider}: {:?}", all[0].reason);
            assert_eq!(all[0].commit_sha, Some(one), "{provider}");
            assert_eq!(all[0].branch.as_deref(), Some("v1.9"), "{provider}");
            shop.shows("/", "one").await;
        }
    });
}

#[test]
fn the_highest_version_is_what_deploys() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        shop.follow(|source| {
            source.branch = None;
            source.tag_pattern = Some("v*".into());
        })
        .await;
        shop.app.push_text("nine");
        shop.tagged("v1.9").await;
        shop.app.push_text("ten");
        shop.tagged("v1.10").await;
        shop.shows("/", "ten").await;
        // A fix for an older version, and a trial before a version that is out already.
        shop.app.push_text("a fix");
        shop.tagged("v1.9.1").await;
        shop.app.push_text("a trial");
        shop.tagged("v1.10-rc1").await;
        shop.wait().await;
        assert_eq!(shop.deploys().await.len(), 2);
        shop.shows("/", "ten").await;

        // A person who presses Deploy gets the same, and not the newest commit of the branch.
        shop.app.deploy().await;
        let last = shop.deploys().await.pop().unwrap();
        assert_eq!(last.branch.as_deref(), Some("v1.10"));
        shop.shows("/", "ten").await;
    });
}

#[test]
fn a_tag_has_to_be_on_the_branch_if_there_is_one() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        shop.follow(|source| source.tag_pattern = Some("v*".into())).await;
        let one = shop.app.push_text("one");
        shop.tagged("v1").await;
        git(&shop.app.folder, &["checkout", "-q", "-b", "next"]);
        shop.app.push_text("not on main");
        shop.tagged("v2").await;
        shop.wait().await;
        let all: Vec<_> = shop.deploys().await.into_iter().filter_map(|d| d.commit_sha).collect();
        assert_eq!(all, [one]);
        shop.shows("/", "one").await;
    });
}

#[test]
fn an_app_that_is_deployed_by_hand_ignores_pushes() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        shop.pushed(&shop.app.push_text("one")).await;
        shop.shows("/", "one").await;
        shop.app.set("deploy_by_hand", json!(true)).await;
        let answer = shop.send(shop.message("main", &shop.app.push_text("two"))).await;
        assert_eq!(answer, (200, json!({ "accepted": false })));
        shop.wait().await;
        assert_eq!(shop.deploys().await.len(), 1);
        // A person still gets the newest commit.
        shop.app.deploy().await;
        shop.shows("/", "two").await;
        // One that was pushed just before, and waits.
        shop.app.set("deploy_by_hand", json!(false)).await;
        shop.app.push_text("three");
        let push = PushJob { service_id: shop.app.id.clone(), ..Default::default() };
        let tx = world.cx.db.begin_write().await.unwrap();
        enqueue(&tx, LOCAL_SERVER, &push, world.cx.clock.now_ms()).await.unwrap();
        tx.commit().await.unwrap();
        shop.app.set("deploy_by_hand", json!(true)).await;
        shop.wait().await;
        assert_eq!(shop.deploys().await.len(), 2);
        shop.app.set("deploy_by_hand", json!(false)).await;
        shop.pushed(&shop.app.push_text("four")).await;
        shop.shows("/", "four").await;
    });
}

#[test]
fn only_changes_in_the_chosen_folders_deploy() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        shop.follow(|source| source.watch_paths = vec!["/www".into(), "!/www/notes".into()]).await;
        let push = |page: &str, others: &[(&str, &str)]| {
            let site = [("Dockerfile", world::SITE), ("www/index.html", page)];
            shop.app.push(&[&site[..], others].concat())
        };
        // The first one always deploys.
        shop.pushed(&push("one", &[])).await;
        shop.shows("/", "one").await;
        for other in ["README.md", "www/notes/today.md", "www2/index.html"] {
            shop.pushed(&push("one", &[(other, "nothing for visitors")])).await;
        }
        shop.wait().await;
        assert_eq!(shop.deploys().await.len(), 1);
        // All commits since the live version count, and not only the newest.
        push("two", &[]);
        shop.pushed(&push("two", &[("README.md", "more")])).await;
        shop.shows("/", "two").await;
        assert_eq!(shop.deploys().await.len(), 2);
        // A person decides for themselves.
        push("two", &[("README.md", "even more")]);
        shop.app.deploy().await;
        assert_eq!(shop.deploys().await.len(), 3);
    });
}

#[test]
fn every_git_host_shows_how_a_deploy_went() {
    run(async {
        // Where the state is in the message of each host, and its words for good and bad.
        for (provider, good, bad) in [
            ("azure_devops", "succeeded", "failed"),
            ("bitbucket", "SUCCESSFUL", "FAILED"),
            ("forgejo", "success", "failure"),
            ("gitea", "success", "failure"),
            ("github", "success", "failure"),
            ("gitlab", "success", "failed"),
        ] {
            let world = World::new().await;
            let shop = Shop::new(&world, provider).await;
            let last = || shop.host.statuses.lock().unwrap().last().cloned().unwrap();
            let commit = shop.app.push_text("one");
            shop.pushed(&commit).await;
            let (path, body) = last();
            assert!(path.contains(&commit), "{provider}: {path}");
            assert_eq!(body["state"], good, "{provider}: {body}");
            assert!(body.to_string().contains("shop"), "{provider}: {body}");

            let commit = shop.app.push(&[("Dockerfile", "FROM scratch\nCOPY nothing /\n")]);
            shop.pushed(&commit).await;
            let (path, body) = last();
            assert!(path.contains(&commit), "{provider}: {path}");
            assert_eq!(body["state"], bad, "{provider}: {body}");
            // Anyone can read a public repository.
            let reason = shop.deploys().await.pop().unwrap().reason.unwrap();
            assert!(!body.to_string().contains(&reason), "{provider}: {body}");
        }
    });
}

#[test]
fn a_host_that_refuses_the_state_does_not_hold_up_a_deploy() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        shop.host.refuses.store(true, Ordering::Relaxed);
        shop.pushed(&shop.app.push_text("one")).await;
        assert_eq!(shop.deploys().await[0].state, DeployState::Ready);
        shop.shows("/", "one").await;
        assert_eq!(shop.host.statuses.lock().unwrap().len(), 0);
        // It is told again later.
        shop.host.refuses.store(false, Ordering::Relaxed);
        shop.wait().await;
        assert_eq!(shop.host.statuses.lock().unwrap().last().unwrap().1["state"], "success");
    });
}

async fn a_commit_can_say_that_it_is_not_deployed(provider: &'static str) {
    let world = World::new().await;
    let shop = Shop::new(&world, provider).await;
    let says = |page: &str, message: &str| {
        shop.app.push_text(page);
        git(&shop.app.folder, &["commit", "-q", "--amend", "-m", message]);
        git(&shop.app.folder, &["rev-parse", "HEAD"])
    };
    // The first one always deploys.
    shop.pushed(&says("one", "Begin [skip ci]")).await;
    shop.shows("/", "one").await;
    shop.pushed(&says("two", "Fix a word [skip ci]")).await;
    shop.pushed(&says("two b", "Fix a word [no ci]")).await;
    shop.pushed(&says("two c", "Fix a word [skip cd]")).await;
    shop.pushed(&says("three", "Fix a word\n\nNot now: [Skip Deploy]")).await;
    // The search for missed pushes does not bring it back.
    let tx = world.cx.db.begin_write().await.unwrap();
    let missed = PushJob { service_id: shop.app.id.clone(), ..Default::default() };
    enqueue(&tx, LOCAL_SERVER, &missed, world.cx.clock.now_ms()).await.unwrap();
    tx.commit().await.unwrap();
    world.finish().await;
    assert_eq!(shop.deploys().await.len(), 1);
    // A person decides for themselves.
    shop.app.deploy().await;
    shop.shows("/", "three").await;
    assert_eq!(shop.deploys().await.len(), 2);
    // Only the newest commit counts.
    says("four", "Not yet [skip ci]");
    shop.pushed(&says("five", "Now skip deploy is over")).await;
    shop.shows("/", "five").await;
    assert_eq!(shop.deploys().await.len(), 3);
}

#[test]
fn a_commit_that_says_no_does_not_hold_up_the_push_before_it() {
    run(async {
        let world = World::new().await;
        let shop = Shop::new(&world, "github").await;
        let says = |page: &str, message: &str| {
            shop.app.push_text(page);
            git(&shop.app.folder, &["commit", "-q", "--amend", "-m", message]);
            git(&shop.app.folder, &["rev-parse", "HEAD"])
        };
        let tell = async |commit: &str| {
            assert_eq!(shop.send(shop.message("main", commit)).await.0, 200);
        };
        let old = says("old", "Before Podnest");
        shop.pushed(&says("one", "One")).await;
        // Both pushes are there before Podnest looks.
        let two = says("two", "Two");
        tell(&two).await;
        tell(&says("three", "Three [skip ci]")).await;
        world.finish().await;
        shop.shows("/", "two").await;
        assert_eq!(shop.deploys().await.len(), 2);
        // An old message that comes again does not bring back a version from before.
        shop.pushed(&old).await;
        // In one push, the newest commit speaks for all.
        says("four", "Four");
        shop.pushed(&says("five", "Five [skip ci]")).await;
        assert_eq!(shop.deploys().await.len(), 2);
    });
}

#[test]
fn a_commit_at_github_can_say_that_it_is_not_deployed() {
    run(a_commit_can_say_that_it_is_not_deployed("github"));
}

#[test]
fn a_commit_at_bitbucket_can_say_that_it_is_not_deployed() {
    run(a_commit_can_say_that_it_is_not_deployed("bitbucket"));
}

#[test]
fn visitors_see_a_picture_that_is_in_git_lfs() {
    run(async {
        for provider in ["azure_devops", "bitbucket", "forgejo", "gitea", "github", "gitlab"] {
            let world = World::new().await;
            let shop = Shop::new(&world, provider).await;
            let id = hex::encode(Sha256::digest("a picture"));
            let store = shop.app.folder.parent().unwrap().join("lfs");
            fs::create_dir(&store).unwrap();
            fs::write(store.join(&id), "a picture").unwrap();
            let pointer =
                format!("version https://git-lfs.github.com/spec/v1\noid sha256:{id}\nsize 9\n");
            // GitHub's machine would get only the pointer.
            shop.app.set("build_on", json!("github")).await;
            let commit = shop.app.push(&[
                ("Dockerfile", world::SITE),
                ("www/index.html", "one"),
                ("www/a.png", &pointer),
                (".gitattributes", "*.png filter=lfs\n"),
            ]);
            shop.pushed(&commit).await;
            let deploy = shop.deploys().await.pop().unwrap();
            let log = world.log(&deploy.id).await.join("\n");
            assert_eq!(deploy.state, DeployState::Ready, "{provider}: {:?}\n{log}", deploy.reason);
            assert!(log.contains("Got 1 file from Git LFS") && !log.contains(TOKEN), "{log}");
            shop.shows("/a.png", "a picture").await;
        }
    });
}

async fn another_repository_of_the_same_name_is_not_deployed(provider: &'static str) {
    let world = World::new().await;
    let shop = Shop::new(&world, provider).await;
    // An install that could not ask for the number before goes on as it did.
    shop.host.number.store(0, Ordering::Relaxed);
    shop.pushed(&shop.app.push_text("version one")).await;
    shop.shows("/", "version one").await;
    shop.host.number.store(1, Ordering::Relaxed);
    shop.pushed(&shop.app.push_text("version two")).await;
    shop.shows("/", "version two").await;

    for number in [2, 0] {
        // Or the host does not say any more which one it is.
        shop.host.number.store(number, Ordering::Relaxed);
        let commit = shop.app.push_text(&format!("from somebody else {number}"));
        shop.send(shop.message("main", &commit)).await;
        world.finish().await;
        shop.wait().await;
        shop.check("git.missed").await;
        let last = shop.deploys().await.pop().unwrap();
        assert!(last.commit_sha.as_deref() != Some(&*commit) || last.state == DeployState::Failed);
        shop.shows("/", "version two").await;
        if number == 2 {
            let reason = last.reason.unwrap_or_default();
            assert!(reason.contains("another repository"), "{reason}");
        }
    }

    // A person who chooses it again means this one.
    shop.host.number.store(2, Ordering::Relaxed);
    shop.follow(|source| source.repo = Some("acme/other".into())).await;
    shop.follow(|source| source.repo = Some("acme/shop".into())).await;
    shop.pushed(&shop.app.push_text("version three")).await;
    shop.shows("/", "version three").await;
}

#[test]
fn another_repository_of_the_same_name_at_github() {
    run(another_repository_of_the_same_name_is_not_deployed("github"));
}

#[test]
fn another_repository_of_the_same_name_at_gitlab() {
    run(another_repository_of_the_same_name_is_not_deployed("gitlab"));
}

#[test]
fn another_repository_of_the_same_name_at_gitea() {
    run(another_repository_of_the_same_name_is_not_deployed("gitea"));
}

#[test]
fn another_repository_of_the_same_name_at_bitbucket() {
    run(another_repository_of_the_same_name_is_not_deployed("bitbucket"));
}

#[test]
fn another_repository_of_the_same_name_at_azure() {
    run(another_repository_of_the_same_name_is_not_deployed("azure_devops"));
}
