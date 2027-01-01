//! Messages before the registration of a domain ends. The registries are stand-ins, and it needs no
//! Docker.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use async_trait::async_trait;
use podnest_actions::{
    Cx, Outcome,
    areas::{
        domain_ends::{EndState, SetDomainEnds, found},
        domains::ACTIVE,
        notifications::{CreateNotificationTarget, Fields},
        projects::CreateProject,
    },
    run,
    testing::Team,
};
use podnest_core::Secret;
use podnest_db::{
    Db,
    entities::{alerts, domains, environments, jobs, services},
    kinds::{AlertState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
    },
    testing::both,
};
use podnest_engine::domain_ends::{
    ask,
    rdap::{Registries, Said},
    tell,
};

const DAY: i64 = 24 * 60 * 60 * 1000;

#[derive(Default)]
struct Books {
    say: Mutex<HashMap<String, Said>>,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl Registries for Books {
    async fn ask(&self, name: &str) -> Said {
        self.asked.lock().unwrap().push(name.to_owned());
        self.say.lock().unwrap().get(name).copied().unwrap_or(Said::NotRegistered)
    }
}

struct Shop {
    cx: Cx,
    team: Team,
    books: Books,
}

impl Shop {
    async fn new(db: Db, hosts: &[&str]) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = CreateProject::new(&team.id, "shop");
        let Outcome::Done { value, .. } = run(&cx, &team.owner, project).await.unwrap() else {
            panic!("it waits for approval");
        };
        let url = [("url".to_owned(), Some(Secret::from("https://example.com/hook".to_owned())))];
        let place = CreateNotificationTarget::new(
            team.id.clone(),
            "webhook".into(),
            "Hook".into(),
            Fields::from(url),
            vec!["domain.*".into()],
        );
        run(&cx, &team.owner, place).await.unwrap();
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(value.id))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let tx = cx.db.begin_write().await.unwrap();
        let service = services::ActiveModel {
            id: Set("svc_shop".into()),
            environment_id: Set(environment.id),
            server_id: Set("srv_local".into()),
            kind: Set(ServiceKind::App),
            name: Set("shop".into()),
            slug: Set("shop".into()),
            ..Default::default()
        };
        service.insert(&*tx).await.unwrap();
        for host in hosts {
            let row = domains::ActiveModel {
                id: Set(format!("dom_{host}")),
                service_id: Set("svc_shop".into()),
                host: Set((*host).into()),
                path: Set("/".into()),
                status: Set(ACTIVE.into()),
                ..Default::default()
            };
            row.insert(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        Self { cx, team, books: Books::default() }
    }

    async fn switch(&self, on: bool) {
        let set = SetDomainEnds { team_id: self.team.id.clone(), on };
        run(&self.cx, &self.team.owner, set).await.unwrap();
    }

    fn says(&self, name: &str, said: Said) {
        self.books.say.lock().unwrap().insert(name.into(), said);
    }

    fn in_days(&self, days: i64) -> Said {
        Said::Ends(self.cx.clock.now_ms() + days * DAY + 1000)
    }

    /// What was asked and told in this round.
    async fn round(&self) -> (Vec<String>, Vec<serde_json::Value>) {
        ask(&self.cx, &self.books, Duration::ZERO).await.unwrap();
        tell(&self.cx, Some("deploy.test")).await.unwrap();
        let rows = jobs::Entity::find().order_by_asc(jobs::Column::Id);
        let rows = rows.all(self.cx.db.read()).await.unwrap();
        let tx = self.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let told = rows.into_iter().map(|job| job.payload.0["notice"].clone()).collect();
        (std::mem::take(&mut *self.books.asked.lock().unwrap()), told)
    }

    fn days(&self, days: u64) {
        self.team.clock.advance(Duration::from_secs(days * 24 * 60 * 60));
    }

    async fn open(&self) -> Vec<String> {
        let open = alerts::Entity::find().filter(alerts::Column::State.eq(AlertState::Open));
        open.all(self.cx.db.read()).await.unwrap().into_iter().map(|one| one.rule).collect()
    }
}

#[tokio::test]
async fn nobody_is_asked_until_a_team_switches_it_on() {
    both(|db| async move {
        let shop = Shop::new(db, &["shop.test"]).await;
        shop.says("shop.test", shop.in_days(5));
        assert_eq!(shop.round().await, (vec![], vec![]));
        shop.switch(true).await;
        let (asked, told) = shop.round().await;
        assert_eq!((asked, told.len()), (vec!["shop.test".to_owned()], 1));

        // Off again: the alert closes without a message, and nothing stays.
        shop.switch(false).await;
        assert_eq!(shop.round().await, (vec![], vec![]));
        assert!(shop.open().await.is_empty());
        assert!(found(shop.cx.db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_team_hears_a_month_and_a_week_before_and_when_it_is_renewed() {
    both(|db| async move {
        let shop = Shop::new(db, &["shop.test", "www.shop.test"]).await;
        shop.switch(true).await;
        shop.says("shop.test", shop.in_days(40));
        let (asked, told) = shop.round().await;
        // Once for both domains, and without the part in front.
        assert_eq!(asked, ["shop.test"]);
        assert!(told.is_empty());

        shop.days(11);
        let (_, told) = shop.round().await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["title"], "The domain shop.test ends in 29 days");
        assert_eq!(told[0]["event"], "domain.registration_ending");
        assert!(told[0]["url"].as_str().unwrap().ends_with("/domains"));
        shop.days(1);
        assert!(shop.round().await.1.is_empty());

        shop.days(22);
        let (_, told) = shop.round().await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["title"], "The domain shop.test ends in 6 days");
        assert_eq!(shop.open().await, ["registration.last_days:shop.test"]);

        shop.says("shop.test", shop.in_days(371));
        shop.days(1);
        let (_, told) = shop.round().await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["title"], "The domain shop.test was renewed");
        assert!(shop.open().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn endings_with_two_parts_work_and_a_registry_that_is_away_changes_nothing() {
    both(|db| async move {
        let shop = Shop::new(db, &["www.shop.co.test", "a.quiet"]).await;
        shop.switch(true).await;
        shop.says("shop.co.test", shop.in_days(20));
        shop.says("a.quiet", Said::Nothing);
        let (mut asked, told) = shop.round().await;
        asked.sort();
        assert_eq!(asked, ["a.quiet", "co.test", "shop.co.test"]);
        assert_eq!(told.len(), 1, "{told:?}");

        shop.says("shop.co.test", Said::NoAnswer);
        shop.days(1);
        let (asked, told) = shop.round().await;
        assert_eq!((asked, told.len()), (vec!["shop.co.test".to_owned()], 0));
        let known = &found(shop.cx.db.read()).await.unwrap()["shop.co.test"];
        assert_eq!(known.state, EndState::Failed);
        assert!(known.ends_at.is_some());
        assert_eq!(shop.open().await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_domain_that_was_lost_stays_an_alert() {
    both(|db| async move {
        let shop = Shop::new(db, &["www.shop.test"]).await;
        shop.switch(true).await;
        shop.says("shop.test", shop.in_days(3));
        assert_eq!(shop.round().await.1.len(), 1);
        // Nobody renewed it, and its registry forgot it.
        shop.says("shop.test", Said::NotRegistered);
        shop.days(80);
        assert_eq!(shop.round().await, (vec!["shop.test".to_owned()], vec![]));
        assert_eq!(shop.open().await, ["registration.last_days:shop.test"]);
    })
    .await;
}

#[tokio::test]
async fn only_a_few_are_asked_at_once() {
    both(|db| async move {
        let hosts: Vec<_> = (0..25).map(|at| format!("shop{at}.test")).collect();
        let hosts: Vec<_> = hosts.iter().map(String::as_str).collect();
        let shop = Shop::new(db, &hosts).await;
        shop.switch(true).await;
        for host in &hosts {
            shop.says(host, shop.in_days(300));
        }
        assert_eq!(shop.round().await.0.len(), 20);
        assert_eq!(shop.round().await.0.len(), 5);
        assert_eq!(shop.round().await.0.len(), 0);
    })
    .await;
}
