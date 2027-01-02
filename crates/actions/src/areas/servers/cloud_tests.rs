//! Renting a server. Nothing here talks to a cloud.

use podnest_core::{Error, Result, Secret, new_id};
use podnest_db::{
    entities::{jobs, members, servers},
    kinds::{ConnectionKind, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
};

use super::{
    AddServer, Credentials, DeleteServer, ServerRef, UpdateServer,
    cloud::{Order, RemoveFromCloud, RentServer, SaveOrder, Step, Wanted},
};
use crate::{
    Actor, ActorKind, Cx, Outcome,
    areas::{
        connections::{CreateConnection, DeleteConnection},
        teams::{members::ChangeMember, roles::CreateRole},
    },
    preview, run,
    testing::Team,
    undo,
};

fn done<T>(result: Result<Outcome<T>>) -> (T, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn connect(cx: &Cx, team: &Team, kind: ConnectionKind, provider: &str) -> String {
    let token = |name: &str| (name.to_owned(), Some(Secret::from("secret-token")));
    let settings = [token(if provider == "hetzner" { "api_token" } else { "token" })].into();
    let (id, name) = (team.id.clone(), "Our cloud".to_owned());
    let new = CreateConnection::new(id, kind, provider.to_owned(), name, settings);
    done(run(cx, &team.owner, new).await).0.id
}

fn rent(team: Option<&Team>, connection_id: &str) -> RentServer {
    let what = Wanted {
        connection_id: connection_id.into(),
        location: "fsn1".into(),
        size: "cx23".into(),
        image: "ubuntu-24.04".into(),
        monthly_price: Some("3.79 EUR".into()),
        order_key: new_id("order"),
    };
    RentServer::new(team.map(|team| team.id.clone()), "Paris 1", what).unwrap()
}

async fn row(cx: &Cx, id: &str) -> servers::Model {
    servers::Entity::find_by_id(id).one(cx.db.read()).await.unwrap().unwrap()
}

async fn order(cx: &Cx, id: &str) -> Order {
    Credentials::open(&cx.secrets, &row(cx, id).await).unwrap().rented.unwrap().order
}

async fn save(cx: &Cx, id: &str, step: Step) -> Result<Outcome<ServerRef>> {
    run(cx, &Actor::system("engine"), SaveOrder { id: id.into(), step }).await
}

async fn set_job(cx: &Cx, state: JobState) {
    let tx = cx.db.begin_write().await.unwrap();
    let job = jobs::Entity::find().one(&*tx).await.unwrap().unwrap();
    let mut job = job.into_active_model();
    job.state = Set(state);
    job.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn renting_shows_the_price_and_orders_nothing_by_itself() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let plan = preview(&cx, &team.owner, rent(Some(&team), &cloud)).await.unwrap();
        assert!(plan.warnings[0].contains("costs money"), "{plan:?}");
        assert!(plan.warnings[0].contains("3.79 EUR a month"), "{plan:?}");
        assert_eq!(plan.after["connection"], "Our cloud");

        let (server, event) = done(run(&cx, &team.owner, rent(Some(&team), &cloud)).await);
        assert_eq!(order(&cx, &server.id).await, Order::Waiting);
        let job = jobs::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        assert_eq!(job.payload.0["handler"], "servers.check");
        let saved = Credentials::open(&cx.secrets, &row(&cx, &server.id).await).unwrap();
        let name = saved.rented.unwrap().name;
        assert!(name.starts_with("paris-1-") && server.id.ends_with(&name[8..]), "{name}");
        // Money that is spent does not come back.
        assert!(undo(&cx, &team.owner, &event).await.is_err());

        // The button was pressed twice.
        let twice = run(&cx, &team.owner, rent(Some(&team), &cloud)).await.unwrap_err();
        assert_eq!(twice.code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn only_a_person_who_may_can_rent() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let git = connect(&cx, &team, ConnectionKind::Git, "gitlab").await;

        let error = run(&cx, &team.owner, rent(Some(&team), &git)).await.unwrap_err();
        assert!(matches!(error, Error::Invalid { field, .. } if field == "connection_id"));
        // Another team's account, and a shared server through a team's own account.
        for team_id in [Some(&other), None] {
            let error = run(&cx, &other.owner, rent(team_id, &cloud)).await.unwrap_err();
            assert!(["not_found", "forbidden"].contains(&error.code()), "{error}");
        }
        assert!(run(&cx, &team.member, rent(Some(&team), &cloud)).await.is_err());
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let waiting = run(&cx, &ai, rent(Some(&team), &cloud)).await.unwrap();
        assert!(matches!(waiting, Outcome::Waiting { .. }));
        assert_eq!(jobs::Entity::find().all(cx.db.read()).await.unwrap().len(), 0);
    })
    .await;
}

/// Renting spends the money of a connection, so rights on servers are not enough.
#[tokio::test]
async fn renting_needs_a_right_on_the_connection_too() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let member = members::Entity::find().filter(members::Column::UserId.eq(&team.member.id));
        let member = member.one(cx.db.read()).await.unwrap().unwrap();
        let give = async |name: &str, permissions: &[&str]| {
            let permissions = permissions.iter().map(ToString::to_string).collect();
            let role = CreateRole::new(&team.id, name, permissions);
            let role_id = Some(done(run(&cx, &team.owner, role).await).0.id);
            let change = ChangeMember { role_id, ..ChangeMember::new(&member.id) };
            done(run(&cx, &team.owner, change).await);
        };
        give("Servers", &["servers.*"]).await;
        let new = || rent(Some(&team), &cloud);
        assert_eq!(preview(&cx, &team.member, new()).await.unwrap_err().code(), "forbidden");
        assert_eq!(run(&cx, &team.member, new()).await.unwrap_err().code(), "forbidden");
        give("Buyers", &["servers.*", "connections.read"]).await;
        done(run(&cx, &team.member, new()).await);
    })
    .await;
}

#[tokio::test]
async fn an_order_is_sent_only_once() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let (ServerRef { id }, _) = done(run(&cx, &team.owner, rent(None, &cloud)).await);
        assert!(save(&cx, &id, Step::Place("7".into())).await.is_err());
        // Two programs at the same moment.
        let (one, two) = tokio::join!(save(&cx, &id, Step::Send), save(&cx, &id, Step::Send));
        assert!(one.is_ok() != two.is_ok());
        assert_eq!(order(&cx, &id).await, Order::Sent);
        assert!(save(&cx, &id, Step::Drop).await.is_err());

        done(save(&cx, &id, Step::Place("7".into())).await);
        assert!(save(&cx, &id, Step::Send).await.is_err());
        assert!(save(&cx, &id, Step::Place("8".into())).await.is_err());
        done(save(&cx, &id, Step::Address("203.0.113.7".into())).await);
        assert_eq!(row(&cx, &id).await.host.as_deref(), Some("203.0.113.7"));
        assert_eq!(order(&cx, &id).await, Order::Placed("7".into()));
    })
    .await;
}

#[tokio::test]
async fn a_server_with_a_typed_address_is_not_ordered_any_more() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let (ServerRef { id }, _) = done(run(&cx, &team.owner, rent(None, &cloud)).await);
        let host = Some("203.0.113.7".to_owned());
        let edit = UpdateServer { id: id.clone(), host, ..Default::default() };
        done(run(&cx, &team.owner, edit).await);
        assert!(save(&cx, &id, Step::Send).await.is_err());
        assert_eq!(order(&cx, &id).await, Order::Waiting);
    })
    .await;
}

#[tokio::test]
async fn bringing_a_removed_server_back_buys_nothing() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let (ServerRef { id }, _) = done(run(&cx, &team.owner, rent(None, &cloud)).await);
        // While the order is on its way, the server must not be forgotten.
        set_job(&cx, JobState::Running).await;
        let delete = || DeleteServer { id: id.clone() };
        assert!(run(&cx, &team.owner, delete()).await.is_err());
        set_job(&cx, JobState::Failed).await;
        let (_, event) = done(run(&cx, &team.owner, delete()).await);
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(row(&cx, &id).await.host, None);
        assert_eq!(order(&cx, &id).await, Order::Dropped);
        assert!(save(&cx, &id, Step::Send).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn only_a_known_order_is_given_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let (ServerRef { id }, _) = done(run(&cx, &team.owner, rent(None, &cloud)).await);
        let back = || RemoveFromCloud { id: id.clone() };
        done(save(&cx, &id, Step::Send).await);
        assert!(run(&cx, &team.owner, back()).await.is_err());
        done(save(&cx, &id, Step::Place("7".into())).await);
        set_job(&cx, JobState::Done).await;
        assert!(run(&cx, &team.member, back()).await.is_err());

        // The account is still needed to give the server back.
        let forget = || DeleteConnection { id: cloud.clone() };
        let error = run(&cx, &team.owner, forget()).await.unwrap_err();
        assert!(error.public_message().contains("Paris 1"), "{error}");

        done(run(&cx, &team.owner, back()).await);
        let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        let handler = |job: &jobs::Model| job.payload.0["handler"] == super::cloud::REMOVE;
        assert_eq!(jobs.iter().filter(|job| handler(job)).count(), 1);
        // Without the server in the list, nobody would give it back.
        let delete = || DeleteServer { id: id.clone() };
        let error = run(&cx, &team.owner, delete()).await.unwrap_err();
        assert!(error.public_message().contains("given back"), "{error}");
        // Nor may another one be reached through it.
        for state in [JobState::Waiting, JobState::Running] {
            let mut job = jobs.iter().find(|job| handler(job)).unwrap().clone().into_active_model();
            job.state = Set(state);
            let tx = cx.db.begin_write().await.unwrap();
            job.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            let add = AddServer::new(None, "Behind", "10.0.0.2", 22, "root", None).unwrap();
            let add = AddServer { via_id: Some(id.clone()), ..add };
            let error = run(&cx, &team.owner, add).await.map(drop).unwrap_err();
            assert!(error.public_message().contains("given back"), "{state:?}: {error}");
        }
        for job in jobs {
            let mut job = job.into_active_model();
            job.state = Set(JobState::Failed);
            let tx = cx.db.begin_write().await.unwrap();
            job.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        }
        done(run(&cx, &team.owner, delete()).await);
        done(run(&cx, &team.owner, forget()).await);
    })
    .await;
}

#[tokio::test]
async fn a_form_that_is_sent_twice_orders_once() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let what = rent(None, &cloud).what;
        let send = async |name: &str| {
            run(&cx, &team.owner, RentServer::new(None, name, what.clone()).unwrap()).await
        };
        let (ServerRef { id }, _) = done(send("Paris 1").await);
        // It has its address already, or got another name.
        done(save(&cx, &id, Step::Send).await);
        done(save(&cx, &id, Step::Place("7".into())).await);
        done(save(&cx, &id, Step::Address("203.0.113.7".into())).await);
        assert!(send("Paris 1").await.unwrap_err().public_message().contains("sent already"));
        assert!(send("Paris 2").await.is_err());
        // Another order for the same name is fine once the first has ended.
        done(run(&cx, &team.owner, rent(None, &cloud)).await);
    })
    .await;
}

/// Otherwise the server would be paid for on and on.
#[tokio::test]
async fn a_check_does_not_replace_giving_a_server_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let (ServerRef { id }, _) = done(run(&cx, &team.owner, rent(None, &cloud)).await);
        done(save(&cx, &id, Step::Send).await);
        done(save(&cx, &id, Step::Place("7".into())).await);
        done(save(&cx, &id, Step::Address("203.0.113.7".into())).await);
        set_job(&cx, JobState::Done).await;
        done(run(&cx, &team.owner, RemoveFromCloud { id: id.clone() }).await);
        assert!(run(&cx, &team.owner, super::CheckServer { id: id.clone() }).await.is_err());
        // A new address asks for a check too.
        let port = Some(2222);
        done(run(&cx, &team.owner, UpdateServer { id, port, ..Default::default() }).await);
        let jobs = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        let gone = jobs.iter().find(|j| j.payload.0["handler"] == super::cloud::REMOVE).unwrap();
        assert_eq!(gone.state, JobState::Waiting, "the give back job was dropped");
    })
    .await;
}

#[tokio::test]
async fn an_order_key_works_once_even_after_the_server_was_removed() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let cloud = connect(&cx, &team, ConnectionKind::Cloud, "hetzner").await;
        let what = rent(None, &cloud).what;
        let again = || RentServer::new(None, "Paris 1", what.clone()).unwrap();
        let (ServerRef { id }, _) = done(run(&cx, &team.owner, again()).await);
        done(save(&cx, &id, Step::Send).await);
        set_job(&cx, JobState::Failed).await;
        done(run(&cx, &team.owner, DeleteServer { id }).await);
        assert!(run(&cx, &team.owner, again()).await.is_err(), "the same key orders again");
        let mut other = again();
        other.what.order_key = new_id("order");
        done(run(&cx, &team.owner, other).await);
    })
    .await;
}
