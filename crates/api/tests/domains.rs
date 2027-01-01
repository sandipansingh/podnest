//! The domains of an app. Where they lead is tested in `crates/engine/tests/domains.rs`.

mod common;

use common::Web;
use podnest_actions::{
    areas::domains::{
        ACTIVE, Check, DnsAccount, MadeRecord, Records, STATE, WILDCARD, Wildcard, save,
        save_records,
    },
    testing::Team,
};
use podnest_db::{
    entities::{domains, settings},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

async fn app(web: &Web, owner: &str, team: &Team) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"], "kind": "app", "name": "Web",
    });
    let made = web.call(owner, "POST /services", new).await.is(200);
    made["id"].as_str().unwrap().to_owned()
}

/// What `engine` writes after it looked.
async fn engine_says(web: &Web, id: &str, status: &str, check: Check) {
    let tx = web.cx.db.begin_write().await.unwrap();
    let row = domains::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
    let mut row = row.into_active_model();
    row.status = Set(status.to_owned());
    row.update(&*tx).await.unwrap();
    save(&tx, id, &check).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_domain_is_added_followed_changed_and_removed() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let path = format!("/services/{}/domains", app(&web, &owner, &team).await);
        let new = json!({ "host": "Shop.com", "port": 4000, "redirect_to": null });
        let made = web.call(&owner, &format!("POST {path}"), new).await.is(200);
        let id = made["id"].as_str().unwrap();
        let one = format!("{path}/{id}");
        let read = async || web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        let more = web.call(&owner, &format!("POST {path}"), json!({ "host": "b.com" })).await;
        let more = more.is(200)["id"].clone();
        let page = async |query: &str| {
            web.call(&owner, &format!("GET {path}?limit=1{query}"), Value::Null).await.is(200)
        };
        let first = page("").await;
        assert_eq!(
            (first["items"].as_array().unwrap().len(), &first["items"][0]["id"]),
            (1, &json!(id))
        );
        let second = page(&format!("&after={}", first["next"].as_str().unwrap())).await;
        assert_eq!(second["items"][0]["id"], more);
        let more = format!("DELETE {path}/{}", more.as_str().unwrap());
        web.call(&owner, &more, Value::Null).await.is(200);

        let domain = read().await;
        assert_eq!((&domain["host"], &domain["path"]), (&json!("shop.com"), &json!("/")));
        assert_eq!(
            (&domain["status"], &domain["dns_record"]),
            (&json!("waiting_for_dns"), &Value::Null)
        );

        let now = web.cx.clock.now_ms();
        let found = Check {
            record: Some("A shop.com 203.0.113.7".into()),
            proof: Some("TXT _podnest.shop.com podnest-team=1f".into()),
            problem: Some("It leads elsewhere.".into()),
            ..Default::default()
        };
        engine_says(&web, id, "waiting_for_dns", found.clone()).await;
        let domain = read().await;
        assert_eq!(domain["dns_record"], "A shop.com 203.0.113.7");
        assert_eq!(domain["proof_record"], "TXT _podnest.shop.com podnest-team=1f");
        assert_eq!(domain["problem"], "It leads elsewhere.");

        for (ready, since, status) in [
            (false, now - 1000, "waiting_for_certificate"),
            (false, now - 3_600_000, "failed"),
            (true, now - 3_600_000, "live"),
        ] {
            let check = Check { ready, active_since: Some(since), ..found.clone() };
            engine_says(&web, id, ACTIVE, check).await;
            assert_eq!(read().await["status"], status);
        }

        let edit = json!({ "port": null, "headers": { "X-Frame-Options": "DENY" } });
        web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);
        let edit = json!({ "redirect_to": "www.shop.com" });
        web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);
        let domain = read().await;
        assert_eq!(domain["port"], Value::Null);
        assert_eq!(domain["headers"], json!({ "X-Frame-Options": "DENY" }));
        assert_eq!(domain["redirect_to"], "www.shop.com");
        let edit = json!({ "access_rules": {} });
        web.call(&owner, &format!("PATCH {one}"), edit).await.fails(501, "not_built_yet");

        web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        let list = web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
    })
    .await;
}

#[tokio::test]
async fn the_names_of_podnest_itself_are_not_given_away() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let path = format!("/services/{}/domains", app(&web, &owner, &team).await);
        for host in [
            "deploy.example.com",
            "Apps.example.com",
            "x.apps.example.com",
            "a.b.apps.example.com.",
            // It would take visitors of the dashboard, or of other apps.
            "*.example.com",
            "*.apps.example.com",
            "*.x.apps.example.com",
        ] {
            let answer = web.call(&owner, &format!("POST {path}"), json!({ "host": host })).await;
            answer.fails(400, "invalid");
        }
        for host in ["myapps.example.com", "example.com", "*.myapps.example.com"] {
            web.call(&owner, &format!("POST {path}"), json!({ "host": host })).await.is(200);
        }
    })
    .await;
}

#[tokio::test]
async fn another_team_cannot_see_or_touch_a_domain() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        let path = format!("/services/{}/domains", app(&web, &owner, &team).await);
        let new = json!({ "host": "shop.com" });
        let made = web.call(&owner, &format!("POST {path}"), new).await.is(200);
        let one = format!("{path}/{}", made["id"].as_str().unwrap());
        for (line, body) in [
            (format!("GET {path}"), Value::Null),
            (format!("GET {one}"), Value::Null),
            (format!("POST {path}"), json!({ "host": "b.com" })),
            (format!("PATCH {one}"), json!({ "port": 1 })),
            (format!("DELETE {one}"), Value::Null),
        ] {
            web.call(&stranger, &line, body).await.fails(404, "not_found");
        }
    })
    .await;
}

#[tokio::test]
async fn the_certificate_of_the_apps_domain_is_explained() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let web = Web::with_config(&cx, |config| config.tls_internal = false);
        let owner = web.session(&team.owner).await;
        let read = async || web.call(&owner, "GET /domains/wildcard", Value::Null).await.is(200);
        let missing = read().await;
        assert_eq!(
            (&missing["host"], &missing["state"]),
            (&json!("*.apps.example.com"), &json!("missing"))
        );

        let now = web.cx.clock.now_ms();
        for (expires_at, problem, state) in [
            (None, Some("The DNS account does not hold it."), "failed"),
            (Some(now + 1000), None, "ready"),
            // The renewal failed, but the old one is still good.
            (Some(now + 1000), Some("Not reached."), "ready"),
            (Some(now - 1000), Some("Not reached."), "failed"),
        ] {
            let found =
                Wildcard { expires_at, problem: problem.map(str::to_owned), ..Default::default() };
            let tx = web.cx.db.begin_write().await.unwrap();
            settings::Entity::delete_many()
                .filter(settings::Column::Key.eq(WILDCARD))
                .exec(&*tx)
                .await
                .unwrap();
            let row = settings::ActiveModel {
                id: Set(podnest_core::new_id("set")),
                key: Set(WILDCARD.to_owned()),
                value: Set(Some(Json(json!(found)))),
                ..Default::default()
            };
            settings::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            let shown = read().await;
            assert_eq!((&shown["state"], &shown["problem"]), (&json!(state), &json!(problem)));
        }

        let other = Team::add(&web.cx, "other").await;
        let other = web.session(&other.owner).await;
        let refused = web.call(&other, "GET /domains/wildcard", Value::Null).await;
        assert!(refused.status == 403 || refused.status == 404, "{}", refused.status);
    })
    .await;
}

#[tokio::test]
async fn a_connected_dns_account_offers_to_make_the_record() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let path = format!("/services/{}/domains", app(&web, &owner, &team).await);
        let new = json!({ "host": "shop.com" });
        let made = web.call(&owner, &format!("POST {path}"), new).await.is(200);
        let id = made["id"].as_str().unwrap();
        let one = format!("{path}/{id}");
        let shown = async || {
            web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200)["dns_account"]
                .clone()
        };
        assert_eq!(shown().await, Value::Null);

        let record = "A shop.com 203.0.113.7";
        let check = Check { record: Some(record.into()), ..Default::default() };
        engine_says(&web, id, "waiting_for_dns", check).await;
        let account = DnsAccount {
            connection_id: "con_1".into(),
            name: "Our DNS".into(),
            zone_id: "z1".into(),
            zone: "shop.com".into(),
        };
        let says = async |records: &Records| {
            let tx = web.cx.db.begin_write().await.unwrap();
            save_records(&tx, id, records).await.unwrap();
            tx.commit().await.unwrap();
        };
        let mut records = Records { account: Some(account.clone()), ..Default::default() };
        says(&records).await;
        let offer = shown().await;
        assert_eq!((&offer["state"], &offer["missing"]), (&json!("possible"), &json!([record])));
        assert_eq!((&offer["account"], &offer["zone"]), (&json!("Our DNS"), &json!("shop.com")));

        let create = format!("POST {one}/records");
        let plan = web.call(&owner, &format!("{create}?plan=true"), Value::Null).await;
        assert!(plan.text.contains(record), "{}", plan.text);
        assert_eq!(shown().await["state"], "possible", "a plan changes nothing");
        web.call(&owner, &create, Value::Null).await.is(200);
        assert_eq!(shown().await["state"], "working");

        records.problem = Some("There is already a record.".into());
        says(&records).await;
        let failed = shown().await;
        assert_eq!((&failed["state"], &failed["missing"]), (&json!("failed"), &json!([record])));

        records.problem = None;
        records.made = vec![MadeRecord { record: record.into(), account, sure: true }];
        says(&records).await;
        let there = shown().await;
        assert_eq!((&there["state"], &there["made"]), (&json!("made"), &json!([record])));
        let plan = web.call(&owner, &format!("DELETE {one}?plan=true"), Value::Null).await;
        assert!(
            plan.text.contains("Podnest also removes what it made at Our DNS"),
            "{}",
            plan.text
        );

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        for line in [&create, &format!("DELETE {one}/records")] {
            web.call(&stranger, line, Value::Null).await.fails(404, "not_found");
        }
        web.call(&owner, &format!("DELETE {one}/records"), Value::Null).await.is(200);
        assert_eq!(shown().await["state"], "working");
    })
    .await;
}

#[tokio::test]
async fn the_certificate_of_a_star_is_offered_followed_and_stopped() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let path = format!("/services/{}/domains", app(&web, &owner, &team).await);
        let add = async |host: &str| {
            let made = web.call(&owner, &format!("POST {path}"), json!({ "host": host })).await;
            made.is(200)["id"].as_str().unwrap().to_owned()
        };
        let plain = add("shop.com").await;
        let id = add("*.shop.com").await;
        let shown = async |id: &str| {
            let line = format!("GET {path}/{id}");
            web.call(&owner, &line, Value::Null).await.is(200)["star_certificate"].clone()
        };
        assert_eq!(shown(&plain).await, Value::Null);
        assert_eq!(shown(&id).await["state"], "no_account");
        let choose = format!("POST {path}/{id}/certificate");
        web.call(&owner, &choose, Value::Null).await.fails(409, "conflict");

        let account = DnsAccount {
            connection_id: "con_1".into(),
            name: "Our DNS".into(),
            zone_id: "z1".into(),
            zone: "shop.com".into(),
        };
        let tx = web.cx.db.begin_write().await.unwrap();
        for id in [&plain, &id] {
            let records = Records {
                team_id: team.id.clone(),
                account: Some(account.clone()),
                ..Default::default()
            };
            save_records(&tx, id, &records).await.unwrap();
        }
        tx.commit().await.unwrap();
        // For a name that only the DNS at home knows.
        let anyway = format!("{path}/{plain}/anyway");
        let admin = web.session(&team.admin).await;
        let force = format!("POST {anyway}");
        web.call(&admin, &force, Value::Null).await.fails(403, "forbidden");
        web.call(&owner, &force, Value::Null).await.is(200);
        let used = async || {
            let line = format!("GET {path}/{plain}");
            web.call(&owner, &line, Value::Null).await.is(200)["used_anyway"].clone()
        };
        assert_eq!(used().await, true);
        web.call(&admin, &format!("DELETE {anyway}"), Value::Null).await.is(200);
        assert_eq!(used().await, false);

        // A single name gets one by itself too, so this is only another way.
        assert_eq!(shown(&plain).await["state"], "possible");
        let choose_plain = format!("POST {path}/{plain}/certificate");
        web.call(&owner, &choose_plain, Value::Null).await.is(200);
        assert_eq!(shown(&plain).await["state"], "working");
        let offer = shown(&id).await;
        assert_eq!((&offer["state"], &offer["account"]), (&json!("possible"), &json!("Our DNS")));

        web.call(&owner, &format!("{choose}?plan=true"), Value::Null).await.is(200);
        assert_eq!(shown(&id).await["state"], "possible", "a plan changes nothing");
        web.call(&owner, &choose, Value::Null).await.is(200);
        assert_eq!(shown(&id).await["state"], "working");

        let state = Wildcard { problem: Some("Not reached.".into()), ..Default::default() };
        let tx = web.cx.db.begin_write().await.unwrap();
        let row = settings::ActiveModel {
            id: Set(podnest_core::new_id("set")),
            key: Set(format!("{STATE}{id}")),
            value: Set(Some(Json(json!(state)))),
            value_sealed: Set(Some("SEALED".to_owned().into())),
        };
        settings::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let failed = shown(&id).await;
        assert_eq!(
            (&failed["state"], &failed["problem"]),
            (&json!("failed"), &json!("Not reached."))
        );
        assert!(!failed.to_string().contains("SEALED"), "a key never leaves");

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        let stop = format!("DELETE {path}/{id}/certificate");
        for line in [&choose, &stop] {
            web.call(&stranger, line, Value::Null).await.fails(404, "not_found");
        }
        web.call(&owner, &stop, Value::Null).await.is(200);
        assert_eq!(shown(&id).await["state"], "possible");
    })
    .await;
}
