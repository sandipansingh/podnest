//! What a review found: secrets and names that slipped through.

use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_core::Secret;
use podnest_db::{
    entities::deploys,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, QueryOrder},
    testing::both,
    values::Json,
};

use super::{
    super::compose::{Stack, StackSettings},
    Including,
    tests::Shop,
};

const ALL: Including = Including { stacks: true, secrets: false };

#[tokio::test]
async fn a_typed_password_next_to_a_secret_var() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut stack = Stack::new(
            "services:\n  web:\n    image: a\n    environment:\n      DATABASE_URL: postgres://${DB_USER}:typed-hunter2@db/app\n      DB_PASSWORD: typed-hunter3-${DB_USER}\n",
        );
        stack.env.insert("DB_USER".into(), Secret::from("the-user-1"));
        shop.stack("Shop", stack).await;
        let files = shop.export_including(ALL).await;
        let text = &files["production/compose.yaml"];
        assert!(!text.contains("typed-hunter"));
    })
    .await;
}

#[tokio::test]
async fn the_env_file_from_git_is_not_written_out() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let stack = Stack::new(
            "services:\n  web:\n    image: a\n    environment: [\"KEY=${MY_KEY}\"]\n    volumes: [\"./:/app\"]\n",
        );
        shop.stack("Shop", stack).await;
        let row = deploys::Entity::find().order_by_desc(deploys::Column::Id);
        let row = row.one(shop.cx.db.read()).await.unwrap().unwrap();
        let mut settings = StackSettings::read(&row.settings.0).unwrap();
        let mut content = settings.open(&shop.cx, &row.service_id).unwrap();
        let env = BASE64_STANDARD.encode("MY_KEY=from-git-secret\n");
        content.raw.insert(".env".into(), Secret::from(env));
        settings.seal(&shop.cx, &row.service_id, &content).unwrap();
        let tx = shop.cx.db.begin_write().await.unwrap();
        let mut row = row.into_active_model();
        row.settings = Set(Json(settings.to_json()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        for (path, text) in shop.export_including(ALL).await {
            assert!(!text.contains("from-git-secret"), "{path}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_port_never_opens_wider_than_in_podnest() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut stack = Stack::new(
            "services:\n  web:\n    image: a\n    ports: ['7001:1', '127.0.0.1:7002:2', '${AT}:7003:3']\n",
        );
        stack.env.insert("AT".into(), Secret::from("127.0.0.1"));
        stack.open_ports = true;
        shop.stack("Shop", stack).await;
        let files = shop.export_including(ALL).await;
        let text = &files["production/compose.yaml"];
        assert!(text.contains("\"7001:1\"") && text.contains("\"127.0.0.1:7002:2\""), "{text}");
        assert!(!text.contains("7003"), "{text}");
        let about = &files["README.md"];
        for line in
            ["opens port 7001 to everyone", "opens port 7002 only to", "does not open port 7003"]
        {
            assert!(about.contains(line), "{about}");
        }
    })
    .await;
}

#[tokio::test]
async fn two_files_never_share_a_config() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for (name, file) in [("Shop", "a/b"), ("Shop a", "b")] {
            let mut stack = Stack::new(format!(
                "services:\n  web:\n    image: a\n    volumes: [\"./{file}:/run.sh\"]\n"
            ));
            stack.files.insert(file.into(), Secret::from(format!("#!/bin/sh\necho {name}!\n")));
            shop.stack(name, stack).await;
        }
        let files = shop.export_including(ALL).await;
        let text = &files["production/compose.yaml"];
        assert!(text.contains("echo Shop!") && text.contains("echo Shop a!"));
    })
    .await;
}

#[tokio::test]
async fn a_project_called_default() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.stack("Default", Stack::new("services:\n  web:\n    image: a\n")).await;
        let files = shop.export_including(ALL).await;
        let text = &files["production/compose.yaml"];
        assert_eq!(text.matches("      default:").count(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_secret_in_the_name_of_an_env_var() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut stack =
            Stack::new("services:\n  web:\n    image: a\n    environment: [\"A_${WHO}=x\"]\n");
        stack.env.insert("WHO".into(), Secret::from("NAMEPART"));
        shop.stack("Shop", stack).await;
        let files = shop.export_including(ALL).await;
        assert!(files["README.md"].contains("uses the env var WHO"), "{files:?}");
    })
    .await;
}
