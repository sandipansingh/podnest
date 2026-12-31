use podnest_db::{
    entities::environments,
    sea_orm::{ActiveModelTrait, IntoActiveModel},
    testing::both,
};

use super::*;
use crate::{LOCAL_SERVER, Outcome, areas::projects::CreateProject, run, testing::Team, undo};

const A: &str = "GPU-aaaaaaaa-0000-0000-0000-000000000000";
const B: &str = "GPU-bbbbbbbb-0000-0000-0000-000000000000";

async fn app(cx: &Cx, team: &Team, kind: ServiceKind) -> services::Model {
    let project = CreateProject::new(&team.id, "Shop");
    let Outcome::Done { value: project, .. } = run(cx, &team.owner, project).await.unwrap() else {
        panic!("it waits for approval");
    };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let id = new_id("svc");
    let tx = cx.db.begin_write().await.unwrap();
    services::Entity::insert(services::ActiveModel {
        id: Set(id.clone()),
        environment_id: Set(environment.id),
        server_id: Set(LOCAL_SERVER.to_owned()),
        kind: Set(kind),
        name: Set("Shop".to_owned()),
        slug: Set(id.clone()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    services::Entity::find_by_id(id).one(cx.db.read()).await.unwrap().unwrap()
}

fn two_cards() -> ServerGpus {
    let card = |id: &str| GpuCard { id: Some(id.into()), ..GpuCard::default() };
    ServerGpus { cards: vec![card(A), card(B)], ..ServerGpus::default() }
}

async fn chooses(
    cx: &Cx,
    app: &services::Model,
    count: u32,
    server: &ServerGpus,
) -> Result<Vec<String>> {
    let tx = cx.db.begin_write().await.unwrap();
    let cards = choose(&tx, app, count, server).await?;
    tx.commit().await.unwrap();
    Ok(cards)
}

#[tokio::test]
async fn an_app_asks_for_cards_and_undo_takes_them_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app_id = app(&cx, &team, ServiceKind::App).await.id;
        let change = |count| ChangeGpus { service_id: app_id.clone(), count };
        assert_eq!(wanted(db.read(), &app_id).await.unwrap(), 0);
        let Outcome::Done { audit_event_id, .. } = run(&cx, &team.owner, change(2)).await.unwrap()
        else {
            panic!("it waits for approval");
        };
        assert_eq!(wanted(db.read(), &app_id).await.unwrap(), 2);
        assert!(run(&cx, &team.owner, change(MOST + 1)).await.is_err());
        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert_eq!(wanted(db.read(), &app_id).await.unwrap(), 0);

        let database = app(&cx, &team, ServiceKind::Database).await.id;
        let refused = ChangeGpus { service_id: database, count: 1 };
        assert!(run(&cx, &team.owner, refused).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn only_the_team_of_the_server_gets_a_card() {
    both(|db| async move {
        let (cx, _first) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "Other").await;
        let app = app(&cx, &other, ServiceKind::App).await;
        let change = ChangeGpus { service_id: app.id, count: 1 };
        let error = run(&cx, &other.owner, change).await.err().unwrap();
        assert!(error.public_message().contains("team that owns the server"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_preview_gets_no_card() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team, ServiceKind::App).await;
        let environment = environments::Entity::find_by_id(&app.environment_id);
        let mut environment =
            environment.one(db.read()).await.unwrap().unwrap().into_active_model();
        environment.kind = Set(EnvironmentKind::Preview);
        let tx = db.begin_write().await.unwrap();
        environment.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let change = ChangeGpus { service_id: app.id.clone(), count: 1 };
        let error = run(&cx, &team.owner, change).await.err().unwrap();
        assert!(error.public_message().contains("preview"), "{error}");
        // `engine` asks the same before each start.
        let app = Found::find_active(db.read(), &app.id).await.unwrap();
        assert!(check_app(db.read(), &app).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn an_app_keeps_its_card_and_a_new_one_gets_the_least_used() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (one, two) =
            (app(&cx, &team, ServiceKind::App).await, app(&cx, &team, ServiceKind::App).await);
        let mut server = two_cards();
        assert_eq!(chooses(&cx, &one, 1, &server).await.unwrap(), [A]);
        assert_eq!(chooses(&cx, &two, 1, &server).await.unwrap(), [B]);
        server.cards.reverse();
        assert_eq!(chooses(&cx, &one, 1, &server).await.unwrap(), [A]);
        assert_eq!(chooses(&cx, &one, 2, &server).await.unwrap(), [A, B]);
        let users = users(db.read(), LOCAL_SERVER).await.unwrap();
        assert_eq!((users[A].len(), users[B].len()), (1, 2));

        let error = chooses(&cx, &one, 3, &server).await.unwrap_err();
        assert!(error.public_message().contains("3 graphics cards, but the server has 2"));
        server.problem = Some("The driver is missing.".into());
        let error = chooses(&cx, &one, 1, &server).await.unwrap_err();
        assert!(error.public_message().contains("The driver is missing."), "{error}");

        // One in the bin uses no card, and one that wants none any more lets go of it.
        let mut gone = two.into_active_model();
        gone.deleted_at = Set(Some(1));
        let tx = db.begin_write().await.unwrap();
        gone.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(chooses(&cx, &one, 0, &server).await.unwrap(), [""; 0]);
        assert_eq!(super::users(db.read(), LOCAL_SERVER).await.unwrap().len(), 0);
    })
    .await;
}
