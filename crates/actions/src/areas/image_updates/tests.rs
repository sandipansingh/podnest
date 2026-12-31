use podnest_core::new_id;
use podnest_db::{
    entities::{environments, volumes},
    kinds::{ServiceKind, SourceKind, VolumeKind},
    sea_orm::{ActiveValue::Set, EntityTrait},
    testing::both,
};

use super::*;
use crate::{
    Outcome,
    areas::{
        projects::CreateProject,
        services::{ChangeService, CreateService, SourceSpec},
    },
    run,
    testing::Team,
    undo,
};

async fn app(cx: &Cx, team: &Team, kind: SourceKind, repo: &str) -> String {
    let project = CreateProject::new(&team.id, "Shop");
    let Outcome::Done { value, .. } = run(cx, &team.owner, project).await.unwrap() else {
        panic!("it waits for approval")
    };
    let environments = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(value.id))
        .one(cx.db.read());
    let environment = environments.await.unwrap().unwrap();
    let mut new = CreateService::new(&environment.id, ServiceKind::App, "Blog");
    new.source = Some(SourceSpec { repo: Some(repo.into()), ..SourceSpec::of(kind) });
    let Outcome::Done { value, .. } = run(cx, &team.owner, new).await.unwrap() else {
        panic!("it waits for approval")
    };
    value.id
}

fn at_three(id: &str) -> ChangeImageUpdates {
    let hour = Some(3);
    let wanted = Wanted { mode: Mode::Auto, hour, time_zone: Some("Asia/Kolkata".into()) };
    ChangeImageUpdates { service_id: id.into(), wanted }
}

fn tell(id: &str) -> ChangeImageUpdates {
    let wanted = Wanted { mode: Mode::Tell, hour: None, time_zone: None };
    ChangeImageUpdates { service_id: id.into(), wanted }
}

#[tokio::test]
async fn it_is_off_until_a_person_asks_and_undo_turns_it_off_again() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, SourceKind::Image, "ghost:6").await;
        assert_eq!(wanted(db.read(), &id).await.unwrap(), Wanted::default());
        assert!(all(db.read()).await.unwrap().is_empty());

        let Outcome::Done { audit_event_id, .. } =
            run(&cx, &team.owner, at_three(&id)).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        assert_eq!(wanted(db.read(), &id).await.unwrap(), at_three(&id).wanted);
        let state = seen(db.read(), &id).await.unwrap();
        let now = cx.clock.now_ms();
        assert_eq!(state.look_at, now);
        // The next 03:00 in India, and not in the time zone of the server.
        let next = state.update_at.unwrap();
        assert!(next > now && next <= now + DAY_MS);
        assert_eq!((next + 5 * HOUR_MS + HOUR_MS / 2) % DAY_MS, 3 * HOUR_MS);

        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert_eq!(wanted(db.read(), &id).await.unwrap(), Wanted::default());
        assert!(all(db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_what_can_have_a_newer_version_can_be_watched() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let refused = async |action: ChangeImageUpdates| {
            run(&cx, &team.owner, action).await.unwrap_err().public_message()
        };
        let pinned = format!("ghost@sha256:{}", "a".repeat(64));
        let pinned = app(&cx, &team, SourceKind::Image, &pinned).await;
        assert!(refused(tell(&pinned)).await.contains("never changes"));
        let code = app(&cx, &team, SourceKind::Git, "https://example.com/blog.git").await;
        assert!(refused(tell(&code)).await.contains("ready-made image"));

        let id = app(&cx, &team, SourceKind::Image, "ghost:6").await;
        let with = |hour, time_zone: Option<&str>| {
            let mut action = at_three(&id);
            (action.wanted.hour, action.wanted.time_zone) = (hour, time_zone.map(Into::into));
            action
        };
        assert!(refused(with(Some(24), Some("UTC"))).await.contains("hour"));
        assert!(refused(with(None, Some("UTC"))).await.contains("hour"));
        refused(with(Some(3), Some("Mars"))).await;
        refused(with(Some(3), None)).await;
        assert!(all(db.read()).await.unwrap().is_empty());

        // It can always be turned off, also when the app has another source by now.
        run(&cx, &team.owner, tell(&id)).await.unwrap();
        let mut change = ChangeService::new(&id);
        let repo = Some("https://example.com/blog.git".into());
        change.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Git) });
        run(&cx, &team.owner, change).await.unwrap();
        let off = ChangeImageUpdates { service_id: id.clone(), wanted: Wanted::default() };
        run(&cx, &team.owner, off).await.unwrap();
        assert!(all(db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn updates_by_themselves_need_the_rights_of_a_deploy() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = app(&cx, &team, SourceKind::Image, "ghost:6").await;
        let tx = db.begin_write().await.unwrap();
        let needed = |all: Vec<(String, Target)>| -> Vec<String> {
            all.into_iter().map(|(permission, _)| permission).collect()
        };
        assert!(needed(tell(&id).needs(&tx).await.unwrap()).is_empty());
        assert_eq!(needed(at_three(&id).needs(&tx).await.unwrap()), ["deploys.create"]);
        // New code beside a folder of the server is as much as adding the folder.
        volumes::Entity::insert(volumes::ActiveModel {
            id: Set(new_id("vol")),
            service_id: Set(id.clone()),
            name: Set("data".into()),
            mount_path: Set("/data".into()),
            kind: Set(VolumeKind::Folder),
            marker_id: Set(Some("/srv/data".into())),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let with_folder = needed(at_three(&id).needs(&tx).await.unwrap());
        assert!(with_folder.contains(&"servers.mount".to_owned()), "{with_folder:?}");
        assert!(needed(tell(&id).needs(&tx).await.unwrap()).is_empty());
        drop(tx);
        run(&cx, &team.member, at_three(&id)).await.unwrap_err();
        assert_eq!(at_three(&id).risk(), Risk::Risky);
    })
    .await;
}

#[test]
fn what_runs_is_known_by_its_deploy() {
    let mut seen = Seen::default();
    for number in 0..20 {
        seen.learn(Known {
            deploy_id: format!("dep_{number}"),
            image: "ghost:6".into(),
            digest: number.to_string(),
            sure: false,
        });
    }
    assert_eq!(seen.known.len(), MOST_KNOWN);
    assert!(seen.of("dep_0").is_none());
    assert_eq!(seen.of("dep_19").unwrap().digest, "19");
    let sure = Known { sure: true, digest: "x".into(), ..seen.of("dep_19").unwrap().clone() };
    seen.learn(sure.clone());
    assert_eq!((seen.known.len(), seen.of("dep_19")), (MOST_KNOWN, Some(&sure)));
}
