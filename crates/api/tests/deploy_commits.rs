//! Where people can look at the commit of a deploy. Each host is tested in `podnest_integrations`.

mod common;

use common::Web;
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

#[tokio::test]
async fn a_connection_says_where_its_commits_are() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let place = environment(&web, &owner, &team).await;
        let connection = json!({
            "team_id": team.id, "kind": "git", "provider": "gitea", "name": "Git",
            "settings": { "url": "https://git.acme.test", "token": "hunter2" },
        });
        let made = web.call(&owner, "POST /connections", connection).await.is(200);
        let id = made["id"].as_str().unwrap();
        let source =
            json!({ "kind": "git", "connection_id": id, "repo": "acme/shop", "branch": "main" });
        let page = json!(format!("https://git.acme.test/acme/shop/commit/{SHA}"));
        let (app, url) = deployed(&web, &owner, &place, source).await;
        assert_eq!(url, page);

        // A preview has the same.
        let line = format!("PATCH /services/{app}/previews/settings");
        web.call(&owner, &line, json!({ "on": true })).await.is(200);
        let row = connections::Entity::find_by_id(id).one(web.cx.db.read()).await;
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
        };
        let system = Actor::system("git");
        previews::received(&web.cx, &system, &row.unwrap().unwrap(), &pull).await.unwrap();
        let line = format!("GET /services/{app}/previews");
        let previews = web.call(&owner, &line, Value::Null).await.is(200);
        assert_eq!(previews["items"][0]["commit_url"], page);
    })
    .await;
}
