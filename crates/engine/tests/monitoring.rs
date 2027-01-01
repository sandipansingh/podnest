//! Sites, disks and servers in trouble, from the check to the message at a stand-in webhook.

mod monitoring_common;

use std::{sync::atomic::Ordering, time::Duration};

use monitoring_common::{GB, Install, answer};
use podnest_actions::areas::{deploys::set_stopped, notifications};
use podnest_core::new_id;
use podnest_db::{
    entities::{
        alerts, deploys, domains, environments, jobs, previews, projects, services, settings,
        uptime_checks,
    },
    kinds::{AlertState, EnvironmentKind},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, PaginatorTrait, sea_query::Expr},
    testing::both,
    values::Json,
};
use podnest_integrations::notifications::{Fact, Level, Notice};
use serde_json::json;

async fn alert(install: &Install) -> alerts::Model {
    alerts::Entity::find().one(install.db.read()).await.unwrap().expect("an alert")
}

#[tokio::test]
async fn a_site_that_goes_down_sends_one_alert_and_one_when_it_is_back() {
    both(async |db| {
        let install = Install::new(db).await;
        install.minute().await;
        answer(&install.site, 502).await;
        install.minute().await;
        assert_eq!(install.work().await, 0, "one failed check may be a hiccup");
        for _ in 0..3 {
            install.minute().await;
            install.work().await;
        }
        let sent = install.sent().await;
        assert_eq!(sent, [("site.down".into(), "my-shop is down".into())]);
        let open = alert(&install).await;
        assert_eq!((open.rule.as_str(), open.state), ("site.down", AlertState::Open));
        assert_eq!(open.service_id.as_deref(), Some(install.service_id.as_str()));
        assert_eq!(open.team_id, install.team_id);

        answer(&install.site, 200).await;
        install.minute().await;
        install.work().await;
        assert_eq!(install.events().await, ["site.down", "site.back"]);
        let closed = alert(&install).await;
        assert_eq!(closed.state, AlertState::Closed);
        assert!(closed.closed_at.unwrap() > closed.opened_at);
    })
    .await;
}

#[tokio::test]
async fn a_site_that_does_not_answer_at_all_is_down() {
    both(async |db| {
        let install = Install::new(db).await;
        let tx = install.db.begin_write().await.unwrap();
        domains::Entity::update_many()
            // Nobody listens on port 1.
            .col_expr(domains::Column::Host, Expr::value("127.0.0.1:1"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        install.minute().await;
        install.minute().await;
        install.work().await;
        assert_eq!(install.events().await, ["site.down"]);
    })
    .await;
}

#[tokio::test]
async fn every_check_of_a_site_is_saved() {
    both(async |db| {
        let install = Install::new(db).await;
        install.minute().await;
        // A redirect or a missing page is an answer too.
        answer(&install.site, 404).await;
        install.minute().await;
        answer(&install.site, 500).await;
        install.minute().await;
        let mut checks = uptime_checks::Entity::find().all(install.db.usage()).await.unwrap();
        checks.sort_by_key(|check| check.at);
        assert_eq!(checks.iter().map(|check| check.ok).collect::<Vec<_>>(), [true, true, false]);
        assert!(checks.iter().all(|check| check.service_id == install.service_id));
    })
    .await;
}

#[tokio::test]
async fn old_checks_are_removed() {
    both(async |db| {
        let install = Install::new(db).await;
        install.minute().await;
        install.clock.advance(Duration::from_secs(31 * 24 * 60 * 60));
        install.minute().await;
        assert_eq!(uptime_checks::Entity::find().count(install.db.usage()).await.unwrap(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_full_disk_sends_one_alert_and_one_when_there_is_room() {
    both(async |db| {
        let install = Install::new(db).await;
        install.minute().await;
        *install.host.free_bytes.lock().unwrap() = 15 * GB;
        for _ in 0..3 {
            install.minute().await;
            install.work().await;
        }
        let full = ("disk.full".to_owned(), "The disk of main is 85% full".to_owned());
        assert_eq!(install.sent().await, [full]);
        assert_eq!(alert(&install).await.server_id.as_deref(), Some(install.server_id.as_str()));

        // Just below the limit it would go back and forth.
        *install.host.free_bytes.lock().unwrap() = 21 * GB;
        install.minute().await;
        assert_eq!(install.work().await, 0);
        *install.host.free_bytes.lock().unwrap() = 40 * GB;
        install.minute().await;
        install.work().await;
        assert_eq!(install.events().await, ["disk.full", "disk.ok"]);
    })
    .await;
}

#[tokio::test]
async fn a_lost_server_sends_one_alert_and_nothing_about_its_sites() {
    both(async |db| {
        let install = Install::new(db).await;
        install.minute().await;
        let asked = install.host.asked.load(Ordering::SeqCst);
        install.set_server("offline").await;
        answer(&install.site, 502).await;
        for _ in 0..3 {
            install.minute().await;
            install.work().await;
        }
        let lost = ("server.lost".to_owned(), "The server main does not answer".to_owned());
        assert_eq!(install.sent().await, [lost]);
        assert_eq!(
            install.host.asked.load(Ordering::SeqCst),
            asked,
            "its disk is not asked either"
        );

        answer(&install.site, 200).await;
        install.set_server("online").await;
        install.minute().await;
        install.work().await;
        assert_eq!(install.events().await, ["server.lost", "server.back"]);
    })
    .await;
}

#[tokio::test]
async fn a_server_that_was_removed_leaves_no_alert() {
    both(async |db| {
        let install = Install::new(db).await;
        for rule in ["server.lost", "disk.full", "server.memory_high"] {
            let tx = install.db.begin_write().await.unwrap();
            alerts::ActiveModel {
                id: Set(new_id("alr")),
                team_id: Set(install.team_id.clone()),
                server_id: Set(Some("srv_gone".into())),
                rule: Set(rule.into()),
                state: Set(AlertState::Open),
                ..Default::default()
            }
            .insert(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        install.minute().await;
        let all = alerts::Entity::find().all(install.db.read()).await.unwrap();
        assert!(all.iter().all(|alert| alert.state == AlertState::Closed), "{all:?}");
        assert_eq!(install.work().await, 0, "nobody needs a message about it");
    })
    .await;
}

#[tokio::test]
async fn sites_are_left_alone_while_it_is_switched_off() {
    both(async |db| {
        let install = Install::new(db).await;
        answer(&install.site, 502).await;
        install.minute().await;
        install.minute().await;
        install.work().await;
        assert_eq!(alert(&install).await.state, AlertState::Open);

        install.switch(false).await;
        install.site.reset().await;
        install.minute().await;
        install.minute().await;
        assert_eq!(install.work().await, 0);
        assert!(install.site.received_requests().await.unwrap().is_empty());
        // Nobody looks at it any more, so it must not stay open for ever.
        assert_eq!(alert(&install).await.state, AlertState::Closed);
    })
    .await;
}

#[tokio::test]
async fn lost_servers_and_full_disks_are_reported_even_when_it_is_switched_off() {
    both(async |db| {
        let install = Install::new(db).await;
        install.switch(false).await;
        *install.host.free_bytes.lock().unwrap() = GB;
        install.minute().await;
        install.set_server("offline").await;
        install.minute().await;
        install.work().await;
        assert_eq!(install.events().await, ["disk.full", "server.lost"]);
    })
    .await;
}

#[tokio::test]
async fn the_disk_of_podnests_own_server_is_checked() {
    both(async |db| {
        let install = Install::new(db).await;
        // What the first start writes. Nobody tests the connection to the server itself.
        install.set_server("ok").await;
        *install.host.free_bytes.lock().unwrap() = GB;
        install.minute().await;
        install.work().await;
        assert_eq!(install.events().await, ["disk.full"]);
    })
    .await;
}

#[tokio::test]
async fn a_server_that_was_never_connected_is_not_lost() {
    both(async |db| {
        let install = Install::new(db).await;
        install.set_server("waiting").await;
        install.minute().await;
        assert_eq!(install.work().await, 0);
        assert_eq!(install.host.asked.load(Ordering::SeqCst), 0);
    })
    .await;
}

#[tokio::test]
async fn a_deleted_site_closes_its_alert_without_a_message() {
    both(async |db| {
        let install = Install::new(db).await;
        answer(&install.site, 502).await;
        install.minute().await;
        install.minute().await;
        install.work().await;
        let tx = install.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::DeletedAt, Expr::value(1_i64))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        install.minute().await;
        assert_eq!(install.work().await, 0);
        assert_eq!(alert(&install).await.state, AlertState::Closed);
    })
    .await;
}

#[tokio::test]
async fn an_app_that_a_person_stopped_is_not_down() {
    both(async |db| {
        let install = Install::new(db).await;
        answer(&install.site, 503).await;
        let app = services::Entity::find().one(install.db.read()).await.unwrap().unwrap();
        let tx = install.db.begin_write().await.unwrap();
        set_stopped(&tx, &app.id, true).await.unwrap();
        tx.commit().await.unwrap();
        install.minute().await;
        install.minute().await;
        assert_eq!(install.work().await, 0);
    })
    .await;
}

/// Its uptime needs an answer to a visitor, and there are none.
#[tokio::test]
async fn an_app_without_visitors_is_not_down() {
    both(async |db| {
        let install = Install::new(db).await;
        answer(&install.site, 503).await;
        let visits = async || install.site.received_requests().await.unwrap().len();
        let save = async |app: serde_json::Value, live: serde_json::Value| {
            let tx = install.db.begin_write().await.unwrap();
            let column = services::Column::Settings;
            let all = services::Entity::update_many().col_expr(column, Expr::value(Json(app)));
            all.exec(&*tx).await.unwrap();
            let column = deploys::Column::Settings;
            let all = deploys::Entity::update_many().col_expr(column, Expr::value(Json(live)));
            all.exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        for app in ["private", "nobody"] {
            save(json!({ "reach": app }), json!({})).await;
            install.minute().await;
        }
        // Open again, but the live version still opens no port.
        save(json!({}), json!({ "reach": "nobody" })).await;
        install.minute().await;
        install.minute().await;
        assert_eq!(install.work().await, 0);
        assert_eq!(visits().await, 0);
        save(json!({}), json!({})).await;
        install.minute().await;
        assert_eq!(visits().await, 1);
    })
    .await;
}

/// The text of the first message that reached the webhook.
async fn text_of(install: &Install) -> String {
    let requests = install.webhook.received_requests().await.unwrap();
    let body: serde_json::Value = requests[0].body_json().unwrap();
    body["text"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn an_app_that_is_known_to_crash_is_not_also_reported_as_down() {
    both(async |db| {
        let install = Install::new(db).await;
        let service = services::Entity::find().one(install.db.read()).await.unwrap().unwrap();
        let project = projects::Entity::find().one(install.db.read()).await.unwrap().unwrap();
        let tx = install.db.begin_write().await.unwrap();
        alerts::Entity::insert(alerts::ActiveModel {
            id: Set("alr_crash".into()),
            team_id: Set(project.team_id),
            service_id: Set(Some(service.id)),
            server_id: Set(None),
            rule: Set("app.crashing".into()),
            state: Set(AlertState::Open),
            opened_at: Set(1),
            closed_at: Set(None),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        answer(&install.site, 502).await;
        install.minute().await;
        install.minute().await;
        assert_eq!(install.work().await, 0);

        // It stopped crashing, but still does not work.
        let tx = install.db.begin_write().await.unwrap();
        alerts::Entity::update_many()
            .col_expr(alerts::Column::State, Expr::value(AlertState::Closed))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        install.minute().await;
        assert_eq!(install.work().await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_site_in_maintenance_is_not_down() {
    both(async |db| {
        let install = Install::new(db).await;
        answer(&install.site, 503).await;
        let tx = install.db.begin_write().await.unwrap();
        settings::Entity::insert(settings::ActiveModel {
            id: Set("set_rules".into()),
            key: Set(format!("site_rules:{}", install.service_id)),
            value: Set(Some(Json(json!({
                "maintenance": true, "pages": {}, "allow_ips": [], "block_ips": [],
                "headers": {}, "login": null
            })))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        install.minute().await;
        install.minute().await;
        assert_eq!(install.work().await, 0);

        let tx = install.db.begin_write().await.unwrap();
        settings::Entity::delete_by_id("set_rules").exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        install.minute().await;
        install.minute().await;
        assert_eq!(install.work().await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_site_whose_project_or_environment_is_in_the_bin_is_not_down() {
    both(async |db| {
        let install = Install::new(db).await;
        answer(&install.site, 502).await;
        for project in [true, false] {
            let tx = install.db.begin_write().await.unwrap();
            let (inside, outside) = if project { (None, Some(1_i64)) } else { (Some(1_i64), None) };
            projects::Entity::update_many()
                .col_expr(projects::Column::DeletedAt, Expr::value(outside))
                .exec(&*tx)
                .await
                .unwrap();
            environments::Entity::update_many()
                .col_expr(environments::Column::DeletedAt, Expr::value(inside))
                .exec(&*tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            install.minute().await;
            install.minute().await;
            assert_eq!(install.work().await, 0, "the project: {project}");
        }
    })
    .await;
}

fn notice() -> Notice {
    Notice {
        event: "deploy.failed".into(),
        level: Level::Error,
        title: "my-shop did not deploy".into(),
        text: "Two\nlines".into(),
        facts: vec![Fact { name: "Branch".into(), value: "main".into() }],
        url: Some("https://deploy.example.com/x".into()),
        at_ms: 5,
    }
}

#[tokio::test]
async fn any_area_can_send_a_message_and_it_arrives_unchanged() {
    both(async |db| {
        let install = Install::new(db).await;
        let tx = install.db.begin_write().await.unwrap();
        notifications::send(&tx, &install.clock, &install.team_id, &notice()).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(install.work().await, 1);
        let request = &install.webhook.received_requests().await.unwrap()[0];
        let body: serde_json::Value = request.body_json().unwrap();
        assert_eq!(body, serde_json::to_value(notice()).unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_target_only_gets_the_events_it_asked_for() {
    both(async |db| {
        let install = Install::new(db).await;
        let url = install.webhook.uri();
        for events in [json!([]), json!(["site.*"]), json!(["deploy.ready"]), json!(["deploy.*"])] {
            install.add_target(&url, events).await;
        }
        install.add_target(&url, json!(["deploy.failed", "deploy.*"])).await;
        let tx = install.db.begin_write().await.unwrap();
        notifications::send(&tx, &install.clock, &install.team_id, &notice()).await.unwrap();
        tx.commit().await.unwrap();
        // The first target gets everything.
        assert_eq!(install.work().await, 3);
    })
    .await;
}

#[tokio::test]
async fn only_the_first_teams_sites_are_asked_in_a_private_network() {
    both(async |db| {
        let install = Install::new(db).await;
        // Nobody answers there, so for the first team it only takes long.
        install.set_host("10.255.255.1:1").await;
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(1), install.minute()).await.ok();
        }
        install.work().await;
        if !install.events().await.is_empty() {
            assert!(!text_of(&install).await.contains("private network"));
            return;
        }

        install.set_first_team("team_other").await;
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(5), install.minute()).await.unwrap();
            install.work().await;
        }
        assert_eq!(install.events().await, ["site.down"]);
        assert_eq!(
            text_of(&install).await,
            "http://10.255.255.1:1/ leads to a private network. \
            Podnest asks those only for the team that owns this install."
        );
    })
    .await;
}

#[tokio::test]
async fn no_site_is_asked_at_the_address_of_a_clouds_own_page() {
    both(async |db| {
        let install = Install::new(db).await;
        install.set_host("169.254.169.254").await;
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(5), install.minute()).await.unwrap();
        }
        install.work().await;
        assert_eq!(install.events().await, ["site.down"]);
        assert!(text_of(&install).await.contains("leads to this server itself"));
    })
    .await;
}

#[tokio::test]
async fn only_the_first_team_sends_into_a_private_network() {
    both(async |db| {
        let install = Install::new(db).await;
        // Nobody answers there, so for the first team it only takes long.
        install.add_target("http://10.255.255.1:1", json!(["private"])).await;
        let private = Notice { event: "private".into(), ..notice() };
        let error = async || {
            let tx = install.db.begin_write().await.unwrap();
            notifications::send(&tx, &install.clock, &install.team_id, &private).await.unwrap();
            tx.commit().await.unwrap();
            let work = install.work_with_errors();
            let errors = tokio::time::timeout(Duration::from_secs(1), work).await;
            errors.ok()?.into_iter().flatten().next()
        };
        assert!(!error().await.unwrap_or_default().contains("private network"));

        install.set_first_team("team_other").await;
        assert!(error().await.unwrap().contains("private network"));
    })
    .await;
}

#[tokio::test]
async fn a_message_that_does_not_arrive_is_tried_again() {
    both(async |db| {
        let install = Install::new(db).await;
        answer(&install.webhook, 503).await;
        let tx = install.db.begin_write().await.unwrap();
        notifications::send(&tx, &install.clock, &install.team_id, &notice()).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(install.work().await, 1);
        assert_eq!(install.work().await, 0, "not right away");
        answer(&install.webhook, 204).await;
        install.clock.advance(Duration::from_secs(60));
        assert_eq!(install.work().await, 1);
        assert_eq!(install.events().await, ["deploy.failed"]);

        // It does not go on for ever.
        answer(&install.webhook, 503).await;
        let tx = install.db.begin_write().await.unwrap();
        notifications::send(&tx, &install.clock, &install.team_id, &notice()).await.unwrap();
        tx.commit().await.unwrap();
        let mut tries = 0;
        for _ in 0..10 {
            tries += install.work().await;
            install.clock.advance(Duration::from_secs(60 * 60));
        }
        assert_eq!(tries, 4);
    })
    .await;
}

#[tokio::test]
async fn a_test_message_is_sent_once_and_the_reason_can_be_shown() {
    both(async |db| {
        let install = Install::new(db).await;
        answer(&install.webhook, 503).await;
        let target_id = install.add_target(&install.webhook.uri(), json!([])).await;
        let payload = notifications::Payload {
            handler: notifications::HANDLER.into(),
            target_id,
            failed_tries: 0,
            once: true,
            notice: serde_json::to_value(notice()).unwrap(),
        };
        let tx = install.db.begin_write().await.unwrap();
        let id = notifications::enqueue(&tx, payload, 0).await.unwrap();
        tx.commit().await.unwrap();
        install.work().await;
        install.clock.advance(Duration::from_secs(60 * 60));
        assert_eq!(install.work().await, 0);
        let job = jobs::Entity::find_by_id(id).one(install.db.read()).await.unwrap().unwrap();
        assert_eq!(job.error.unwrap(), "Webhook answered with the error 503.");
    })
    .await;
}

#[tokio::test]
async fn a_place_for_one_app_hears_only_about_that_app() {
    both(async |db| {
        let install = Install::new(db).await;
        let url = install.webhook.uri();
        let environment = environments::Entity::find().one(install.db.read()).await.unwrap();
        let environment = environment.unwrap();
        let mine = &install.service_id;
        // Beside the place of the whole team, which hears everything.
        for only in [mine, "svc_other", &environment.project_id, "prj_other"] {
            install.add_target_for(&url, only).await;
        }
        for (about, places) in [
            (Some(mine.as_str()), 3),
            // An app that is gone for good belongs to no project any more.
            (Some("svc_other"), 2),
            (Some("svc_new"), 1),
            // Such as a full disk.
            (None, 1),
        ] {
            let tx = install.db.begin_write().await.unwrap();
            let (clock, team) = (&install.clock, &install.team_id);
            notifications::send_about(&tx, clock, team, about, &notice()).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(install.work().await, places, "{about:?}");
        }
        let tx = install.db.begin_write().await.unwrap();
        notifications::send(&tx, &install.clock, &install.team_id, &notice()).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(install.work().await, 1, "what is not about an app");
    })
    .await;
}

#[tokio::test]
async fn a_place_for_one_app_hears_that_its_site_is_down_and_back_but_nothing_about_the_server() {
    both(async |db| {
        let install = Install::new(db).await;
        install.pause_targets().await;
        let url = install.webhook.uri();
        install.add_target_for(&url, &install.service_id).await;
        install.add_target_for(&url, "svc_other").await;
        *install.host.free_bytes.lock().unwrap() = 15 * GB;
        answer(&install.site, 502).await;
        install.minute().await;
        install.minute().await;
        answer(&install.site, 200).await;
        install.minute().await;
        install.work().await;
        assert_eq!(install.events().await, ["site.down", "site.back"]);
    })
    .await;
}

#[tokio::test]
async fn a_preview_of_an_app_counts_as_that_app() {
    both(async |db| {
        let install = Install::new(db).await;
        install.pause_targets().await;
        install.add_target_for(&install.webhook.uri(), &install.service_id).await;
        let app = services::Entity::find().one(install.db.read()).await.unwrap().unwrap();
        let live = environments::Entity::find().one(install.db.read()).await.unwrap().unwrap();
        let tx = install.db.begin_write().await.unwrap();
        environments::Entity::insert(environments::ActiveModel {
            id: Set("env_pull".into()),
            project_id: Set(live.project_id),
            name: Set("pull-7".into()),
            kind: Set(EnvironmentKind::Preview),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        previews::Entity::insert(previews::ActiveModel {
            id: Set("prv_1".into()),
            service_id: Set(app.id.clone()),
            environment_id: Set("env_pull".into()),
            pull_request: Set(7),
            branch: Set("new".into()),
            closed_at: Set(None),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        services::Entity::insert(services::ActiveModel {
            id: Set("svc_pull".into()),
            slug: Set("my-shop-7".into()),
            environment_id: Set("env_pull".into()),
            live_deploy_id: Set(None),
            ..app.into()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let (clock, team) = (&install.clock, &install.team_id);
        notifications::send_about(&tx, clock, team, Some("svc_pull"), &notice()).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(install.work().await, 1);
    })
    .await;
}
