//! The login gate, with these tests in the place of Caddy. The test with a real Caddy and a real
//! app is in `crates/engine/tests/gate.rs`.

mod common;

use std::time::Duration;

use axum::{
    body::Body,
    http::{HeaderMap, Request},
};
use common::Web;
use http_body_util::BodyExt;
use podnest_actions::{
    Actor, LOCAL_SERVER,
    areas::{gate, two_factor::team::RequireTwoFactor},
    run,
    testing::Team,
};
use podnest_core::new_id;
use podnest_db::{
    entities::{environments, members, services, sessions, users},
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const APP: &str = "shop.apps.example.com";
const DASHBOARD: &str = "deploy.example.com";

struct Answer {
    status: u16,
    headers: HeaderMap,
    text: String,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |value| value.to_str().unwrap())
    }

    /// Checks that it is a redirect, and returns where to.
    #[track_caller]
    fn redirect(&self) -> String {
        assert_eq!(self.status, 302, "{}", self.text);
        assert_eq!(self.header("cache-control"), "no-store");
        self.header("location").to_owned()
    }

    /// What the browser sends back.
    fn cookie(&self) -> String {
        self.header("set-cookie").split(';').next().unwrap().to_owned()
    }
}

/// Sends exactly this. `path` starts after `/api/v1`.
async fn get(web: &Web, host: &str, path: &str, headers: &[(&str, &str)]) -> Answer {
    let mut request = Request::builder().uri(format!("/api/v1{path}")).header("host", host);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let answer = web.router.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let (parts, body) = answer.into_parts();
    let text = body.collect().await.unwrap().to_bytes();
    Answer {
        status: parts.status.as_u16(),
        headers: parts.headers,
        text: String::from_utf8(text.to_vec()).unwrap(),
    }
}

/// What Caddy asks before every request to a gated app.
async fn check(web: &Web, service: &str, cookie: &str, more: &[(&str, &str)]) -> Answer {
    check_at(web, APP, service, cookie, more).await
}

async fn check_at(
    web: &Web,
    host: &str,
    service: &str,
    cookie: &str,
    more: &[(&str, &str)],
) -> Answer {
    let mut headers = vec![("x-podnest-service", service), ("cookie", cookie)];
    for (name, value) in [
        ("x-forwarded-method", "GET"),
        ("x-forwarded-uri", "/cart?item=1&size=2"),
        ("accept", "text/html,*/*"),
    ] {
        if !more.iter().any(|(given, _)| *given == name) {
            headers.push((name, value));
        }
    }
    headers.extend(more);
    get(web, host, "/gate/check", &headers).await
}

/// Follows a redirect to an address of the dashboard, as the browser of this session.
async fn on_dashboard(web: &Web, url: &str, session: &str) -> Answer {
    let path = url.strip_prefix("https://deploy.example.com/api/v1").expect(url);
    get(web, DASHBOARD, path, &[("cookie", session)]).await
}

/// Follows a redirect back to the app, as Caddy passes it on.
async fn back(web: &Web, host: &str, service: &str, url: &str, cookie: &str) -> Answer {
    let query = url.strip_prefix(&format!("https://{host}/.podnest/gate?")).expect(url);
    let headers = [("x-podnest-service", service), ("cookie", cookie)];
    get(web, host, &format!("/gate/enter?{query}"), &headers).await
}

/// The whole way in. Returns the cookie that opens the app.
async fn enter(web: &Web, service: &str, session: &str) -> String {
    let first = check(web, service, "", &[]).await;
    let to_app = on_dashboard(web, &first.redirect(), session).await.redirect();
    let done = back(web, APP, service, &to_app, &first.cookie()).await;
    assert_eq!(done.redirect(), format!("https://{APP}/cart?item=1&size=2"));
    done.cookie()
}

async fn new_service(web: &Web, team: &Team, on: bool) -> String {
    let owner = web.session(&team.owner).await;
    let project = web.new_project(&owner, team, "Shop").await;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project))
        .one(web.cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let id = new_id("svc");
    let tx = web.cx.db.begin_write().await.unwrap();
    services::Entity::insert(services::ActiveModel {
        id: Set(id.clone()),
        environment_id: Set(environment.id),
        server_id: Set(LOCAL_SERVER.to_owned()),
        kind: Set(ServiceKind::App),
        name: Set("Shop".to_owned()),
        slug: Set(id.clone()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    gate::save(&tx, &id, on).await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn leave_team(web: &Web, person: &Actor) {
    let tx = web.cx.db.begin_write().await.unwrap();
    members::Entity::delete_many()
        .filter(members::Column::UserId.eq(&person.id))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_member_gets_in_and_a_visitor_does_not() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;

        let refused = check(&web, &service, "", &[]).await;
        assert!(refused.redirect().starts_with("https://deploy.example.com/api/v1/gate/start?"));
        assert!(!refused.redirect().contains(&service), "the link shows nothing about the app");

        let member = web.session(&team.member).await;
        let pass = enter(&web, &service, &member).await;
        assert!(pass.starts_with("__Host-podnest_gate="), "{pass}");
        assert_eq!(check(&web, &service, &pass, &[]).await.status, 204);
        let post = [("x-forwarded-method", "POST"), ("accept", "application/json")];
        assert_eq!(check(&web, &service, &pass, &post).await.status, 204);

        let token = member.split_once('=').unwrap().1;
        assert!(!pass.contains(token), "the app's address never sees the dashboard's session");
        assert!(
            check(&web, &service, &member, &[]).await.status != 204,
            "nor does it open the app"
        );
    })
    .await;
}

#[tokio::test]
async fn the_cookies_stay_in_the_browser_and_on_the_apps_address() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let first = check(&web, &service, "", &[]).await;
        let member = web.session(&team.member).await;
        let to_app = on_dashboard(&web, &first.redirect(), &member).await.redirect();
        let done = back(&web, APP, &service, &to_app, &first.cookie()).await;
        for cookie in [first.header("set-cookie"), done.header("set-cookie")] {
            assert!(cookie.starts_with("__Host-podnest_gate"), "{cookie}");
            for part in ["; Path=/;", "; HttpOnly", "; Secure", "; SameSite=Lax"] {
                assert!(cookie.contains(part), "{part} is missing: {cookie}");
            }
            assert!(!cookie.contains("Domain"), "{cookie}");
        }
    })
    .await;
}

#[tokio::test]
async fn only_pages_lead_to_the_sign_in() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        for more in [
            &[("x-forwarded-method", "POST")][..],
            &[("accept", "application/json")],
            &[("sec-fetch-mode", "cors")],
            &[("sec-fetch-mode", "websocket"), ("upgrade", "websocket")],
        ] {
            let answer = check(&web, &service, "", more).await;
            assert_eq!(answer.status, 401, "{more:?}");
            assert_eq!(answer.header("set-cookie"), "", "{more:?}");
        }
        let page = check(&web, &service, "", &[("sec-fetch-mode", "navigate")]).await;
        assert_eq!(page.status, 302);
    })
    .await;
}

#[tokio::test]
async fn someone_signed_out_signs_in_first_and_then_goes_on() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let first = check(&web, &service, "", &[]).await;
        let sign_in = on_dashboard(&web, &first.redirect(), "").await.redirect();
        let next = sign_in.strip_prefix("/sign-in?next=").expect(&sign_in);
        assert!(next.starts_with("%2Fapi%2Fv1%2Fgate%2Fstart%3Fticket%3D"), "{next}");
        assert!(!next.contains(['/', '\\', '&', '+']), "{next}");
        // The browser decodes it once and opens it after the sign-in.
        let next = next.replace("%2F", "/").replace("%3F", "?").replace("%3D", "=");
        let next = next.replace("%25", "%");
        assert_eq!(format!("https://deploy.example.com{next}"), first.redirect());
    })
    .await;
}

#[tokio::test]
async fn people_who_may_not_see_the_app_stay_out() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        let first = check(&web, &service, "", &[]).await;
        let refused = on_dashboard(&web, &first.redirect(), &stranger).await;
        assert_eq!(refused.status, 403);
        assert!(!refused.text.contains("Shop"), "{}", refused.text);

        // Leaving the team closes the app at once.
        let member = web.session(&team.member).await;
        let pass = enter(&web, &service, &member).await;
        leave_team(&web, &team.member).await;
        assert_eq!(check(&web, &service, &pass, &[]).await.status, 403);
    })
    .await;
}

/// The person has the right, but not the two-factor codes that their team requires.
#[tokio::test]
async fn a_member_without_the_codes_that_the_team_requires_stays_out() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let service = new_service(&web, &team, true).await;
        let pass = enter(&web, &service, &web.session(&team.member).await).await;
        assert_eq!(check(&web, &service, &pass, &[]).await.status, 204);
        let tx = db.begin_write().await.unwrap();
        users::Entity::update_many()
            .col_expr(users::Column::TotpSealed, Expr::value("sealed"))
            .filter(users::Column::Id.eq(&team.owner.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let on = RequireTwoFactor { team_id: team.id.clone(), required: true };
        run(&web.cx, &team.owner, on).await.unwrap();
        assert_ne!(check(&web, &service, &pass, &[]).await.status, 204);
    })
    .await;
}

#[tokio::test]
async fn signing_out_of_podnest_closes_the_app_too() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let member = web.session(&team.member).await;
        let pass = enter(&web, &service, &member).await;
        assert_eq!(web.call(&member, "POST /sign-out", Value::Null).await.status, 204);
        assert_eq!(check(&web, &service, &pass, &[]).await.status, 302);

        // The same when the session ends by itself. In tests it lasts one minute.
        let pass = enter(&web, &service, &web.session(&team.member).await).await;
        team.clock.advance(Duration::from_secs(61));
        assert_eq!(check(&web, &service, &pass, &[]).await.status, 302);
    })
    .await;
}

#[tokio::test]
async fn a_pass_opens_only_its_own_app_at_its_own_address() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let one = new_service(&web, &team, true).await;
        let two = new_service(&web, &team, true).await;
        let pass = enter(&web, &one, &web.session(&team.member).await).await;
        assert_eq!(check(&web, &two, &pass, &[]).await.status, 302);
        assert_eq!(check_at(&web, "other.example.com", &one, &pass, &[]).await.status, 302);
        let broken = format!("{}x", &pass[..pass.len() - 1]);
        assert_eq!(check(&web, &one, &broken, &[]).await.status, 302);
        // A code or a ticket is not a pass.
        let ticket = check(&web, &one, "", &[]).await.redirect();
        let ticket = ticket.split_once("ticket=").unwrap().1.to_owned();
        let ticket = ticket.replace("%3A", ":").replace("%2F", "/");
        let ticket = ticket.replace("%2B", "+").replace("%3D", "=");
        let forged = format!("__Host-podnest_gate={ticket}");
        assert_eq!(check(&web, &one, &forged, &[]).await.status, 302);
    })
    .await;
}

#[tokio::test]
async fn a_link_with_a_code_works_only_in_the_browser_that_asked() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let other = new_service(&web, &team, true).await;
        let member = web.session(&team.member).await;
        let first = check(&web, &service, "", &[]).await;
        let to_app = on_dashboard(&web, &first.redirect(), &member).await.redirect();

        let victim = check(&web, &service, "", &[]).await.cookie();
        for (service, cookie) in
            [(&service, ""), (&service, victim.as_str()), (&other, &first.cookie())]
        {
            let refused = back(&web, APP, service, &to_app, cookie).await;
            assert_eq!(refused.status, 400);
            assert_eq!(refused.header("set-cookie"), "");
        }
        let elsewhere = to_app.replace(APP, "evil.example.com");
        let refused = back(&web, "evil.example.com", &service, &elsewhere, &first.cookie()).await;
        assert_eq!(refused.status, 400);

        team.clock.advance(Duration::from_secs(61));
        let late = back(&web, APP, &service, &to_app, &first.cookie()).await;
        assert_eq!(late.status, 400);
    })
    .await;
}

#[tokio::test]
async fn two_tabs_can_sign_in_at_once() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let member = web.session(&team.member).await;
        let one = check(&web, &service, "", &[]).await;
        let two = check(&web, &service, &one.cookie(), &[]).await;
        assert_eq!(one.cookie(), two.cookie());
        for tab in [one, two] {
            let to_app = on_dashboard(&web, &tab.redirect(), &member).await.redirect();
            assert_eq!(back(&web, APP, &service, &to_app, &tab.cookie()).await.status, 302);
        }
    })
    .await;
}

#[tokio::test]
async fn nobody_is_sent_to_another_website() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let member = web.session(&team.member).await;
        let long = format!("/{}", "a".repeat(5000));
        for path in ["//evil.example", "/\\evil.example", "https://evil.example/", "", &long] {
            let first = check(&web, &service, "", &[("x-forwarded-uri", path)]).await;
            let to_app = on_dashboard(&web, &first.redirect(), &member).await.redirect();
            let done = back(&web, APP, &service, &to_app, &first.cookie()).await;
            assert_eq!(done.redirect(), format!("https://{APP}/"), "{path}");
        }
        for ticket in ["", "ticket=", "ticket=v1:AAAA", "ticket=https%3A%2F%2Fevil.example"] {
            let path = format!("/gate/start?{ticket}");
            let refused = get(&web, DASHBOARD, &path, &[("cookie", &member)]).await;
            assert_eq!(refused.status, 400, "{ticket}");
        }
    })
    .await;
}

#[tokio::test]
async fn an_old_ticket_is_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let first = check(&web, &service, "", &[]).await;
        team.clock.advance(Duration::from_secs(3601));
        let member = web.session(&team.member).await;
        assert_eq!(on_dashboard(&web, &first.redirect(), &member).await.status, 400);
    })
    .await;
}

#[tokio::test]
async fn a_visitor_cannot_ask_as_caddy_through_the_dashboard() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        for host in [DASHBOARD, "DEPLOY.example.com:443", "deploy.example.com.", "a/b", ""] {
            assert_eq!(check_at(&web, host, &service, "", &[]).await.status, 404, "{host}");
        }
        assert_eq!(get(&web, APP, "/gate/check", &[]).await.status, 404, "no service");
        assert_eq!(check(&web, "svc_nope", "", &[]).await.status, 404);
    })
    .await;
}

#[tokio::test]
async fn an_app_without_a_gate_is_open() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, false).await;
        assert_eq!(check(&web, &service, "", &[]).await.status, 204);
    })
    .await;
}

#[tokio::test]
async fn an_admin_switches_the_gate_and_a_member_only_sees_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, false).await;
        let path = format!("/services/{service}/login-gate");
        let (read, put) = (format!("GET {path}"), format!("PUT {path}"));
        let member = web.session(&team.member).await;
        let state = web.call(&member, &read, Value::Null).await.is(200);
        assert_eq!(state, json!({ "on": false }));
        web.call(&member, &put, json!({ "on": true })).await.fails(403, "forbidden");
        web.call("", &read, Value::Null).await.fails(401, "signed_out");

        let admin = web.session(&team.admin).await;
        let plan = web.call(&admin, &format!("{put}?plan=true"), json!({ "on": true })).await;
        assert_eq!(plan.is(200)["change"]["after"], json!({ "login_gate": true }));
        assert_eq!(check(&web, &service, "", &[]).await.status, 204);
        let done = web.call(&admin, &put, json!({ "on": true })).await.is(200);
        assert_eq!(done["on"], true);
        assert!(done["audit_event_id"].is_string());
        assert_eq!(check(&web, &service, "", &[]).await.status, 302, "it applies at once");

        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &read, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn nothing_it_hands_out_is_kept_in_the_database() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let member = web.session(&team.member).await;
        let count =
            || async { sessions::Entity::find().all(web.cx.db.read()).await.unwrap().len() };
        let before = count().await;
        enter(&web, &service, &member).await;
        assert_eq!(count().await, before);
    })
    .await;
}

#[tokio::test]
async fn a_member_of_another_project_stays_out() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let pass = enter(&web, &service, &member).await;
        let other = web.new_project(&owner, &team, "Other").await;
        let tx = web.cx.db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::ProjectId, Expr::value(other))
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(check(&web, &service, &pass, &[]).await.status, 403);
        let first = check(&web, &service, "", &[]).await;
        assert_eq!(on_dashboard(&web, &first.redirect(), &member).await.status, 403);
    })
    .await;
}

#[tokio::test]
async fn the_other_settings_of_the_service_have_nothing_to_do_with_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let owner = web.session(&team.owner).await;
        let line = format!("PATCH /services/{service}");
        web.call(&owner, &line, json!({ "settings": { "memory_mb": 256 } })).await.is(200);
        web.call(&owner, &format!("GET /services/{service}"), Value::Null).await.is(200);
        for value in [Value::Null, json!(false)] {
            web.call(&owner, &line, json!({ "settings": { "login_gate": value } })).await;
            assert_eq!(check(&web, &service, "", &[]).await.status, 302, "it opened: {value}");
        }
    })
    .await;
}

#[tokio::test]
async fn review_the_bin_keeps_the_gate_on() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let owner = web.session(&team.owner).await;
        let one = format!("GET /services/{service}");
        let project = {
            let environment = web.call(&owner, &one, Value::Null).await.is(200);
            let id = environment["environment_id"].as_str().unwrap().to_owned();
            let row = environments::Entity::find_by_id(id).one(web.cx.db.read()).await;
            row.unwrap().unwrap().project_id
        };
        for path in [format!("/services/{service}"), format!("/projects/{project}")] {
            let done = web.call(&owner, &format!("DELETE {path}"), Value::Null).await.is(200);
            assert_eq!(check(&web, &service, "", &[]).await.status, 404, "in the bin: {path}");
            let undo = format!("/audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
            web.call(&owner, &format!("POST {undo}"), Value::Null).await.is(200);
            web.call(&owner, &one, Value::Null).await.is(200);
            assert_eq!(check(&web, &service, "", &[]).await.status, 302, "it opened: {path}");
            assert!(gate::all_on(web.cx.db.read()).await.unwrap().contains(&service));
        }
    })
    .await;
}

#[tokio::test]
async fn review_the_settings_of_the_install_cannot_reach_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let service = new_service(&web, &team, true).await;
        let owner = web.session(&team.owner).await;
        let key = format!("login_gate:{service}");
        // The first team's Owner may change settings, so a refusal is about this name.
        web.call(&owner, "PATCH /settings", json!({ "values": { "name": "Ours" } })).await.is(200);
        for value in [Value::Null, json!(false), json!(true)] {
            let values = json!({ key.clone(): value });
            web.call(&owner, "PATCH /settings", json!({ "values": values }))
                .await
                .fails(400, "invalid");
            let action = podnest_actions::areas::settings::ChangeSettings {
                values: serde_json::from_value(values).unwrap(),
            };
            let refused = podnest_actions::run(&web.cx, &team.owner, action).await;
            assert_eq!(refused.err().unwrap().code(), "invalid");
            assert_eq!(check(&web, &service, "", &[]).await.status, 302, "it opened");
        }
        let shown = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert!(!shown.to_string().contains("login_gate"), "{shown}");
    })
    .await;
}
