use podnest_db::{entities::environments, kinds::DeployState, kinds::DeployTrigger, testing::both};

use super::*;
use crate::{LOCAL_SERVER, Outcome, areas::projects::CreateProject, run, testing::Team, undo};

async fn service(cx: &Cx, team: &Team, kind: ServiceKind, reach: &str) -> String {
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
        settings: Set(Json(json!({ "reach": reach }))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn goes_live(cx: &Cx, service_id: &str, deploy_id: &str) {
    use podnest_db::entities::deploys;

    let tx = cx.db.begin_write().await.unwrap();
    deploys::Entity::insert(deploys::ActiveModel {
        id: Set(deploy_id.to_owned()),
        service_id: Set(service_id.to_owned()),
        number: Set(1),
        url_id: Set("abcdefghij".to_owned()),
        state: Set(DeployState::Ready),
        trigger: Set(DeployTrigger::Manual),
        settings: Set(Json(json!({}))),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    let live = services::ActiveModel {
        id: Set(service_id.to_owned()),
        live_deploy_id: Set(Some(deploy_id.to_owned())),
        ..Default::default()
    };
    services::Entity::update(live).exec(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

fn set(id: &str, on: bool) -> SetPublicSecrets {
    SetPublicSecrets { service_id: id.to_owned(), on }
}

async fn save(cx: &Cx, id: &str, deploy_id: &str) -> bool {
    let seen = Seen { deploy_id: deploy_id.to_owned(), files: 1, ..Seen::default() };
    let tx = cx.db.begin_write().await.unwrap();
    let saved = save_seen(&tx, id, &seen).await.unwrap();
    tx.commit().await.unwrap();
    saved
}

#[tokio::test]
async fn it_is_off_by_default_and_can_be_taken_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let shop = service(&cx, &team, ServiceKind::App, "public").await;
        goes_live(&cx, &shop, "dep_1").await;
        assert!(all_on(cx.db.read()).await.unwrap().is_empty());
        assert!(!save(&cx, &shop, "dep_1").await, "it is off");

        let Outcome::Done { audit_event_id, .. } =
            run(&cx, &team.owner, set(&shop, true)).await.unwrap()
        else {
            panic!("it waits for approval");
        };
        assert_eq!(all_on(cx.db.read()).await.unwrap(), [shop.clone()].into());
        assert!(!save(&cx, &shop, "dep_0").await, "another version is live");
        assert!(save(&cx, &shop, "dep_1").await);
        assert!(seen(cx.db.read(), &shop).await.unwrap().unwrap().is_done("dep_1"));

        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert!(!is_on(cx.db.read(), &shop).await.unwrap());
        assert!(all_seen(cx.db.read()).await.unwrap().is_empty());
        assert!(run(&cx, &team.member, set(&shop, true)).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn only_apps_with_public_pages_have_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        for (kind, reach) in [
            (ServiceKind::App, "private"),
            (ServiceKind::App, "nobody"),
            (ServiceKind::Database, "public"),
        ] {
            let id = service(&cx, &team, kind, reach).await;
            assert!(run(&cx, &team.owner, set(&id, true)).await.is_err(), "{reach}");
        }
    })
    .await;
}

#[test]
fn a_version_without_a_page_is_asked_a_few_times() {
    let mut seen = Seen { deploy_id: "dep_1".to_owned(), ..Seen::default() };
    assert!(!seen.is_done("dep_1"));
    seen.tries = TRIES;
    assert!(seen.is_done("dep_1"));
    assert!(!seen.is_done("dep_2"));
}
