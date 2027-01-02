//! Where people can look at the commit of a deploy. Each host is tested in `podnest_integrations`.

mod common;

use std::str::FromStr;

use axum::http::HeaderName;
use common::{Web, request};
use podnest_actions::{
    Actor,
    areas::previews::{self, Pull},
    testing::Team,
};
use podnest_db::{entities::connections, sea_orm::EntityTrait, testing::both};
use serde_json::{Value, json};

const SHA: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";

async fn environment(web: &Web, owner: &str, team: &Team) -> String {
    let project = web.new_project(owner, team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    environments["items"][0]["id"].as_str().unwrap().to_owned()
}

/// Makes an app and deploys a commit of it. Returns the app and the address of the commit.
async fn deployed(web: &Web, owner: &str, environment: &str, source: Value) -> (String, Value) {
    let new =
        json!({ "environment_id": environment, "name": "Web", "kind": "app", "source": source });
    let app = web.call(owner, "POST /services", new).await.is(200)["id"].clone();
    let app = app.as_str().unwrap().to_owned();
    let line = format!("POST /services/{app}/deploys");
    let made = web.call(owner, &line, json!({ "commit_sha": SHA })).await.is(200);
    let line = format!("GET /deploys/{}", made["id"].as_str().unwrap());
    let one = web.call(owner, &line, Value::Null).await.is(200);
    let list = web.call(owner, &format!("GET /deploys?service_id={app}"), Value::Null).await;
    assert_eq!(list.is(200)["items"][0]["commit_url"], one["commit_url"]);
    (app, one["commit_url"].clone())
}

#[tokio::test]
async fn a_deploy_leads_to_its_commit() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let place = environment(&web, &owner, &team).await;
        let github = format!("https://github.com/acme/shop/commit/{SHA}");
        for (source, page) in [
            (json!({ "kind": "github", "repo": "acme/shop" }), json!(github)),
            (json!({ "kind": "git", "repo": "https://github.com/acme/shop.git" }), json!(github)),
            (json!({ "kind": "git", "repo": "git@github.com:acme/shop.git" }), Value::Null),
            (json!({ "kind": "git", "repo": "https://git.example/shop.git" }), Value::Null),
        ] {
            assert_eq!(deployed(&web, &owner, &place, source.clone()).await.1, page, "{source}");
        }
    })
    .await;
}

/// Opens a preview of this app, for the newest commit of a pull request.
async fn open_preview(web: &Web, owner: &str, app: &str, connection: &str) {
    let line = format!("PATCH /services/{app}/previews/settings");
    web.call(owner, &line, json!({ "on": true })).await.is(200);
    let row = connections::Entity::find_by_id(connection).one(web.cx.db.read()).await;
    let pull = Pull {
        repo: "acme/shop".into(),
        number: 7,
        title: "Make it blue".into(),
        branch: "blue".into(),
        commit: SHA.into(),
        into: "main".into(),
        from_fork: false,
        open: true,
        author: None,
        from_repo: None,
        changed_at: None,
        labels: None,
        relabeled: false,
        main: None,
    };
    let system = Actor::system("git");
    previews::received(&web.cx, &system, &row.unwrap().unwrap(), &pull).await.unwrap();
}

/// Asks as a person with a cookie, or as a key.
async fn ask(web: &Web, (header, value): (&str, &str), line: &str) -> Value {
    let mut request = request("", line, Value::Null);
    request.headers_mut().insert(HeaderName::from_str(header).unwrap(), value.parse().unwrap());
    web.send(request).await.is(200)
}

#[tokio::test]
async fn a_connection_says_where_its_commits_are() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let place = environment(&web, &owner, &team).await;
        let line = format!("GET /environments/{place}");
        let project = web.call(&owner, &line, Value::Null).await.is(200)["project_id"].clone();

        // One who works on a single project, and a key for it. Both may not read the connections.
        let line = format!("GET /members?team_id={}", team.id);
        let members = web.call(&owner, &line, Value::Null).await.is(200);
        let mut members = members["items"].as_array().unwrap().iter();
        let member = members.find(|one| one["user_id"] == *team.member.id).unwrap();
        let line = format!("PATCH /members/{}", member["id"].as_str().unwrap());
        web.call(&owner, &line, json!({ "project_id": project })).await.is(200);
        let member = web.session(&team.member).await;
        let new = json!({ "team_id": team.id, "name": "CI", "permissions": ["*"],
                          "project_id": project });
        let key = web.call(&owner, "POST /api-keys", new).await.is(200);
        let key = format!("Bearer {}", key["token"].as_str().unwrap());

        for (provider, settings, page, for_all) in [
            (
                "gitea",
                json!({ "url": "http://10.0.0.5:3000", "token": "hunter2" }),
                format!("http://10.0.0.5:3000/acme/shop/commit/{SHA}"),
                false,
            ),
            (
                "gitlab",
                json!({ "token": "hunter2" }),
                format!("https://gitlab.com/acme/shop/-/commit/{SHA}"),
                true,
            ),
        ] {
            let connection = json!({
                "team_id": team.id, "kind": "git", "provider": provider, "name": provider,
                "settings": settings,
            });
            let made = web.call(&owner, "POST /connections", connection).await.is(200);
            let id = made["id"].as_str().unwrap();
            let source = json!({ "kind": "git", "connection_id": id, "repo": "acme/shop",
                                 "branch": "main" });
            let (app, url) = deployed(&web, &owner, &place, source).await;
            assert_eq!(url, page);
            open_preview(&web, &owner, &app, id).await;

            let list = format!("GET /deploys?service_id={app}");
            let deploys = web.call(&owner, &list, Value::Null).await.is(200);
            let one = format!("GET /deploys/{}", deploys["items"][0]["id"].as_str().unwrap());
            let previews = format!("GET /services/{app}/previews");
            let limited = if for_all { json!(page) } else { Value::Null };
            for (who, expected) in [
                (("cookie", &*owner), json!(page)),
                (("cookie", &*member), limited.clone()),
                (("authorization", &*key), limited),
            ] {
                let who_is = who.0;
                let shown = ask(&web, who, &one).await;
                assert_eq!(shown["commit_sha"], SHA);
                assert_eq!(shown["commit_url"], expected, "{provider} {who_is}");
                for line in [&list, &previews] {
                    let shown = ask(&web, who, line).await;
                    let item = &shown["items"][0];
                    assert_eq!(item["commit_sha"], SHA, "{line}");
                    assert_eq!(item["commit_url"], expected, "{provider} {who_is} {line}");
                }
            }
        }
    })
    .await;
}
