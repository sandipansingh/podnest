//! How long the history is kept: for good, unless an Owner chose otherwise, and never with a gap
//! that nobody can explain.

use std::time::Duration;

use podnest_actions::{
    Cx, Outcome,
    areas::{
        audit::{SetHistoryLimit, delete_old, empty_bin, keep, shorten},
        projects::{CreateProject, RenameProject},
    },
    first_broken_record, preview, run,
    testing::Team,
    undo,
};
use podnest_db::{
    Db,
    entities::*,
    sea_orm::{ConnectionTrait, EntityTrait, QueryOrder},
    testing::both,
};

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

async fn try_sql(db: &Db, text: &str) -> bool {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(text).await.is_ok() && tx.commit().await.is_ok()
}

async fn records(db: &Db) -> Vec<audit_events::Model> {
    let all = audit_events::Entity::find().order_by_asc(audit_events::Column::Sequence);
    all.all(db.read()).await.unwrap()
}

/// What `engine` does every hour.
async fn look(cx: &Cx) {
    empty_bin(cx).await.unwrap();
    shorten(cx).await.unwrap();
    while delete_old(cx).await.unwrap() {}
}

/// So many days pass, with a look every hour on the last two of them.
async fn pass(cx: &Cx, team: &Team, days: u32) {
    team.clock.advance(DAY * (days - 2));
    for _ in 0..48 {
        team.clock.advance(HOUR);
        look(cx).await;
    }
}

async fn limit(cx: &Cx, team: &Team, days: Option<i64>) -> String {
    match run(cx, &team.owner, SetHistoryLimit { days }).await.unwrap() {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits"),
    }
}

async fn rename(cx: &Cx, team: &Team, id: &str, name: &str) -> String {
    let rename = RenameProject { id: id.to_owned(), name: name.to_owned() };
    match run(cx, &team.owner, rename).await.unwrap() {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits"),
    }
}

async fn project(cx: &Cx, team: &Team) -> String {
    let new = CreateProject::new(&team.id, "shop");
    let Outcome::Done { value, .. } = run(cx, &team.owner, new).await.unwrap() else { panic!() };
    value.id
}

#[tokio::test]
async fn without_a_limit_everything_stays() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team).await;
        rename(&cx, &team, &id, "a").await;
        let before = records(&db).await;
        pass(&cx, &team, 4000).await;
        assert_eq!(records(&db).await, before);
        assert!(!try_sql(&db, "DELETE FROM audit_events WHERE sequence = 1").await);
        assert_eq!(keep(db.read()).await.unwrap().days, None);
    })
    .await;
}

#[tokio::test]
async fn old_records_go_and_the_check_still_proves_the_rest() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team).await;
        let old = rename(&cx, &team, &id, "a").await;
        undo(&cx, &team.owner, &old).await.unwrap();
        let count = records(&db).await.len() as i64;
        pass(&cx, &team, 90).await;
        let young = rename(&cx, &team, &id, "b").await;

        for days in [0, 1, 89, -90] {
            let wrong = SetHistoryLimit { days: Some(days) };
            let error = preview(&cx, &team.owner, wrong).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{days}");
        }
        let change = preview(&cx, &team.owner, SetHistoryLimit { days: Some(90) }).await.unwrap();
        assert!(change.warnings[0].contains("older than 90 days"), "{change:?}");
        limit(&cx, &team, Some(90)).await;
        // A person has 7 days to see that.
        pass(&cx, &team, 6).await;
        assert_eq!(records(&db).await[0].sequence, 1);
        pass(&cx, &team, 3).await;

        let left = records(&db).await;
        assert_eq!(left[0].id, young);
        assert_eq!(left[0].sequence, count + 1);
        let about = left.last().unwrap();
        assert_eq!((&*about.action, &*about.actor_type), ("history.shorten", "system"));
        assert_eq!(about.after.as_ref().unwrap().0["deleted"], count);
        assert_eq!(left.len(), 3, "the young one, the limit and the record about it");
        assert_eq!(undo_steps::Entity::find().all(db.read()).await.unwrap().len(), 3);
        assert_eq!(first_broken_record(&db).await.unwrap(), None);
        undo(&cx, &team.owner, &young).await.unwrap();
        // It does not write about itself again and again.
        let now = records(&db).await;
        pass(&cx, &team, 30).await;
        assert_eq!(records(&db).await, now);

        // With changes all the time it happens once a day.
        for hour in 0..72 {
            rename(&cx, &team, &id, &format!("h{hour}")).await;
            team.clock.advance(HOUR);
            look(&cx).await;
        }
        pass(&cx, &team, 88).await;
        let before = records(&db).await.last().unwrap().sequence;
        for _ in 0..96 {
            team.clock.advance(HOUR);
            look(&cx).await;
        }
        let about = records(&db).await.last().unwrap().sequence - before;
        assert!((2..=4).contains(&about), "{about}");
        assert_eq!(first_broken_record(&db).await.unwrap(), None);

        // Everything is old now, and the chain still goes on.
        pass(&cx, &team, 400).await;
        rename(&cx, &team, &id, "c").await;
        let left = records(&db).await;
        // Only the records about that stay, until there is something else to delete.
        let (new, about) = left.split_last().unwrap();
        assert_eq!(new.action, "projects.rename");
        assert!(about.iter().all(|row| row.action == "history.shorten"), "{about:?}");
        assert_eq!(first_broken_record(&db).await.unwrap(), None);
        pass(&cx, &team, 400).await;
        pass(&cx, &team, 400).await;
        assert_eq!(first_broken_record(&db).await.unwrap(), None);
        rename(&cx, &team, &id, "d").await;
        assert_eq!(first_broken_record(&db).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn nobody_else_can_remove_old_ones_unseen() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team).await;
        for name in ["a", "b", "c"] {
            rename(&cx, &team, &id, name).await;
        }
        let third = &records(&db).await[2];
        assert!(!try_sql(&db, "DELETE FROM audit_events WHERE sequence <= 3").await);
        // As the one who can write to the database could do it.
        let start = format!("INSERT INTO audit_start VALUES ('start', 3, '{}')", third.fingerprint);
        assert!(try_sql(&db, &start).await);
        assert!(
            try_sql(
                &db,
                "DELETE FROM undo_steps WHERE audit_event_id IN \
                     (SELECT id FROM audit_events WHERE sequence <= 3); \
                 DELETE FROM audit_events WHERE sequence <= 3"
            )
            .await
        );
        assert_eq!(first_broken_record(&db).await.unwrap(), Some(4));
        assert!(!try_sql(&db, "DELETE FROM audit_events WHERE sequence = 4").await);
    })
    .await;
}

#[tokio::test]
async fn a_limit_can_be_taken_back_and_a_wrong_clock_deletes_nothing() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = project(&cx, &team).await;
        pass(&cx, &team, 200).await;
        let chosen = limit(&cx, &team, Some(90)).await;
        pass(&cx, &team, 5).await;
        undo(&cx, &team.owner, &chosen).await.unwrap();
        pass(&cx, &team, 20).await;
        assert_eq!(records(&db).await[0].sequence, 1);

        // The 7 days begin again.
        rename(&cx, &team, &id, "a").await;
        limit(&cx, &team, Some(730)).await;
        pass(&cx, &team, 10).await;
        assert_eq!(records(&db).await[0].sequence, 1);
        // The clock jumps, and `engine` looks before anybody corrects it.
        team.clock.advance(DAY * 3000);
        look(&cx).await;
        team.clock.advance(HOUR);
        look(&cx).await;
        assert_eq!(records(&db).await[0].sequence, 1);
    })
    .await;
}
