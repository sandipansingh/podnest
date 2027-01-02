//! An app that waits for its tests: a push only deploys after the tests of its commit passed. A
//! stand-in takes the place of GitHub. They need Docker.

mod git_host;
mod world;

use std::{sync::atomic::Ordering, time::Duration};

use git_host::Shop;
use podnest_actions::areas::deploy_waits::{
    Held, HeldState, SetDeployWait, apps::SetAppsBefore, held,
};
use podnest_db::{
    entities::jobs,
    kinds::{DeployState, DeployTrigger, JobState},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use world::{World, git, run};

/// The app is live with "one", and waits for its tests from then on.
async fn waiting<'a>(world: &'a World, without_tests: bool) -> Shop<'a> {
    let shop = Shop::new(world, "github").await;
    shop.app.push_text("one");
    shop.app.deploy().await;
    let service_id = shop.app.id.clone();
    world.act(SetDeployWait { service_id, on: true, without_tests }).await;
    shop
}

async fn held_of(shop: &Shop<'_>) -> Option<Held> {
    held(shop.world.cx.db.read(), &shop.app.id).await.unwrap()
}

async fn minutes(shop: &Shop<'_>, minutes: u64) {
    for _ in 0..minutes {
        shop.world.team.clock.advance(Duration::from_secs(60));
        shop.world.finish().await;
    }
}

async fn looks_no_more(shop: &Shop<'_>) {
    let jobs = jobs::Entity::find().filter(jobs::Column::State.eq(JobState::Waiting));
    let jobs = jobs.all(shop.world.cx.db.read()).await.unwrap();
    assert!(jobs.iter().all(|job| job.payload.0["handler"] != "git.push"), "{jobs:?}");
}

fn names(held: &Held) -> Vec<&str> {
    held.tests.iter().map(|test| &*test.name).collect()
}

#[test]
fn a_push_goes_live_after_its_tests_passed() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let shop = waiting(&world, false).await;
        let two = shop.app.push_text("two");
        // GitHub needs a moment until it shows the tests.
        shop.pushed(&two).await;
        assert_eq!(shop.deploys().await.len(), 1);
        shop.host.tests.say(&two, &[("style", "success"), ("unit", "")]);
        minutes(&shop, 1).await;
        let waits = held_of(&shop).await.unwrap();
        assert_eq!((waits.state, names(&waits)), (HeldState::Running, vec!["unit"]));
        assert_eq!((&waits.commit, waits.message.as_deref()), (&two, Some("from the push")));
        assert_eq!(shop.deploys().await.len(), 1);
        shop.shows("/", "one").await;

        shop.host.tests.say(&two, &[("style", "success"), ("unit", "success")]);
        minutes(&shop, 2).await;
        shop.shows("/", "two").await;
        let all = shop.deploys().await;
        assert_eq!((all.len(), all[1].trigger), (2, DeployTrigger::Push));
        assert_eq!(held_of(&shop).await, None);
        minutes(&shop, 5).await;
        assert_eq!(shop.deploys().await.len(), 2);
    }));
}

#[test]
fn a_failed_test_stops_the_deploy_until_it_passes() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, true).await;
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("style", ""), ("unit", "failure")]);
        shop.pushed(&two).await;
        minutes(&shop, 10).await;
        let waits = held_of(&shop).await.unwrap();
        assert_eq!((waits.state, names(&waits)), (HeldState::Failed, vec!["unit"]));
        assert_eq!(waits.tests[0].url.as_deref(), Some("https://github.test/unit"));
        assert_eq!(shop.deploys().await.len(), 1);

        // Somebody runs the failed test again.
        shop.host.tests.say(&two, &[("style", "success"), ("unit", "")]);
        minutes(&shop, 1).await;
        assert_eq!(held_of(&shop).await.unwrap().state, HeldState::Running);
        shop.host.tests.say(&two, &[("style", "success"), ("unit", "success")]);
        minutes(&shop, 2).await;
        shop.shows("/", "two").await;
    });
}

#[test]
fn a_newer_push_takes_the_place_of_the_one_that_waits() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, false).await;
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("unit", "")]);
        shop.pushed(&two).await;
        let three = shop.app.push_text("three");
        shop.host.tests.say(&three, &[("unit", "")]);
        shop.pushed(&three).await;
        // Too late: nobody wants this one any more.
        shop.host.tests.say(&two, &[("unit", "success")]);
        minutes(&shop, 2).await;
        assert_eq!(held_of(&shop).await.unwrap().commit, three);
        assert_eq!(shop.deploys().await.len(), 1);
        shop.host.tests.say(&three, &[("unit", "success")]);
        minutes(&shop, 2).await;
        shop.shows("/", "three").await;
        assert_eq!(shop.deploys().await.len(), 2);
    });
}

#[test]
fn a_commit_without_tests_does_what_the_app_says() {
    run(async {
        for without_tests in [false, true] {
            let world = World::new().await;
            let shop = waiting(&world, without_tests).await;
            let two = shop.app.push_text("two");
            shop.pushed(&two).await;
            minutes(&shop, 2).await;
            assert_eq!(shop.deploys().await.len(), 1);
            minutes(&shop, 3).await;
            if without_tests {
                shop.shows("/", "two").await;
            } else {
                assert_eq!(held_of(&shop).await.unwrap().state, HeldState::NoTests);
                assert_eq!(shop.deploys().await.len(), 1);
            }
        }
    });
}

#[test]
fn it_stops_looking_at_tests_that_never_end_and_a_person_can_still_deploy() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, true).await;
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("unit", "")]);
        shop.pushed(&two).await;
        assert!(held_of(&shop).await.unwrap().until.is_some());
        minutes(&shop, 125).await;
        assert_eq!(held_of(&shop).await.unwrap().until, None);
        looks_no_more(&shop).await;
        assert_eq!(shop.deploys().await.len(), 1);

        shop.app.deploy_commit(&two).await;
        shop.shows("/", "two").await;
        assert_eq!(held_of(&shop).await, None);
    });
}

#[test]
fn nothing_goes_live_untested_if_github_does_not_answer() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, true).await;
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("unit", "success")]);
        shop.host.tests.forbidden.store(true, Ordering::Relaxed);
        shop.pushed(&two).await;
        minutes(&shop, 5).await;
        let waits = held_of(&shop).await.unwrap();
        assert_eq!(waits.state, HeldState::Unknown);
        let problem = waits.problem.unwrap();
        assert!(problem.contains("Set Checks to read-only"), "{problem}");
        assert_eq!(shop.deploys().await.len(), 1);

        // Then GitHub is down for a while. Podnest gives up on a push after some minutes, and must
        // not deploy it without its tests then.
        shop.host.down.store(true, Ordering::Relaxed);
        shop.wait().await;
        assert_eq!(shop.deploys().await.len(), 1);

        shop.host.down.store(false, Ordering::Relaxed);
        shop.host.tests.forbidden.store(false, Ordering::Relaxed);
        minutes(&shop, 5).await;
        shop.shows("/", "two").await;
    });
}

#[test]
fn a_branch_that_goes_back_leaves_nothing_waiting() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, false).await;
        let one = git(&shop.app.folder, &["rev-parse", "HEAD"]);
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("unit", "failure")]);
        shop.pushed(&two).await;
        assert!(held_of(&shop).await.is_some());
        git(&shop.app.folder, &["reset", "-q", "--hard", &one]);
        shop.pushed(&one).await;
        minutes(&shop, 2).await;
        assert_eq!(held_of(&shop).await, None);
        assert_eq!(shop.deploys().await.len(), 1);
    });
}

#[test]
fn a_commit_that_is_not_to_be_deployed_does_not_end_the_wait_of_the_one_before() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, false).await;
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("unit", "")]);
        shop.pushed(&two).await;
        std::fs::write(shop.app.folder.join("README"), "words").unwrap();
        git(&shop.app.folder, &["add", "-A"]);
        git(&shop.app.folder, &["commit", "-qm", "words [skip ci]"]);
        shop.pushed(&git(&shop.app.folder, &["rev-parse", "HEAD"])).await;
        minutes(&shop, 2).await;
        assert_eq!(held_of(&shop).await.unwrap().commit, two);
        shop.host.tests.say(&two, &[("unit", "success")]);
        minutes(&shop, 2).await;
        shop.shows("/", "two").await;
        assert_eq!(shop.deploys().await[1].commit_sha, Some(two));
    });
}

/// A small service can say "passed" before GitHub shows the real tests, and a workflow can start
/// after another one ended.
#[test]
fn tests_that_appear_late_still_count() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, false).await;
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("bot", "success")]);
        shop.pushed(&two).await;
        assert_eq!(held_of(&shop).await.unwrap().state, HeldState::Running);
        shop.host.tests.say(&two, &[("bot", "success"), ("unit", "")]);
        minutes(&shop, 3).await;
        shop.host.tests.say(&two, &[("bot", "success"), ("unit", "success")]);
        minutes(&shop, 1).await;
        let late = [("bot", "success"), ("unit", "success"), ("browser", "failure")];
        shop.host.tests.say(&two, &late);
        minutes(&shop, 5).await;
        assert_eq!(names(&held_of(&shop).await.unwrap()), ["browser"]);
        assert_eq!(shop.deploys().await.len(), 1);
    });
}

#[test]
fn a_skipped_test_is_no_test() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, false).await;
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("unit", "skipped"), ("bot", "neutral")]);
        shop.pushed(&two).await;
        minutes(&shop, 5).await;
        assert_eq!(held_of(&shop).await.unwrap().state, HeldState::NoTests);
        assert_eq!(shop.deploys().await.len(), 1);
        shop.host.tests.say(&two, &[("unit", "skipped"), ("bot", "success")]);
        minutes(&shop, 2).await;
        shop.shows("/", "two").await;
    });
}

#[test]
fn a_commit_that_was_live_before_waits_like_any_other() {
    run(async {
        let world = World::new().await;
        let shop = waiting(&world, false).await;
        let one = git(&shop.app.folder, &["rev-parse", "HEAD"]);
        let two = shop.app.push_text("two");
        shop.host.tests.say(&two, &[("unit", "success")]);
        shop.pushed(&two).await;
        minutes(&shop, 2).await;
        shop.shows("/", "two").await;

        git(&shop.app.folder, &["reset", "-q", "--hard", &one]);
        shop.host.tests.say(&one, &[("unit", "failure")]);
        shop.pushed(&one).await;
        let waits = held_of(&shop).await.unwrap();
        assert_eq!((&waits.commit, waits.state), (&one, HeldState::Failed));
        minutes(&shop, 125).await;
        assert_eq!(held_of(&shop).await.unwrap().until, None);
        looks_no_more(&shop).await;
        assert_eq!(shop.deploys().await.len(), 2);

        // GitHub sends the message once more. Then one good look is not the last one.
        shop.host.tests.say(&one, &[("unit", "success")]);
        shop.pushed(&one).await;
        minutes(&shop, 2).await;
        shop.shows("/", "one").await;
        assert_eq!(held_of(&shop).await, None);
    });
}

#[test]
fn an_app_goes_live_after_the_one_that_it_waits_for() {
    run(async {
        let world = World::new().await;
        let (web, api) = (world.app("web").await, world.app("api").await);
        world
            .act(SetAppsBefore { service_id: web.id.clone(), services: vec![api.id.clone()] })
            .await;
        web.push_text("web");
        api.push_text("api");
        // The app that waits is asked first.
        let first = web.queue().await;
        let second = api.queue().await;
        world.finish().await;
        assert_eq!(world.deploy(&second).await.state, DeployState::Ready);
        let waits = world.deploy(&first).await;
        assert_eq!(waits.state, DeployState::Queued);
        assert!(waits.reason.unwrap().contains("until \"api\" is live"));
        world.team.clock.advance(Duration::from_secs(10));
        world.finish().await;
        let one = world.deploy(&first).await;
        assert_eq!((one.state, one.reason), (DeployState::Ready, None));
        assert_eq!(web.visit("/").await.1, "web");

        api.push(&[("Dockerfile", "FROM busybox:1.37\nRUN exit 3\n")]);
        let second = web.queue().await;
        let broken = api.queue().await;
        world.finish().await;
        assert_eq!(world.deploy(&broken).await.state, DeployState::Failed);
        world.team.clock.advance(Duration::from_secs(10));
        world.finish().await;
        let two = world.deploy(&second).await;
        assert_eq!(two.state, DeployState::Failed);
        assert!(two.reason.unwrap().contains("\"api\" did not go live"));
        assert_eq!(web.live().await, Some(first));
        assert!(world.log(&second).await.iter().any(|line| line.contains("did not go live")));
    });
}
