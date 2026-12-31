use podnest_db::testing::both;

use super::*;
use crate::{Actor, ActorKind, LOCAL_SERVER, Outcome, run, testing::Team, undo};

fn nightly(tell_about: TellAbout) -> Watch {
    Watch { tell_about, hour: 3, time_zone: "Asia/Kolkata".into() }
}

fn set(watch: Option<Watch>) -> SetHoleWatch {
    SetHoleWatch { server_id: LOCAL_SERVER.into(), watch }
}

async fn done(cx: &Cx, who: &Actor, watch: Option<Watch>) -> String {
    match run(cx, who, set(watch)).await.unwrap() {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        _ => panic!("it waits for approval"),
    }
}

#[test]
fn the_next_check_is_at_the_hour_in_the_time_zone() {
    let watch = nightly(TellAbout::High);
    // 1 January 2027, 00:00 UTC is 05:30 in Kolkata, so the next one is at 21:30 UTC.
    let midnight = 1_798_761_600_000;
    assert_eq!(watch.after(midnight).unwrap(), Some(midnight + 21 * 3_600_000 + 1_800_000));
}

#[test]
fn high_ones_include_critical_ones() {
    use Severity::*;
    let wanted =
        |tell: TellAbout| [Critical, High, Medium, Low, Unknown].map(|one| tell.wants(one));
    assert_eq!(wanted(TellAbout::Critical), [true, false, false, false, false]);
    assert_eq!(wanted(TellAbout::High), [true, true, false, false, false]);
}

#[tokio::test]
async fn switching_on_checks_at_once_and_undo_switches_off_again() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let db = cx.db.read();
        assert_eq!(watch(db, LOCAL_SERVER).await.unwrap(), None);
        let on = done(&cx, &team.owner, Some(nightly(TellAbout::Critical))).await;
        assert!(is_busy(db, LOCAL_SERVER).await.unwrap());
        assert!(last(db, LOCAL_SERVER).await.unwrap().unwrap().ordered_at > 0);
        // A change orders no second one, and neither does a person.
        done(&cx, &team.owner, Some(nightly(TellAbout::High))).await;
        assert_eq!(jobs::Entity::find().count(db).await.unwrap(), 1);
        let again = CheckHoles { server_id: LOCAL_SERVER.into() };
        assert!(run(&cx, &team.owner, again).await.is_err());
        assert_eq!(watched(db).await.unwrap()[LOCAL_SERVER].tell_about, TellAbout::High);

        assert!(undo(&cx, &team.owner, &on).await.is_err(), "it was changed since");
        let off = done(&cx, &team.owner, None).await;
        assert_eq!(watch(db, LOCAL_SERVER).await.unwrap(), None);
        assert_eq!(last(db, LOCAL_SERVER).await.unwrap(), None);
        undo(&cx, &team.owner, &off).await.unwrap();
        assert_eq!(watch(db, LOCAL_SERVER).await.unwrap(), Some(nightly(TellAbout::High)));
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_the_install_decides_and_wrong_times_are_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let on = || set(Some(nightly(TellAbout::High)));
        for other in [&team.admin, &team.member] {
            assert!(run(&cx, other, on()).await.is_err());
            assert!(run(&cx, other, set(None)).await.is_err());
        }
        let check = CheckHoles { server_id: LOCAL_SERVER.into() };
        assert!(run(&cx, &team.owner, check).await.is_err(), "it is off");
        for wrong in [
            Watch { hour: 24, ..nightly(TellAbout::High) },
            Watch { time_zone: "Mars".into(), ..nightly(TellAbout::High) },
        ] {
            assert!(run(&cx, &team.owner, set(Some(wrong))).await.is_err());
        }
        let nowhere = SetHoleWatch { server_id: "srv_none".into(), ..on() };
        assert!(run(&cx, &team.owner, nowhere).await.is_err());
        assert!(watched(cx.db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_ai_cannot_watch_less_without_a_person() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        done(&cx, &ai, Some(nightly(TellAbout::High))).await;
        for less in [None, Some(nightly(TellAbout::Critical))] {
            let outcome = run(&cx, &ai, set(less)).await.unwrap();
            assert!(matches!(outcome, Outcome::Waiting { .. }));
        }
    })
    .await;
}
