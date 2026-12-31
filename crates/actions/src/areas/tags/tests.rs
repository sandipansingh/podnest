use podnest_db::{Db, entities::environments, kinds::ServiceKind, testing::both};

use super::*;
use crate::{
    Outcome,
    areas::{copies::DuplicateService, projects::CreateProject, services::CreateService},
    run,
    testing::Team,
    undo,
};

async fn go<A: Action>(cx: &Cx, team: &Team, action: A) -> (A::Output, String) {
    match run(cx, &team.admin, action).await.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn app(cx: &Cx, team: &Team) -> String {
    let project = go(cx, team, CreateProject::new(&team.id, "Shop")).await.0.id;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    go(cx, team, CreateService::new(environment.id, ServiceKind::App, "web")).await.0.id
}

async fn names(db: &Db, service: &str) -> Vec<String> {
    let tags = of_service(db.read(), service).await.unwrap();
    tags.into_iter().map(|tag| tag.name).collect()
}

fn set(service: &str, tags: &[&str]) -> SetServiceTags {
    let tag_ids = tags.iter().map(|id| (*id).to_owned()).collect();
    SetServiceTags { service_id: service.to_owned(), tag_ids }
}

#[tokio::test]
async fn a_service_gets_tags_and_every_step_can_be_undone() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let app = app(&cx, &team).await;
        let (blue, _) = go(&cx, &team, CreateTag::new(&team.id, "Shop", "#1F6FEB")).await;
        let (red, _) = go(&cx, &team, CreateTag::new(&team.id, "Old", "#ff0000")).await;
        go(&cx, &team, set(&app, &[&blue.id])).await;
        let (_, both) = go(&cx, &team, set(&app, &[&red.id, &blue.id])).await;
        assert_eq!(names(&db, &app).await, ["Old", "Shop"]);
        // A copy has the same ones.
        let (copy, _) = go(&cx, &team, DuplicateService::new(&app, "two")).await;
        assert_eq!(names(&db, &copy.id).await, ["Old", "Shop"]);

        let (_, deleted) = go(&cx, &team, DeleteTag { id: red.id.clone() }).await;
        assert_eq!(names(&db, &app).await, ["Shop"]);
        undo(&cx, &team.admin, &deleted).await.unwrap();
        assert_eq!(names(&db, &copy.id).await, ["Old", "Shop"]);
        undo(&cx, &team.admin, &both).await.unwrap();
        assert_eq!(names(&db, &app).await, ["Shop"]);

        let change = ChangeTag { id: blue.id.clone(), name: Some("Store".into()), color: None };
        let (_, changed) = go(&cx, &team, change).await;
        assert_eq!(names(&db, &app).await, ["Store"]);
        undo(&cx, &team.admin, &changed).await.unwrap();
        let tag = tags::Entity::find_by_id(&blue.id).one(db.read()).await.unwrap().unwrap();
        assert_eq!((&*tag.name, &*tag.color), ("Shop", "#1f6feb"));
    })
    .await;
}

#[tokio::test]
async fn wrong_tags_are_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let app = app(&cx, &team).await;
        let theirs = go(&cx, &other, CreateTag::new(&other.id, "Theirs", "#000000")).await.0.id;
        go(&cx, &team, CreateTag::new(&team.id, "Shop", "#000000")).await;
        let code = async |actor, action| run(&cx, actor, action).await.err().unwrap().code();
        assert_eq!(
            code(&team.admin, CreateTag::new(&team.id, "shop", "#000000")).await,
            "conflict"
        );
        for wrong in ["", "red", "#12345", "#12345g", "#000000;x"] {
            assert_eq!(code(&team.admin, CreateTag::new(&team.id, "x", wrong)).await, "invalid");
        }
        assert_eq!(code(&team.member, CreateTag::new(&team.id, "x", "#000000")).await, "forbidden");
        assert_eq!(code(&other.owner, CreateTag::new(&team.id, "x", "#000000")).await, "not_found");
        let error = run(&cx, &team.admin, set(&app, &[&theirs])).await.err().unwrap();
        assert_eq!(error.code(), "not_found");
        let error = run(&cx, &team.owner, DeleteTag { id: theirs }).await.err().unwrap();
        assert_eq!(error.code(), "not_found");
    })
    .await;
}
