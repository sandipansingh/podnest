//! Messages about domains that lead elsewhere and certificates that end, from what is saved to the
//! message that waits to be sent.

use std::time::Duration;

use podnest_actions::{
    Cx, Outcome,
    areas::{
        domains::{ACTIVE, Check, WAITING, save},
        notifications::{CreateNotificationTarget, Fields},
        projects::CreateProject,
    },
    run,
    testing::Team,
};
use podnest_core::Secret;
use podnest_db::{
    entities::{alerts, certificates, domains, environments, jobs, services},
    kinds::{AlertState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder, sea_query::Expr,
    },
    testing::both,
};
use podnest_engine::domain_alerts::check;
use rcgen::{CertificateParams, KeyPair};

const HOUR: i64 = 60 * 60 * 1000;
const DAY: i64 = 24 * HOUR;

/// A team with one app at `shop.test`, and a place that gets all messages.
struct Shop {
    cx: Cx,
    team: Team,
    /// What `domains` found out last.
    found: std::sync::Mutex<Check>,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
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
            vec!["*".into()],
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
        tx.commit().await.unwrap();
        let shop = Self { cx, team, found: Default::default() };
        shop.add_domain("dom_shop", "shop.test", ACTIVE).await;
        shop
    }

    async fn add_domain(&self, id: &str, host: &str, status: &str) {
        self.add_domain_of("svc_shop", id, host, status).await;
    }

    async fn add_domain_of(&self, service_id: &str, id: &str, host: &str, status: &str) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = domains::ActiveModel {
            id: Set(id.into()),
            service_id: Set(service_id.into()),
            host: Set(host.into()),
            path: Set("/".into()),
            status: Set(status.into()),
            ..Default::default()
        };
        row.insert(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    fn now(&self) -> i64 {
        self.cx.clock.now_ms()
    }

    /// `domains` looks now, and finds this.
    async fn finds(&self, away: bool, certificate: bool) {
        let check = {
            let mut check = self.found.lock().unwrap();
            let since =
                |wrong: bool, before: Option<i64>| wrong.then(|| before.unwrap_or(self.now()));
            check.away_since = since(away, check.away_since);
            check.no_certificate_since = since(!certificate, check.no_certificate_since);
            check.problem = away.then(|| "Change the A record.".to_owned());
            check.checked_at = self.now();
            check.clone()
        };
        let tx = self.cx.db.begin_write().await.unwrap();
        save(&tx, "dom_shop", &check).await.unwrap();
        tx.commit().await.unwrap();
        self.minutes(5).await;
    }

    /// Nobody looks at the domain meanwhile, only at what is saved.
    async fn minutes(&self, minutes: u64) {
        check(&self.cx, Some("deploy.test")).await.unwrap();
        self.team.clock.advance(Duration::from_secs(minutes * 60));
        check(&self.cx, Some("deploy.test")).await.unwrap();
    }

    /// Brings a certificate for `days`, of which some are `left`, and uses it.
    async fn uses_certificate(&self, days: i64, left: i64) {
        let time = |ms: i64| time::OffsetDateTime::from_unix_timestamp(ms / 1000).unwrap();
        let expires_at = self.now() + left * DAY + HOUR;
        let mut made = CertificateParams::new(vec!["shop.test".to_owned()]).unwrap();
        made.not_before = time(expires_at - days * DAY);
        made.not_after = time(expires_at);
        let chain = made.self_signed(&KeyPair::generate().unwrap()).unwrap().pem();
        let tx = self.cx.db.begin_write().await.unwrap();
        certificates::Entity::delete_by_id("crt_shop").exec(&*tx).await.unwrap();
        let row = certificates::ActiveModel {
            id: Set("crt_shop".into()),
            team_id: Set(self.team.id.clone()),
            name: Set("Bought".into()),
            chain: Set(chain),
            key_sealed: Set("not needed".to_owned().into()),
            expires_at: Set(expires_at),
        };
        row.insert(&*tx).await.unwrap();
        domains::Entity::update_many()
            .col_expr(domains::Column::CertificateId, Expr::value("crt_shop"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        self.minutes(5).await;
    }

    async fn change<A>(&self, change: impl AsyncFn(&podnest_db::WriteTx) -> A) {
        let tx = self.cx.db.begin_write().await.unwrap();
        change(&tx).await;
        tx.commit().await.unwrap();
        self.minutes(5).await;
    }

    /// The event and title of each message.
    async fn told(&self) -> Vec<(String, String)> {
        let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id);
        let jobs = jobs.all(self.cx.db.read()).await.unwrap();
        let notices = jobs.into_iter().map(|job| job.payload.0["notice"].clone());
        let text = |value: &serde_json::Value| value.as_str().unwrap().to_owned();
        notices
            .filter(|notice| notice.is_object())
            .map(|notice| (text(&notice["event"]), text(&notice["title"])))
            .collect()
    }

    async fn links(&self) -> Vec<String> {
        let jobs = jobs::Entity::find().all(self.cx.db.read()).await.unwrap();
        let notices = jobs.into_iter().map(|job| job.payload.0["notice"].clone());
        let facts = |notice: &serde_json::Value| notice["facts"][0]["value"] == "shop";
        notices
            .filter(|notice| notice.is_object() && facts(notice))
            .map(|notice| notice["url"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn events(&self) -> Vec<String> {
        self.told().await.into_iter().map(|(event, _)| event).collect()
    }

    async fn open(&self) -> usize {
        let all = alerts::Entity::find().all(self.cx.db.read()).await.unwrap();
        all.iter().filter(|alert| alert.state == AlertState::Open).count()
    }
}

#[tokio::test]
async fn a_domain_that_moves_away_and_comes_back_sends_two_messages() {
    both(async |db| {
        let shop = Shop::new(db).await;
        shop.finds(false, true).await;
        shop.finds(true, true).await;
        // The number is old, and nobody looked again.
        shop.minutes(120).await;
        assert!(shop.events().await.is_empty());

        shop.finds(true, true).await;
        shop.minutes(60).await;
        shop.finds(true, true).await;
        let told = shop.told().await;
        assert_eq!(
            told,
            [("domain.away".into(), "shop.test does not lead here as it should".into())]
        );
        let alert = alerts::Entity::find().one(shop.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(alert.rule, "domain.away:shop.test");
        assert_eq!(
            (alert.service_id, alert.team_id),
            (Some("svc_shop".into()), shop.team.id.clone())
        );

        shop.finds(false, true).await;
        assert_eq!(shop.events().await, ["domain.away", "domain.back"]);
        assert_eq!(shop.open().await, 0);
        let links = shop.links().await;
        assert_eq!(links.len(), 2);
        for link in links {
            assert!(link.starts_with("https://deploy.test/projects/prj_"), "{link}");
            assert!(link.ends_with("/apps/svc_shop/domains"), "{link}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_domain_without_a_certificate_after_an_hour_is_reported() {
    both(async |db| {
        let shop = Shop::new(db).await;
        shop.finds(false, false).await;
        shop.minutes(30).await;
        shop.finds(false, false).await;
        assert!(shop.events().await.is_empty(), "it may take some time");
        shop.minutes(30).await;
        shop.finds(false, false).await;
        assert_eq!(shop.events().await, ["domain.no_certificate"]);
        shop.finds(false, true).await;
        assert_eq!(shop.events().await, ["domain.no_certificate", "domain.certificate_ok"]);
    })
    .await;
}

#[tokio::test]
async fn a_domain_that_is_away_gets_no_certificate_and_that_is_one_problem() {
    both(async |db| {
        let shop = Shop::new(db).await;
        for _ in 0..3 {
            shop.finds(true, false).await;
            shop.minutes(60).await;
        }
        assert_eq!(shop.events().await, ["domain.away"]);
    })
    .await;
}

#[tokio::test]
async fn an_own_certificate_that_ends_sends_a_message_14_and_3_days_before() {
    both(async |db| {
        let shop = Shop::new(db).await;
        shop.uses_certificate(365, 15).await;
        assert!(shop.events().await.is_empty());
        shop.minutes(2 * 24 * 60).await;
        let ending = |days| {
            (
                "domain.certificate_ending".to_owned(),
                format!("The certificate Bought ends in {days} days"),
            )
        };
        assert_eq!(shop.told().await, [ending(13)]);
        shop.minutes(9 * 24 * 60).await;
        assert_eq!(shop.told().await, [ending(13)]);
        shop.minutes(2 * 24 * 60).await;
        assert_eq!(shop.told().await, [ending(13), ending(2)]);

        shop.uses_certificate(365, 365).await;
        assert_eq!(shop.events().await[2..], ["domain.certificate_replaced"]);
        assert_eq!(shop.open().await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_certificate_that_is_almost_over_when_it_comes_sends_one_message() {
    both(async |db| {
        let shop = Shop::new(db).await;
        // Two domains with one certificate are one problem.
        shop.add_domain("dom_two", "www.shop.test", ACTIVE).await;
        shop.uses_certificate(365, 2).await;
        assert_eq!(shop.events().await, ["domain.certificate_ending"]);
        shop.uses_certificate(365, 365).await;
        assert_eq!(
            shop.events().await,
            ["domain.certificate_ending", "domain.certificate_replaced"]
        );
        assert_eq!(shop.open().await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_certificate_made_for_a_week_is_not_always_near_its_end() {
    both(async |db| {
        let shop = Shop::new(db).await;
        shop.uses_certificate(7, 6).await;
        assert!(shop.events().await.is_empty());
        shop.uses_certificate(7, 1).await;
        assert_eq!(shop.events().await, ["domain.certificate_ending"]);
    })
    .await;
}

#[tokio::test]
async fn a_domain_that_goes_on_without_its_certificate_is_fine_again() {
    both(async |db| {
        let shop = Shop::new(db).await;
        shop.uses_certificate(365, 10).await;
        assert_eq!(shop.open().await, 1);
        shop.change(async |tx| {
            domains::Entity::update_many()
                .col_expr(domains::Column::CertificateId, Expr::value(None::<String>))
                .exec(&**tx)
                .await
                .unwrap()
        })
        .await;
        let events = shop.events().await;
        assert_eq!(events, ["domain.certificate_ending", "domain.certificate_replaced"]);
        assert_eq!(shop.open().await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_deleted_app_and_a_domain_that_still_waits_are_left_alone() {
    both(async |db| {
        let shop = Shop::new(db).await;
        shop.change(async |tx| {
            let row = domains::Entity::find_by_id("dom_shop").one(&**tx).await.unwrap().unwrap();
            let mut row = row.into_active_model();
            row.status = Set(WAITING.into());
            row.update(&**tx).await.unwrap()
        })
        .await;
        shop.finds(true, false).await;
        shop.minutes(90).await;
        shop.finds(true, false).await;
        assert!(shop.events().await.is_empty());

        shop.change(async |tx| {
            let row = domains::Entity::find_by_id("dom_shop").one(&**tx).await.unwrap().unwrap();
            let mut row = row.into_active_model();
            row.status = Set(ACTIVE.into());
            row.update(&**tx).await.unwrap()
        })
        .await;
        assert_eq!(shop.open().await, 1);
        shop.change(async |tx| {
            services::Entity::update_many()
                .col_expr(services::Column::DeletedAt, Expr::value(1))
                .exec(&**tx)
                .await
                .unwrap()
        })
        .await;
        assert_eq!((shop.events().await.len(), shop.open().await), (1, 0));
    })
    .await;
}

/// One more app in the same project, whose domain was added first.
async fn add_app(shop: &Shop) {
    let tx = shop.cx.db.begin_write().await.unwrap();
    let app = services::Entity::find_by_id("svc_shop").one(&*tx).await.unwrap().unwrap();
    let mut other = app.into_active_model().reset_all();
    other.id = Set("svc_first".into());
    other.slug = Set("first".into());
    services::Entity::insert(other).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
    shop.add_domain_of("svc_first", "dom_a", "first.test", ACTIVE).await;
}

async fn move_to_bin(shop: &Shop, service_id: &str) {
    shop.change(async |tx| {
        services::Entity::update_many()
            .col_expr(services::Column::DeletedAt, Expr::value(1))
            .filter(services::Column::Id.eq(service_id))
            .exec(&**tx)
            .await
            .unwrap()
    })
    .await;
}

#[tokio::test]
async fn an_app_in_the_bin_does_not_hide_a_certificate_that_others_use() {
    both(async |db| {
        let shop = Shop::new(db).await;
        add_app(&shop).await;
        move_to_bin(&shop, "svc_first").await;
        shop.uses_certificate(365, 10).await;
        assert_eq!(shop.events().await, ["domain.certificate_ending"]);
    })
    .await;
}

#[tokio::test]
async fn the_next_app_hears_it_when_the_first_one_goes_to_the_bin() {
    both(async |db| {
        let shop = Shop::new(db).await;
        add_app(&shop).await;
        shop.uses_certificate(365, 10).await;
        let alert = alerts::Entity::find().one(shop.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(alert.service_id.as_deref(), Some("svc_first"));
        // Its places must not learn the domains of the other app.
        let jobs = jobs::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let said = jobs.iter().find_map(|job| job.payload.0["notice"]["text"].as_str()).unwrap();
        assert!(said.contains("used for first.test and 1 domain of another app."), "{said}");

        move_to_bin(&shop, "svc_first").await;
        assert_eq!(shop.events().await, ["domain.certificate_ending", "domain.certificate_ending"]);
        assert_eq!(shop.open().await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_certificate_that_podnest_cannot_renew_is_reported_once() {
    both(async |db| {
        let shop = Shop::new(db).await;
        let set = |since| shop.found.lock().unwrap().not_renewed_since = since;
        shop.found.lock().unwrap().ready = true;
        let now = shop.now();
        set(Some(now));
        shop.finds(false, true).await;
        assert!(shop.events().await.is_empty(), "Caddy may just have begun with it");
        shop.minutes(24 * 60).await;
        shop.finds(false, true).await;
        assert_eq!(
            shop.told().await,
            [("domain.not_renewed".into(), "shop.test gets no new certificate".into())]
        );
        set(None);
        shop.finds(false, true).await;
        assert_eq!(shop.events().await, ["domain.not_renewed", "domain.certificate_ok"]);

        // It leads away, so nobody can renew it. That is one problem.
        set(Some(now));
        shop.finds(true, true).await;
        shop.minutes(60).await;
        shop.finds(true, true).await;
        assert_eq!(shop.events().await[2..], ["domain.away"]);
    })
    .await;
}
