use podnest_db::testing::both;

use super::*;
use crate::{LOCAL_SERVER, testing::Team};

#[tokio::test]
async fn a_real_push_is_never_lost_to_a_look_without_one() {
    both(|db| async move {
        let (cx, _) = Team::new(db).await;
        let job = |commit: Option<&str>, tries| PushJob {
            service_id: "svc_1".into(),
            branch: Some("main".into()),
            commit: commit.map(str::to_owned),
            tries,
            ..Default::default()
        };
        let (look, one, again, two) =
            (job(None, 0), job(Some("one"), 0), job(Some("one"), 1), job(Some("two"), 0));
        // What a push replaces is remembered, because the newest commit may say that it is not to be
        // deployed.
        let two_after_one = PushJob { earlier: vec!["one".into()], ..two.clone() };
        let two_again = job(Some("two"), 1);
        for (first, second, stays) in [
            (&look, &again, &again),
            (&look, &one, &one),
            (&again, &look, &again),
            (&again, &two, &two_after_one),
            (&two, &again, &two_after_one),
            (&two, &two_again, &two),
            (&two, &look, &two),
        ] {
            let tx = cx.db.begin_write().await.unwrap();
            queue::cancel_waiting(&tx, "git.push:svc_1:main").await.unwrap();
            for push in [first, second] {
                enqueue(&tx, LOCAL_SERVER, push, 0).await.unwrap();
            }
            let waits = jobs::Entity::find().filter(jobs::Column::State.eq(JobState::Waiting));
            let waits = waits.all(&*tx).await.unwrap();
            assert_eq!(waits.len(), 1);
            let waits: PushJob = serde_json::from_value(waits[0].payload.0.clone()).unwrap();
            assert_eq!(waits, *stays, "{first:?}, then {second:?}");
            tx.commit().await.unwrap();
        }
    })
    .await;
}

#[test]
fn a_pattern_fits_whole_names() {
    for (pattern, name, fits) in [
        ("v*", "v1.2", true),
        ("v*", "web-v1", false),
        ("*", "", true),
        ("web-*-?", "web-a-b-1", true),
        ("web-*-?", "web-a-b-10", false),
        ("prod", "prod", true),
        ("prod", "prod2", false),
        ("v1.*", "v1x2", false),
        ("*a*a*a*a*a*a*a*b", &"a".repeat(200), false),
    ] {
        assert_eq!(super::fits(pattern, name), fits, "{pattern} and {name}");
    }
}
