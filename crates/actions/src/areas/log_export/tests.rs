use podnest_core::Secret;
use podnest_db::{
    entities::{environments, members},
    kinds::ServiceKind,
    testing::both,
};

use super::*;
use crate::{
    Actor, ActorKind, Outcome,
    areas::{
        connections::{CreateConnection, DeleteConnection},
        databases::{CreateDatabase, NewDatabase},
        projects::CreateProject,
        services::CreateService,
        teams::{members::ChangeMember, roles::CreateRole},
    },
    run,
    testing::Team,
    undo,
};

async fn done<A: Action>(cx: &Cx, actor: &Actor, action: A) -> (A::Output, String) {
    match run(cx, actor, action).await.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn service(cx: &Cx, team: &Team) -> String {
    let (project, _) = done(cx, &team.owner, CreateProject::new(&team.id, "Shop")).await;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let new = CreateService::new(environment.id, ServiceKind::App, "Shop");
    done(cx, &team.owner, new).await.0.id
}

async fn connection(cx: &Cx, team: &Team, kind: ConnectionKind, provider: &str) -> String {
    let field = if kind == ConnectionKind::Logs { "url" } else { "api_token" };
    let settings = [(field.to_owned(), Some(Secret::from("https://logs.example.com")))];
    let (team_id, provider) = (team.id.clone(), provider.to_owned());
    let new =
        CreateConnection::new(team_id, kind, provider, "Our logs".to_owned(), settings.into());
    done(cx, &team.owner, new).await.0.id
}

fn set(service_id: &str, connections: &[&str]) -> SetLogTargets {
    SetLogTargets {
        service_id: service_id.to_owned(),
        connection_ids: connections.iter().map(|id| (*id).to_owned()).collect(),
    }
}

#[tokio::test]
async fn an_admin_sets_the_targets_and_undo_puts_them_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = service(&cx, &team).await;
        let a = connection(&cx, &team, ConnectionKind::Logs, "loki").await;
        let b = connection(&cx, &team, ConnectionKind::Logs, "loki").await;
        assert!(all(db.read()).await.unwrap().is_empty());

        let refused = run(&cx, &team.member, set(&shop, &[&a])).await.unwrap_err();
        assert!(matches!(refused, Error::Forbidden { .. }), "{refused:?}");
        let stranger = Team::add(&cx, "other").await;
        let refused = run(&cx, &stranger.owner, set(&shop, &[&a])).await.unwrap_err();
        assert!(matches!(refused, Error::NotFound { .. }), "{refused:?}");

        let first = cx.clock.now_ms();
        done(&cx, &team.admin, set(&shop, &[&a])).await;
        team.clock.advance(std::time::Duration::from_secs(5));
        let (_, event) = done(&cx, &team.admin, set(&shop, &[&a, &b])).await;
        // The one that was there goes on where it was.
        let both = Targets::from([(a.clone(), first), (b.clone(), first + 5_000)]);
        assert_eq!(of(db.read(), &shop).await.unwrap(), both);
        assert_eq!(all(db.read()).await.unwrap(), BTreeMap::from([(shop.clone(), both)]));

        undo(&cx, &team.admin, &event).await.unwrap();
        assert_eq!(of(db.read(), &shop).await.unwrap(), Targets::from([(a.clone(), first)]));
        done(&cx, &team.admin, set(&shop, &[])).await;
        assert!(all(db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_log_connections_of_the_same_team_are_taken() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = service(&cx, &team).await;
        let other = Team::add(&cx, "other").await;
        let theirs = connection(&cx, &other, ConnectionKind::Logs, "loki").await;
        let refused = run(&cx, &team.owner, set(&shop, &[&theirs])).await.unwrap_err();
        assert!(matches!(refused, Error::NotFound { .. }), "{refused:?}");

        let cloud = connection(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let refused = run(&cx, &team.owner, set(&shop, &[&cloud])).await.unwrap_err();
        assert!(matches!(refused, Error::Invalid { .. }), "{refused:?}");

        let many: Vec<String> = (0..=MOST_TARGETS).map(|id| id.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let refused = run(&cx, &team.owner, set(&shop, &many)).await.unwrap_err();
        assert!(matches!(refused, Error::Invalid { .. }), "{refused:?}");
        assert!(all(db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_log_of_a_database_needs_the_same_right_as_reading_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = service(&cx, &team).await;
        let environment = environments::Entity::find().one(db.read()).await.unwrap().unwrap();
        let new = CreateDatabase::new(NewDatabase {
            environment_id: environment.id,
            server_id: crate::LOCAL_SERVER.into(),
            name: "Orders".into(),
            engine: "postgres".into(),
            ..Default::default()
        });
        let orders = done(&cx, &team.owner, new.unwrap()).await.0.id;
        let logs = connection(&cx, &team, ConnectionKind::Logs, "loki").await;
        // Whoever may change services and read logs, but not change databases.
        let own =
            CreateRole::new(&team.id, "Apps", ["*.read", "services.*"].map(str::to_owned).to_vec());
        let own = done(&cx, &team.owner, own).await.0.id;
        let member = members::Entity::find().filter(members::Column::UserId.eq(&team.member.id));
        let member = member.one(db.read()).await.unwrap().unwrap();
        let change = ChangeMember { role_id: Some(own), ..ChangeMember::new(&member.id) };
        done(&cx, &team.owner, change).await;

        done(&cx, &team.member, set(&shop, &[&logs])).await;
        let refused = run(&cx, &team.member, set(&orders, &[&logs])).await.unwrap_err();
        assert!(refused.public_message().contains("databases.update"), "{refused:?}");
        done(&cx, &team.admin, set(&orders, &[&logs])).await;
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_a_person_who_sees_where_the_log_goes() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = service(&cx, &team).await;
        let logs = connection(&cx, &team, ConnectionKind::Logs, "loki").await;
        let ai = Actor { kind: ActorKind::Mcp, id: team.key.id.clone(), ip: None };
        let asked = run(&cx, &ai, set(&shop, &[&logs])).await.unwrap();
        let Outcome::Waiting { change, .. } = asked else { panic!("it was done at once") };
        assert!(change.warnings[0].contains("Our logs (Grafana Loki)"), "{:?}", change.warnings);
        assert!(all(db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_deleted_connection_does_not_block_the_others() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let shop = service(&cx, &team).await;
        let a = connection(&cx, &team, ConnectionKind::Logs, "loki").await;
        let b = connection(&cx, &team, ConnectionKind::Logs, "loki").await;
        done(&cx, &team.admin, set(&shop, &[&a, &b])).await;
        done(&cx, &team.owner, DeleteConnection { id: a }).await;
        done(&cx, &team.admin, set(&shop, &[&b])).await;
        assert_eq!(of(db.read(), &shop).await.unwrap().into_keys().collect::<Vec<_>>(), [b]);
    })
    .await;
}
