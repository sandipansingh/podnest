//! The rules of a site through the API. What Caddy makes of them is tested in
//! `crates/engine/tests/site_rules.rs`.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::testing::both;
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse";

/// The path of the rules of a new app.
async fn new_app(web: &Web, owner: &str, team: &Team) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"], "kind": "app", "name": "Web",
    });
    let made = web.call(owner, "POST /services", new).await.is(200);
    format!("/services/{}/site-rules", made["id"].as_str().unwrap())
}

#[tokio::test]
async fn rules_are_read_and_changed_one_by_one() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let path = new_app(&web, &owner, &team).await;
        let read = async || web.call(&owner, &format!("GET {path}"), Value::Null).await.is(200);
        let change = async |body| web.call(&owner, &format!("PATCH {path}"), body).await;
        let nothing = json!({
            "maintenance": false, "pages": {}, "allow_ips": [], "block_ips": [], "headers": {},
            "redirects": [], "compress": false, "searchable": false, "login": null,
            "bots": { "ai": false, "probes": false, "names": [], "paths": [] },
        });
        assert_eq!(read().await, nothing);

        let login = json!({ "username": "guest", "password": PASSWORD });
        change(json!({ "login": login })).await.is(200);
        let more = json!({ "maintenance": true, "allow_ips": ["10.0.0.1/8"] });
        change(more).await.is(200);
        let rules = read().await;
        assert_eq!(rules["login"], json!({ "username": "guest" }));
        assert_eq!(rules["allow_ips"], json!(["10.0.0.0/8"]));

        let lead = json!({ "redirects": [{ "from": "/old/", "to": "/new" }] });
        change(lead).await.is(200);
        let lead = json!([{ "from": "/old", "to": "/new", "permanent": false }]);
        assert_eq!(read().await["redirects"], lead);
        let circle = json!({ "redirects": [{ "from": "/old", "to": "/old" }] });
        assert_eq!(change(circle).await.is(400)["error"]["field"], "redirects");

        change(json!({ "compress": true })).await.is(200);
        assert_eq!(read().await["compress"], true);
        change(json!({ "searchable": true })).await.is(200);
        assert_eq!(read().await["searchable"], true);

        change(json!({ "bots": { "ai": true, "paths": ["/admin/*"] } })).await.is(200);
        let bots = json!({ "ai": true, "probes": false, "names": [], "paths": ["/admin"] });
        assert_eq!(read().await["bots"], bots);
        let everybody = json!({ "bots": { "names": ["Mozilla"] } });
        assert_eq!(change(everybody).await.is(400)["error"]["field"], "bots");

        let none = json!({
            "maintenance": false, "allow_ips": [], "redirects": [], "compress": false,
            "searchable": false,
            "login": null, "bots": {}
        });
        change(none).await.is(200);
        assert_eq!(read().await, nothing);
    })
    .await;
}

#[tokio::test]
async fn the_password_never_comes_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let path = new_app(&web, &owner, &team).await;
        let login = |password: &str| json!({ "login": { "username": "a", "password": password } });
        for plan in ["?plan=true", ""] {
            let line = format!("PATCH {path}{plan}");
            let answer = web.call(&owner, &line, login(PASSWORD)).await;
            assert!(!answer.text.contains(PASSWORD) && !answer.text.contains("$2"));
            answer.is(200);
        }
        for path in [&*path, "/audit-events"] {
            let text = web.call(&owner, &format!("GET {path}"), Value::Null).await.text;
            assert!(!text.contains(PASSWORD) && !text.contains("$2"), "{text}");
        }
        let line = format!("PATCH {path}");
        let body = web.call(&owner, &line, login("short")).await.is(400);
        assert_eq!(body["error"]["field"], "password");
    })
    .await;
}

#[tokio::test]
async fn only_the_right_people_see_and_change_the_rules() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let path = new_app(&web, &owner, &team).await;
        let (get, patch) = (format!("GET {path}"), format!("PATCH {path}"));
        let body = || json!({ "maintenance": true });
        let member = web.session(&team.member).await;
        web.call(&member, &get, Value::Null).await.is(200);
        web.call(&member, &patch, body()).await.fails(403, "forbidden");
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, &get, Value::Null).await.fails(404, "not_found");
        web.call(&stranger, &patch, body()).await.fails(404, "not_found");
        // They are refused before the password is looked at, as its hash is slow to make.
        let login = || json!({ "login": { "username": "a", "password": "short" } });
        web.call(&member, &patch, login()).await.fails(403, "forbidden");
        web.call(&stranger, &patch, login()).await.fails(404, "not_found");
        web.call("", &get, Value::Null).await.fails(401, "signed_out");
    })
    .await;
}
