use podnest_db::queue::{Job, JobKind, claim, finish};

use super::*;
use crate::areas::services::Found;

impl Shop {
    /// The number and reason of each pull request without a preview of its newest commit.
    async fn refused(&self) -> Vec<(u64, String)> {
        let all = refused(&self.cx, self.cx.db.read(), &self.app).await.unwrap();
        all.into_iter().map(|one| (one.pull_request, one.reason)).collect()
    }

    async fn watch(&self, places: &[&str]) {
        let mut source = SourceSpec::find(self.cx.db.read(), &self.app).await.unwrap().unwrap();
        source.watch_paths = places.iter().map(|place| (*place).to_owned()).collect();
        let mut change = ChangeService::new(&self.app);
        change.source = Some(source);
        self.act(change).await;
    }
}

fn numbered(number: u64) -> Pull {
    Pull { number, title: format!("Change {number}"), ..pull(ONE) }
}

#[tokio::test]
async fn a_pull_request_without_a_preview_is_named_with_the_reason() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for number in 1..=10 {
            shop.hear(&numbered(number)).await;
        }
        assert!(shop.refused().await.is_empty());
        assert_eq!(shop.hear(&numbered(11)).await, 0);
        let all = refused(&shop.cx, shop.cx.db.read(), &shop.app).await.unwrap();
        let [one] = all.try_into().unwrap();
        assert_eq!((one.pull_request, &*one.title), (11, "Change 11"));
        assert!(one.reason.contains("already has 10 previews"), "{}", one.reason);
        // Twice is once, and the newest comes first.
        shop.hear(&numbered(11)).await;
        shop.hear(&numbered(12)).await;
        let numbers: Vec<_> = shop.refused().await.into_iter().map(|one| one.0).collect();
        assert_eq!(numbers, [12, 11]);

        // With a free place, its next push clears it.
        shop.hear(&Pull { open: false, ..numbered(1) }).await;
        assert_eq!(shop.hear(&numbered(11)).await, 1);
        let numbers: Vec<_> = shop.refused().await.into_iter().map(|one| one.0).collect();
        assert_eq!(numbers, [12]);
        // So does closing it.
        shop.hear(&Pull { open: false, ..numbered(12) }).await;
        assert!(shop.refused().await.is_empty());

        // A message about the closing can get lost.
        shop.hear(&numbered(13)).await;
        shop.team.clock.advance(std::time::Duration::from_secs(7 * 24 * 60 * 60));
        assert!(shop.refused().await.is_empty());
        shop.hear(&numbered(14)).await;
        assert_eq!(shop.refused().await.len(), 1);
        shop.act(SetPreviews::of_pulls(&shop.app, false)).await;
        assert!(shop.refused().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_old_message_is_no_reason_to_tell() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let at = |changed_at, pull: Pull| Pull { changed_at: Some(changed_at), ..pull };
        shop.hear(&at(20, pull(TWO))).await;
        assert_eq!(shop.hear(&at(10, pull(ONE))).await, 0);
        assert!(shop.refused().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_title_can_say_that_there_is_to_be_no_preview() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for word in ["[skip preview]", "[Skip CI]", "[no ci]"] {
            let title = format!("Fix a word {word}");
            assert_eq!(shop.hear(&Pull { title, ..pull(ONE) }).await, 0, "{word}");
        }
        assert!(shop.all().await.is_empty() && shop.refused().await.is_empty());
        assert_eq!(shop.hear(&Pull { title: "skip preview".into(), ..pull(ONE) }).await, 1);

        // An open one keeps its version, and closing it still works.
        let quiet = Pull { title: "Add search [skip preview]".into(), ..pull(TWO) };
        assert_eq!(shop.hear(&quiet).await, 0);
        let (row, details, _) = shop.one().await;
        assert_eq!((details.commit.as_str(), row.closed_at), (ONE, None));
        assert_eq!(shop.hear(&Pull { open: false, ..quiet }).await, 1);
    })
    .await;
}

#[tokio::test]
async fn an_app_that_wants_it_gets_a_look_before_its_preview() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        // Without folders to watch, there is nothing to compare.
        shop.act(SetPreviews::of_touched(&shop.app, true)).await;
        assert_eq!(shop.hear(&numbered(1)).await, 1);
        assert_eq!((shop.all().await.len(), shop.waiting(PULL).await.len()), (1, 0));

        shop.watch(&["apps/web"]).await;
        assert_eq!(shop.hear(&numbered(2)).await, 1);
        assert_eq!(shop.hear(&Pull { commit: TWO.into(), ..numbered(2) }).await, 1);
        let [job] = shop.waiting(PULL).await.try_into().unwrap();
        assert_eq!((shop.all().await.len(), &job["pull"]["commit"]), (1, &json!(TWO)));
        // An open one is not asked about again.
        assert_eq!(shop.hear(&Pull { commit: TWO.into(), ..numbered(1) }).await, 1);
        assert_eq!(shop.waiting(PULL).await.len(), 1);
        // Closed before anybody looked.
        shop.hear(&Pull { open: false, ..numbered(2) }).await;
        assert!(shop.waiting(PULL).await.is_empty());

        // Strangers cannot fill the queue.
        for number in 100..121 {
            shop.hear(&fork_at(number)).await;
        }
        assert_eq!(shop.waiting(PULL).await.len(), 20);
        assert_eq!(shop.refused().await[0].0, 120);

        shop.act(SetPreviews::of_touched(&shop.app, false)).await;
        assert_eq!(shop.hear(&numbered(3)).await, 1);
        assert_eq!(shop.all().await.len(), 2);
    })
    .await;
}

impl Shop {
    async fn claim(&self) -> Option<Job> {
        let app = Found::find_active(self.cx.db.read(), &self.app).await.unwrap();
        let (server, clock) = (app.service.server_id, &*self.cx.clock);
        claim(&self.cx.db, clock, "w", &server, JobKind::Check, 9).await.unwrap()
    }

    /// `engine` takes the look that waits.
    async fn take(&self) -> (String, PullJob) {
        let job = self.claim().await.unwrap();
        (job.id, serde_json::from_value(job.payload).unwrap())
    }

    async fn looking(db: podnest_db::Db) -> (Self, String, PullJob) {
        let shop = Self::new(db).await;
        shop.act(SetPreviews::of_touched(&shop.app, true)).await;
        shop.watch(&["apps/web"]).await;
        shop.hear(&numbered(2)).await;
        let (id, look) = shop.take().await;
        (shop, id, look)
    }
}

#[tokio::test]
async fn a_push_during_a_look_wins() {
    both(|db| async move {
        let (shop, id, look) = Shop::looking(db).await;
        shop.hear(&Pull { commit: TWO.into(), ..numbered(2) }).await;
        // The old look fails, or it ends well.
        look.clone().again(&shop.cx, &id, 0).await.unwrap();
        assert!(!look.make(&shop.cx, &Actor::system("git"), &id).await.unwrap());
        let [job] = shop.waiting(PULL).await.try_into().unwrap();
        assert_eq!(job["pull"]["commit"], json!(TWO));
        assert!(shop.all().await.is_empty() && shop.refused().await.is_empty());
        // Only one look of an app runs at a time, also if what it looks at is old.
        assert!(shop.claim().await.is_none());
        assert!(finish(&shop.cx.db, &*shop.cx.clock, &id, "w", 1, None).await.unwrap());
        let (id, look) = shop.take().await;
        assert!(look.make(&shop.cx, &Actor::system("git"), &id).await.unwrap());
        assert_eq!(shop.one().await.1.commit, TWO);
    })
    .await;
}

#[tokio::test]
async fn what_is_closed_during_a_look_gets_no_preview() {
    both(|db| async move {
        let (shop, id, look) = Shop::looking(db).await;
        shop.hear(&Pull { open: false, ..numbered(2) }).await;
        look.clone().again(&shop.cx, &id, 0).await.unwrap();
        assert!(!look.make(&shop.cx, &Actor::system("git"), &id).await.unwrap());
        assert!(shop.all().await.is_empty() && shop.waiting(PULL).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_look_that_cannot_wait_again_is_named() {
    both(|db| async move {
        let (shop, id, look) = Shop::looking(db).await;
        look.clone().again(&shop.cx, &id, 0).await.unwrap();
        assert_eq!(shop.waiting(PULL).await[0]["tries"], json!(1));
        for number in 100..119 {
            shop.hear(&fork_at(number)).await;
        }
        assert!(shop.refused().await.is_empty());
        look.again(&shop.cx, &id, 0).await.unwrap();
        assert_eq!(shop.refused().await[0].0, 2);
    })
    .await;
}

#[tokio::test]
async fn news_about_one_pull_request_leave_the_looks_at_others() {
    both(|db| async move {
        let (shop, id, look) = Shop::looking(db).await;
        shop.hear(&numbered(3)).await;
        shop.hear(&numbered(4)).await;
        assert!(shop.claim().await.is_none());
        shop.hear(&Pull { open: false, ..numbered(3) }).await;
        let [job] = shop.waiting(PULL).await.try_into().unwrap();
        assert_eq!(job["pull"]["number"], json!(4));
        assert!(look.make(&shop.cx, &Actor::system("git"), &id).await.unwrap());
    })
    .await;
}
