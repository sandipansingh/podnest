//! A push deploys: from the message of a Git host, through `web` and the queue, to a visitor's
//! answer. A stand-in takes the place of each host, and only gives out code for the right token.
//! They need Docker.

mod git_host;
mod world;

use std::{fs, sync::atomic::Ordering, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use git_host::{HOOK_SECRET, Shop, TOKEN, message};
use podnest_actions::areas::deploys::Rollback;
use podnest_db::{
    entities::{audit_events, deploys, jobs},
    kinds::{DeployState, DeployTrigger},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
    testing::both,
};
use serde_json::json;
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
    assert_eq!(shop.app.visit("/").await, (200, "version one".into()));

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
    // A push to another branch neither.
    let (status, answer) = shop.send(shop.message("next", &next)).await;
    assert_eq!((status, answer), (200, json!({ "accepted": false })));

    shop.pushed(&next).await;
    assert_eq!(shop.app.visit("/").await, (200, "version two".into()));
}

fn image_of(container: &str) -> String {
    docker(&["inspect", "-f", "{{.Image}}", container])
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
        assert_eq!(shop.app.visit("/").await, (200, "good".into()));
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
        assert_eq!(shop.app.visit("/").await, (200, "two".into()));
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
        assert_eq!(shop.app.visit("/").await, (200, "one".into()));
        shop.pushed(&two).await;
        assert_eq!(shop.deploys().await.len(), 2);
        assert_eq!(shop.app.visit("/").await, (200, "one".into()));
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
        assert_eq!(shop.app.visit("/").await, (200, "one".into()));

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
        assert_eq!(shop.app.visit("/").await, (200, "one".into()));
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
            assert_eq!(shop.app.visit("/").await, (200, "one".into()));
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
