//! Finding deploys in the list of all of them.

mod common;

use common::Web;
use podnest_actions::testing::Team;
use podnest_db::{
    entities::{deploys, servers, service_servers, services},
    kinds::{DeployState, ServerKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

struct App {
    project: String,
    service: String,
}

/// A project with one app. Its deploys are added with `deploy`.
async fn app(web: &Web, owner: &str, team: &Team, name: &str) -> App {
    let project = web.new_project(owner, team, name).await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"], "name": "Web", "kind": "app",
        "source": { "kind": "git", "repo": "https://git.example/shop.git" },
    });
    let made = web.call(owner, "POST /services", new).await.is(200);
    App { project, service: made["id"].as_str().unwrap().to_owned() }
}

async fn deploy(web: &Web, owner: &str, app: &App, state: DeployState) -> String {
    let line = format!("POST /services/{}/deploys", app.service);
    let made = web.call(owner, &line, json!({})).await.is(200);
    let id = made["id"].as_str().unwrap().to_owned();
    let tx = web.cx.db.begin_write().await.unwrap();
    deploys::Entity::update_many()
        .col_expr(deploys::Column::State, Expr::value(state))
        .filter(deploys::Column::Id.eq(&id))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

/// The IDs on all pages, read one by one.
async fn found(web: &Web, cookie: &str, filters: &str) -> Vec<String> {
    let (mut ids, mut after) = (Vec::new(), String::new());
    loop {
        let line = format!("GET /deploys?limit=1{filters}{after}");
        let page = web.call(cookie, &line, Value::Null).await.is(200);
        let items = page["items"].as_array().unwrap();
        ids.extend(items.iter().map(|item| item["id"].as_str().unwrap().to_owned()));
        let Some(next) = page["next"].as_str() else { return ids };
        after = format!("&after={next}");
    }
}

#[tokio::test]
async fn deploys_are_found_by_project_and_state() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (shop, blog) =
            (app(&web, &owner, &team, "Shop").await, app(&web, &owner, &team, "Blog").await);
        let mut shop_failed = vec![deploy(&web, &owner, &shop, DeployState::Failed).await];
        let blog_failed = deploy(&web, &owner, &blog, DeployState::Failed).await;
        let shop_ready = deploy(&web, &owner, &shop, DeployState::Ready).await;
        shop_failed.insert(0, deploy(&web, &owner, &shop, DeployState::Failed).await);
        let blog_builds = deploy(&web, &owner, &blog, DeployState::Building).await;

        let of_shop = format!("&project_id={}", shop.project);
        let all = [&blog_builds, &shop_failed[0], &shop_ready, &blog_failed, &shop_failed[1]];
        assert_eq!(found(&web, &owner, "").await, all.map(Clone::clone));
        let only_shop = [&shop_failed[0], &shop_ready, &shop_failed[1]].map(Clone::clone);
        assert_eq!(found(&web, &owner, &of_shop).await, only_shop);
        assert_eq!(found(&web, &owner, &format!("{of_shop}&state=failed")).await, shop_failed);
        let failed = [&shop_failed[0], &blog_failed, &shop_failed[1]].map(Clone::clone);
        assert_eq!(found(&web, &owner, "&state=failed").await, failed);
        assert_eq!(found(&web, &owner, "&state=running").await, [blog_builds]);
        assert!(found(&web, &owner, &format!("{of_shop}&state=running")).await.is_empty());
        assert!(found(&web, &owner, "&project_id=prj_none").await.is_empty());
        web.call(&owner, "GET /deploys?state=odd", Value::Null).await.is(400);

        // A filter never shows what a person may not see.
        let other = Team::add(&web.cx, "other").await;
        let stranger = web.session(&other.owner).await;
        for filters in ["", &of_shop, "&state=failed", &format!("&service_id={}", shop.service)] {
            assert!(found(&web, &stranger, filters).await.is_empty(), "{filters}");
        }
    })
    .await;
}

#[tokio::test]
async fn deploys_are_found_by_server() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let (shop, blog) =
            (app(&web, &owner, &team, "Shop").await, app(&web, &owner, &team, "Blog").await);
        let of_shop = deploy(&web, &owner, &shop, DeployState::Ready).await;
        let of_blog = deploy(&web, &owner, &blog, DeployState::Ready).await;
        let tx = web.cx.db.begin_write().await.unwrap();
        for id in ["srv_second", "srv_third"] {
            servers::Entity::insert(servers::ActiveModel {
                id: Set(id.to_owned()),
                team_id: Set(Some(team.id.clone())),
                name: Set(id.to_owned()),
                kind: Set(ServerKind::Ssh),
                host: Set(Some("192.0.2.1".to_owned())),
                roles: Set(Json(json!([]))),
                builds_at_once: Set(1),
                status: Set("online".to_owned()),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        }
        services::Entity::update_many()
            .col_expr(services::Column::ServerId, Expr::value("srv_second"))
            .filter(services::Column::Id.eq(&shop.service))
            .exec(&*tx)
            .await
            .unwrap();
        // It runs on two.
        service_servers::Entity::insert(service_servers::ActiveModel {
            id: Set("one".to_owned()),
            service_id: Set(blog.service.clone()),
            server_id: Set("srv_second".to_owned()),
            replicas: Set(1),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let both = [of_blog.clone(), of_shop];
        assert_eq!(found(&web, &owner, "&server_id=srv_second").await, both);
        assert_eq!(found(&web, &owner, "&server_id=srv_local").await, [of_blog]);
        assert!(found(&web, &owner, "&server_id=srv_third").await.is_empty());
    })
    .await;
}
