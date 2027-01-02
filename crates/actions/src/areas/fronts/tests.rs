use podnest_db::testing::both;

use super::*;
use crate::{Actor, Outcome, run, testing::Team, undo};

async fn add(cx: &Cx, id: &str, team_id: Option<&str>) {
    let tx = cx.db.begin_write().await.unwrap();
    servers::Entity::insert(servers::ActiveModel {
        id: Set(id.into()),
        team_id: Set(team_id.map(Into::into)),
        name: Set(id.into()),
        kind: Set(ServerKind::Ssh),
        host: Set(Some("192.168.1.9".into())),
        status: Set(ONLINE.into()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn set(cx: &Cx, actor: &Actor, server: &str, through: Option<&str>) -> Result<String> {
    let action = SetFront { server_id: server.into(), through: through.map(Into::into) };
    match run(cx, actor, action).await? {
        Outcome::Done { audit_event_id, .. } => Ok(audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn a_server_gets_its_visitors_through_another_one() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        for id in ["srv_a", "srv_b", "srv_c"] {
            add(&cx, id, None).await;
        }
        assert!(of(&cx, "srv_b").await.unwrap().is_none(), "off by default");
        let event = set(&cx, &team.owner, "srv_b", Some("srv_a")).await.unwrap();
        let first = of(&cx, "srv_b").await.unwrap().unwrap();
        assert_eq!(first.through, "srv_a");
        assert_eq!(behind(&cx, "srv_a").await.unwrap().len(), 1);

        // The secret is not in the database as it is.
        let row = settings::Entity::find().filter(settings::Column::Key.eq(key("srv_b")));
        let row = row.one(cx.db.read()).await.unwrap().unwrap();
        assert!(!row.value.unwrap().0.to_string().contains(first.key.word.expose()));

        // No chains, and no circles.
        for (server, through) in [("srv_c", "srv_b"), ("srv_a", "srv_c"), ("srv_c", "srv_c")] {
            assert!(set(&cx, &team.owner, server, Some(through)).await.is_err(), "{server}");
        }
        assert!(set(&cx, &team.member, "srv_b", None).await.is_err());

        undo(&cx, &team.owner, &event).await.unwrap();
        assert!(all(cx.db.read()).await.unwrap().is_empty());
        set(&cx, &team.owner, "srv_b", Some("srv_a")).await.unwrap();
        let second = of(&cx, "srv_b").await.unwrap().unwrap();
        assert_ne!(first.key.word.expose(), second.key.word.expose(), "a new secret");

        // Without its front, a server is on its own again.
        let tx = cx.db.begin_write().await.unwrap();
        servers::Entity::delete_by_id("srv_a").exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(of(&cx, "srv_b").await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn the_server_of_another_team_is_not_found() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        add(&cx, "srv_a", Some(&other.id)).await;
        add(&cx, "srv_b", Some(&team.id)).await;
        let error = set(&cx, &team.owner, "srv_b", Some("srv_a")).await.unwrap_err();
        assert!(matches!(error, Error::NotFound { .. }), "{error:?}");
    })
    .await;
}
