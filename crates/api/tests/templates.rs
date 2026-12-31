//! The list of one-click services.

mod common;

use common::Web;
use podnest_actions::areas::templates::template_id;
use podnest_db::{
    Db,
    entities::templates,
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};
use serde_json::{Value, json};

async fn add(db: &Db, slug: &str, name: &str, category: &str) {
    let definition = json!({
        "slug": slug, "name": name, "version": "1.2", "category": category,
        "description": format!("{name} is useful."), "tags": ["self-hosted"],
        "docs": "https://example.com", "needs": ["ports"],
        "source": { "collection": "dokploy", "path": "p", "commit": "c", "license": "MIT" },
        "variables": [
            { "name": "HOST", "make": "domain" },
            { "name": "KEY", "make": "password" },
            { "name": "MAIL", "make": "input", "required": true },
            { "name": "SMTP_PASSWORD", "make": "input" },
            { "name": "ZONE", "make": "input", "value": "UTC" },
        ],
        "web": [{ "service": "app", "port": 80, "domain": "HOST" }],
        "compose": "services:\n  app:\n    image: app:1.2\n",
    });
    let tx = db.begin_write().await.unwrap();
    templates::Entity::insert(templates::ActiveModel {
        id: Set(template_id(slug)),
        slug: Set(slug.to_owned()),
        name: Set(name.to_owned()),
        version: Set("1.2".to_owned()),
        source: Set("https://example.com/p".to_owned()),
        license: Set("MIT".to_owned()),
        definition: Set(definition.to_string()),
        checked_at: Set(Some(5)),
        check_result: Set(Some("ok".to_owned())),
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

fn slugs(page: &Value) -> Vec<&str> {
    page["items"].as_array().unwrap().iter().map(|item| item["slug"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn templates_are_listed_and_searched() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        add(&db, "ghost", "Ghost", "cms").await;
        add(&db, "actual", "Actual Budget", "finance").await;
        add(&db, "wordpress", "WordPress", "cms").await;
        let member = web.session(&team.member).await;
        let get = async |line: &str| web.call(&member, line, Value::Null).await;

        let all = get("GET /templates").await.is(200);
        assert_eq!(slugs(&all), ["actual", "ghost", "wordpress"]);
        let one = &all["items"][0];
        assert_eq!((&one["category"], &one["version"]), (&json!("finance"), &json!("1.2")));
        assert_eq!(one["needs"], json!(["ports"]));

        assert_eq!(slugs(&get("GET /templates?q=PRESS").await.is(200)), ["wordpress"]);
        assert_eq!(slugs(&get("GET /templates?q=budget%20actual").await.is(200)), ["actual"]);
        assert_eq!(
            slugs(&get("GET /templates?category=cms").await.is(200)),
            ["ghost", "wordpress"]
        );
        let first = get("GET /templates?category=cms&limit=1").await.is(200);
        assert_eq!(slugs(&first), ["ghost"]);
        let next = first["next"].as_str().unwrap();
        let line = format!("GET /templates?category=cms&limit=1&after={next}");
        assert_eq!(slugs(&get(&line).await.is(200)), ["wordpress"]);

        web.call("", "GET /templates", Value::Null).await.is(401);
    })
    .await;
}

#[tokio::test]
async fn a_template_says_what_it_asks_for() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        add(&db, "ghost", "Ghost", "cms").await;
        let member = web.session(&team.member).await;
        let one = web.call(&member, "GET /templates/ghost", Value::Null).await.is(200);
        assert_eq!(one["license"], "MIT");
        assert_eq!(one["compose"], "services:\n  app:\n    image: app:1.2\n");
        assert_eq!(
            one["variables"],
            json!([
                { "name": "MAIL", "default": null, "required": true, "secret": false },
                { "name": "SMTP_PASSWORD", "default": null, "required": false, "secret": true },
                { "name": "ZONE", "default": "UTC", "required": false, "secret": false },
            ])
        );
        web.call(&member, "GET /templates/nothing", Value::Null).await.fails(404, "not_found");
    })
    .await;
}
