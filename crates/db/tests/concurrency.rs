use podnest_core::Result;
use podnest_db::{
    Db,
    entities::settings,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait, EntityTrait, IntoActiveModel},
    testing::{both, both_urls},
    values::Json,
};
use serde_json::json;

async fn add_counter(db: &Db) {
    let tx = db.begin_write().await.unwrap();
    settings::Entity::insert(settings::ActiveModel {
        id: Set("set_1".into()),
        key: Set("counter".into()),
        value: Set(Some(Json(json!(0)))),
        ..Default::default()
    })
    .exec(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn counter(db: &Db) -> i64 {
    let row = settings::Entity::find_by_id("set_1").one(db.read()).await.unwrap().unwrap();
    row.value.unwrap().0.as_i64().unwrap()
}

async fn add_one(db: &Db) -> Result<()> {
    let tx = db.begin_write().await?;
    let row = settings::Entity::find_by_id("set_1").one(&*tx).await?.unwrap();
    let value = row.value.as_ref().unwrap().0.as_i64().unwrap();
    let mut row = row.into_active_model();
    row.value = Set(Some(Json(json!(value + 1))));
    row.update(&*tx).await?;
    tx.commit().await
}

#[tokio::test(flavor = "multi_thread")]
async fn two_programs_write_at_once_without_errors() {
    both_urls(async |url| {
        let web = Db::connect(&url).await.unwrap();
        let engine = Db::connect(&url).await.unwrap();
        add_counter(&web).await;
        let programs = [web.clone(), engine].map(|db| {
            tokio::spawn(async move {
                let mut errors = 0;
                for _ in 0..500 {
                    errors += add_one(&db).await.is_err() as u32;
                }
                errors
            })
        });
        for program in programs {
            assert_eq!(program.await.unwrap(), 0);
        }
        assert_eq!(counter(&web).await, 1000);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_requests_in_one_program_write_at_once() {
    both(|db| async move {
        add_counter(&db).await;
        let requests: Vec<_> = (0..100)
            .map(|_| {
                let db = db.clone();
                tokio::spawn(async move { add_one(&db).await })
            })
            .collect();
        for request in requests {
            request.await.unwrap().unwrap();
        }
        assert_eq!(counter(&db).await, 100);
    })
    .await;
}

#[tokio::test]
async fn a_dropped_transaction_changes_nothing() {
    both(|db| async move {
        add_counter(&db).await;
        let tx = db.begin_write().await.unwrap();
        tx.execute_unprepared("DELETE FROM settings").await.unwrap();
        drop(tx);
        assert_eq!(counter(&db).await, 0);
        // The next writer is not held up by it.
        add_one(&db).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn the_read_connection_refuses_changes() {
    both(|db| async move {
        add_counter(&db).await;
        assert!(db.read().execute_unprepared("DELETE FROM settings").await.is_err());
        assert_eq!(counter(&db).await, 0);
    })
    .await;
}
