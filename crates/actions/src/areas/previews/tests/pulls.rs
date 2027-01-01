use podnest_db::{
    entities::members,
    queue::{Job, JobKind, claim, finish},
};

use super::*;
use crate::areas::{
    services::Found,
    teams::{members::ChangeMember, roles::CreateRole},
};

impl Shop {
    /// The number and reason of each pull request without a preview of its newest commit.
    async fn refused(&self) -> Vec<(u64, String)> {
        let all = refused(&self.cx, self.cx.db.read(), &self.app).await.unwrap();
        all.into_iter().map(|one| (one.pull_request.unwrap(), one.reason)).collect()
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
        assert_eq!((one.pull_request, &*one.title), (Some(11), "Change 11"));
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

/// The message after somebody changed the labels.
fn labels(all: &[&str]) -> Pull {
    let labels = Some(all.iter().map(|label| (*label).to_owned()).collect());
    Pull { labels, relabeled: true, ..pull(ONE) }
}

#[tokio::test]
async fn only_a_pull_request_with_the_label_gets_a_preview() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        // Nobody waits for a label.
        assert_eq!(shop.hear(&labels(&["preview"])).await, 0);

        shop.act(SetPreviews::of_label(&shop.app, " Preview ")).await;
        assert_eq!(shop.hear(&pull(ONE)).await, 0);
        assert_eq!(shop.hear(&Pull { relabeled: false, ..labels(&["bug"]) }).await, 0);
        assert!(shop.all().await.is_empty() && shop.refused().await.is_empty());

        // Three at once are three messages, each with all of them.
        assert_eq!(shop.hear(&labels(&["bug", "preview"])).await, 1);
        assert_eq!(shop.hear(&labels(&["bug", "preview", "css"])).await, 0);
        let first = shop.one().await;
        assert_eq!((first.0.closed_at, shop.waiting("git.push").await.len()), (None, 1));
        // A push updates it.
        let push = Pull { commit: TWO.into(), relabeled: false, ..labels(&["preview"]) };
        assert_eq!(shop.hear(&push).await, 1);
        assert_eq!(shop.one().await.1.commit, TWO);

        assert_eq!(shop.hear(&labels(&["bug"])).await, 1);
        assert!(shop.one().await.0.closed_at.is_some());
        assert_eq!(shop.hear(&labels(&["PREVIEW"])).await, 1);
        assert!(shop.one().await.0.closed_at.is_none());
        // The message about the label got lost.
        assert_eq!(shop.hear(&pull(TWO)).await, 1);
        assert!(shop.one().await.0.closed_at.is_some());

        shop.act(SetPreviews::of_label(&shop.app, "")).await;
        assert_eq!(shop.hear(&pull(TWO)).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_host_that_says_no_labels_cannot_wait_for_one() {
    both(|db| async move {
        let shop = Shop::at(db, "bitbucket").await;
        let error =
            run(&shop.cx, &shop.team.owner, SetPreviews::of_label(&shop.app, "preview")).await;
        assert!(error.unwrap_err().public_message().contains("labels"));
    })
    .await;
}

#[tokio::test]
async fn a_person_can_ask_for_the_preview_of_a_branch() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(SetPreviews::of_pulls(&shop.app, false)).await;
        let ask = |branch: &str| RequestPreview::of_branch(&shop.app, branch);
        for wrong in ["", "main", "refs/pull/7/head"] {
            let error = run(&shop.cx, &shop.team.owner, ask(wrong)).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{wrong}");
        }
        let error = run(&shop.cx, &shop.team.member, ask("search")).await.unwrap_err();
        assert_eq!(error.code(), "forbidden");

        shop.act(ask("search")).await;
        let [job] = shop.waiting(BRANCHES).await.try_into().unwrap();
        assert_eq!(
            (&job["pushes"][0]["branch"], &job["pushes"][0]["asked"]),
            (&json!("search"), &json!(true))
        );

        // What `engine` does then. Without a yes, it is refused.
        let made = || UpdatePreview::of_branch(&shop.app, "acme/shop", "search", ONE, "");
        assert!(run(&shop.cx, &shop.team.owner, made()).await.is_err());
        shop.act(made().asked(true)).await;
        // It follows its branch, and no switch takes it away.
        shop.act(made()).await;
        shop.act(SetPreviews::of_branches(&shop.app, Branches::default())).await;
        let (row, details, _) = shop.one().await;
        assert!(row.closed_at.is_none() && Wanted::default().keeps(&row, &details));
        let connection = &shop.connection;
        let push = Pushed {
            repo: "acme/shop".into(),
            branch: "search".into(),
            commit: TWO.into(),
            message: None,
        };
        assert_eq!(pushed(&shop.cx, connection, &push).await.unwrap(), 1);

        // Once closed, only another yes brings it back.
        shop.act(ClosePreview { id: row.id, changed_at: None }).await;
        assert!(run(&shop.cx, &shop.team.owner, made()).await.is_err());
        assert_eq!(pushed(&shop.cx, connection, &push).await.unwrap(), 0);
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
async fn an_asked_branch_still_follows_after_its_pull_request_lost_the_label() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let branch = pull(ONE).branch;
        let made = UpdatePreview::of_branch(&shop.app, "acme/shop", &branch, ONE, "");
        shop.act(made.asked(true)).await;
        shop.act(SetPreviews::of_label(&shop.app, "preview")).await;
        shop.hear(&labels(&["preview"])).await;
        shop.hear(&labels(&[])).await;
        let (row, details, _) = shop.one().await;
        assert!(row.closed_at.is_none() && details.asked);
        // A push: both messages of the host.
        shop.hear(&Pull { relabeled: false, commit: TWO.into(), ..labels(&[]) }).await;
        let (repo, commit) = ("acme/shop".into(), TWO.into());
        let push = Pushed { repo, branch, commit, message: None };
        let looks = pushed(&shop.cx, &shop.connection, &push).await.unwrap();
        let commit = shop.one().await.1.commit;
        assert!(looks > 0 || commit == TWO, "stays at {commit}, and nobody looks");
    })
    .await;
}

#[tokio::test]
async fn an_asked_preview_follows_its_pull_request_while_previews_are_off() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let made = UpdatePreview::of_branch(&shop.app, "acme/shop", &pull(ONE).branch, ONE, "");
        shop.act(made.asked(true)).await;
        shop.hear(&pull(ONE)).await;
        shop.act(SetPreviews::of_pulls(&shop.app, false)).await;
        assert_eq!(shop.hear(&pull(TWO)).await, 1);
        let (row, details, _) = shop.one().await;
        assert_eq!((row.closed_at, &*details.commit), (None, TWO));
        // Nobody asked for this one.
        assert_eq!(shop.hear(&Pull { branch: "other".into(), ..numbered(9) }).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_label_taken_away_during_a_look_counts() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(SetPreviews::of_touched(&shop.app, true)).await;
        shop.act(SetPreviews::of_label(&shop.app, "preview")).await;
        shop.watch(&["apps/web"]).await;
        shop.hear(&labels(&["preview"])).await;
        let (id, look) = shop.take().await;
        shop.hear(&labels(&[])).await;
        assert!(!look.make(&shop.cx, &Actor::system("git"), &id).await.unwrap());
        assert!(shop.all().await.is_empty());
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

impl Shop {
    /// What a role with only these permissions gets for asking for a preview.
    async fn ask_as<A: Action>(&self, permissions: &[&str], ask: A) -> Option<String> {
        let member = members::Entity::find()
            .filter(members::Column::UserId.eq(&self.team.member.id))
            .one(self.cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let name = permissions.join(" ").replace(['*', '.'], "");
        let rights = permissions.iter().map(ToString::to_string).collect();
        let role_id = Some(self.act(CreateRole::new(&self.team.id, name, rights)).await.id);
        self.act(ChangeMember { role_id, ..ChangeMember::new(&member.id) }).await;
        let done = run(&self.cx, &self.team.member, ask).await;
        done.err().map(|error| error.code().to_owned())
    }
}

#[tokio::test]
async fn who_may_not_deploy_cannot_ask_for_a_preview() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let ask = || RequestPreview::of_branch(&shop.app, "search");
        let refused = Some("forbidden".to_owned());
        assert_eq!(shop.ask_as(&["*.read", "services.*"], ask()).await, refused);
        assert_eq!(shop.ask_as(&["*.read", "deploys.create"], ask()).await, refused);
        assert!(shop.waiting(BRANCHES).await.is_empty());
        assert_eq!(shop.ask_as(&["*.read", "services.*", "deploys.create"], ask()).await, None);
    })
    .await;
}

#[tokio::test]
async fn only_so_many_asked_branches_wait() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let ask = |number: usize| RequestPreview::of_branch(&shop.app, format!("fix/{number}"));
        for number in 0..20 {
            shop.act(ask(number)).await;
        }
        let error = run(&shop.cx, &shop.team.owner, ask(20)).await.unwrap_err();
        assert!(error.public_message().contains("already wait"), "{error}");
        // One that waits already needs no other place.
        shop.act(ask(3)).await;
        let [job] = shop.waiting(BRANCHES).await.try_into().unwrap();
        assert_eq!(job["pushes"].as_array().unwrap().len(), 20);
    })
    .await;
}

#[tokio::test]
async fn a_ready_image_gets_a_preview_for_each_number() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        // An app from Git has no tag.
        let ask = |tag: &str, number, days| RequestPreview::of_image(&shop.app, tag, number, days);
        let error = run(&shop.cx, &shop.team.owner, ask("pr-12", 12, None)).await.unwrap_err();
        assert_eq!(error.code(), "invalid");

        let mut change = ChangeService::new(&shop.app);
        let repo = Some("registry.acme.com:5000/shop:v1".to_owned());
        change.source =
            Some(SourceSpec { repo, connection_id: None, ..SourceSpec::of(SourceKind::Image) });
        shop.act(change).await;
        shop.env(ScopeType::Service, &shop.app, "KEY", "hunter2").await;
        for wrong in [
            ask("evil/shop", 12, None),
            ask("v2@sha256:abcd", 12, None),
            ask("", 12, None),
            ask("pr-12", 0, None),
            ask("pr-12", 12, Some(0)),
            ask("pr-12", 12, Some(91)),
        ] {
            let error = run(&shop.cx, &shop.team.owner, wrong).await.unwrap_err();
            assert_eq!(error.code(), "invalid");
        }
        let error = run(&shop.cx, &shop.team.member, ask("pr-12", 12, None)).await.unwrap_err();
        assert_eq!(error.code(), "forbidden");

        let id = shop.act(ask("pr-12", 12, None)).await.id;
        let (row, details, copy) = shop.one().await;
        assert_eq!((&row.id, row.pull_request), (&id, 12));
        let day = 24 * 60 * 60 * 1000;
        assert_eq!(details.until, Some(shop.cx.clock.now_ms() + 14 * day));
        let image_of = async |id: &str| {
            let source = SourceSpec::find(shop.cx.db.read(), id).await.unwrap().unwrap();
            source.repo.unwrap()
        };
        assert_eq!(image_of(&copy.id).await, "registry.acme.com:5000/shop:pr-12");
        assert_eq!(image_of(&shop.app).await, "registry.acme.com:5000/shop:v1");
        let [first] = shop.deploys().await.try_into().unwrap();
        assert_eq!(first.service_id, copy.id);
        assert!(shop.env_of(&first.id).await.contains(&("KEY".into(), "hunter2".into())));

        // The same tag can be a newer image, and another tag replaces it.
        assert_eq!(shop.act(ask("pr-12", 12, Some(3))).await.id, id);
        assert_eq!(shop.deploys().await.len(), 2);
        shop.act(ask("pr-12-b", 12, None)).await;
        assert_eq!(image_of(&copy.id).await, "registry.acme.com:5000/shop:pr-12-b");
        shop.act(ask("pr-13", 13, None)).await;
        assert_eq!(shop.all().await.len(), 2);

        // Once closed, the next call brings it back.
        shop.act(ClosePreview { id: id.clone(), changed_at: None }).await;
        assert_eq!(shop.act(ask("pr-12", 12, None)).await.id, id);
        let closed = shop.all().await.iter().filter(|row| row.closed_at.is_some()).count();
        assert_eq!(closed, 0);
    })
    .await;
}

#[tokio::test]
async fn a_private_image_needs_the_right_to_its_connection() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut source = SourceSpec::of(SourceKind::Image);
        source.repo = Some("registry.acme.com/shop:v1".into());
        source.connection_id = Some(shop.connection.id.clone());
        let tx = shop.cx.db.begin_write().await.unwrap();
        source.save(&tx, "src_image", &shop.app).await.unwrap();
        let ask = RequestPreview::of_image(&shop.app, "pr-12", 12, None);
        let needs = ask.needs(&tx).await.unwrap();
        let names: Vec<_> = needs.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["deploys.create", "connections.read"]);
    })
    .await;
}

#[tokio::test]
async fn an_image_never_runs_as_the_preview_of_a_fork() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&Pull { number: 12, ..fork(ONE) }).await;
        let fork = shop.one().await;
        let mut change = ChangeService::new(&shop.app);
        let repo = Some("acme/shop:v1".to_owned());
        change.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Image) });
        shop.act(change).await;
        let ask = || RequestPreview::of_image(&shop.app, "pr-12", 12, None);
        if shop.one().await.0.closed_at.is_none() {
            let error = run(&shop.cx, &shop.team.owner, ask()).await.unwrap_err();
            assert!(error.public_message().contains("another repository"), "{error}");
            shop.act(ClosePreview { id: fork.0.id.clone(), changed_at: None }).await;
        }
        let id = shop.act(ask()).await.id;
        let (row, details, copy) = shop.one().await;
        assert!(row.id == id && id != fork.0.id && copy.id != fork.2.id && !details.from_fork);
        assert_eq!(shop.deploys().await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn who_may_not_deploy_cannot_ask_for_an_image() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut change = ChangeService::new(&shop.app);
        let repo = Some("acme/shop:v1".to_owned());
        change.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Image) });
        shop.act(change).await;
        let ask = || RequestPreview::of_image(&shop.app, "pr-12", 12, None);
        let refused = Some("forbidden".to_owned());
        assert_eq!(shop.ask_as(&["*.read", "services.*"], ask()).await, refused);
        assert_eq!(shop.ask_as(&["*.read", "services.*", "deploys.create"], ask()).await, None);
    })
    .await;
}

#[tokio::test]
async fn a_stacked_pull_request_gets_a_preview_only_if_wanted() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let main = || Some("main".to_owned());
        let stacked = |number| Pull { into: "search".into(), main: main(), ..numbered(number) };
        let normal = |number| Pull { into: "main".into(), main: main(), ..numbered(number) };
        let follow = async |branch: Option<&str>| {
            let source = SourceSpec::find(shop.cx.db.read(), &shop.app).await.unwrap().unwrap();
            let mut change = ChangeService::new(&shop.app);
            change.source = Some(SourceSpec { branch: branch.map(str::to_owned), ..source });
            shop.act(change).await;
        };
        for branch in [Some("main"), None] {
            follow(branch).await;
            assert_eq!(shop.hear(&stacked(1)).await, 0, "{branch:?}");
        }
        assert_eq!(shop.hear(&normal(2)).await, 1);
        shop.act(SetPreviews::of_any_base(&shop.app, true)).await;
        assert_eq!(shop.hear(&stacked(3)).await, 1);
        follow(Some("main")).await;
        assert_eq!(shop.hear(&stacked(4)).await, 1);
        // An open one stays with its pull request.
        shop.act(SetPreviews::of_any_base(&shop.app, false)).await;
        assert_eq!(shop.hear(&Pull { commit: TWO.into(), ..stacked(4) }).await, 1);
        assert_eq!(shop.hear(&stacked(5)).await, 0);

        // Previews from before this choice go on as they were.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let key = format!("previews_any_base:{}", shop.app);
        state::write(&tx, &key, None).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(shop.hear(&stacked(6)).await, 0);
        follow(None).await;
        assert_eq!(shop.hear(&stacked(6)).await, 1);
    })
    .await;
}
