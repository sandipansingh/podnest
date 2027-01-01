use podnest_db::{
    entities::{api_keys, audit_events, environments, jobs, services, volumes},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel, QueryOrder, sea_query::Expr},
    testing::both,
    values::Json,
};

use super::*;
use crate::{
    Actor, ActorKind, LOCAL_SERVER, Outcome, areas::projects::CreateProject, run, testing::Team,
};

const TEXT: &str = "password=hunter2";

/// The service and its volume.
async fn app(cx: &Cx, team: &Team, kind: ServiceKind, volume: VolumeKind) -> (String, String) {
    let project = CreateProject::new(&team.id, new_id("Shop"));
    let Outcome::Done { value: project, .. } = run(cx, &team.owner, project).await.unwrap() else {
        panic!("it waits for approval");
    };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project.id))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let (id, volume_id) = (new_id("svc"), new_id("vol"));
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
    volumes::Entity::insert(volumes::ActiveModel {
        id: Set(volume_id.clone()),
        service_id: Set(id.clone()),
        name: Set("data".to_owned()),
        mount_path: Set("/data".to_owned()),
        kind: Set(volume),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (id, volume_id)
}

async fn plain(cx: &Cx, team: &Team) -> (String, String) {
    app(cx, team, ServiceKind::App, VolumeKind::Volume).await
}

fn write((service, volume): &(String, String), content: &[u8]) -> WriteFile {
    let content = BASE64_STANDARD.encode(content).into();
    let path = FilePath::parse("conf/.env").unwrap();
    WriteFile::new(service.clone(), volume.clone(), path, content)
}

fn delete((service_id, volume_id): &(String, String)) -> DeleteFile {
    let path = FilePath::parse("conf").unwrap();
    DeleteFile { service_id: service_id.clone(), volume_id: volume_id.clone(), path }
}

fn read((service_id, volume_id): &(String, String)) -> ReadFile {
    let path = FilePath::parse("conf/.env").unwrap();
    ReadFile { service_id: service_id.clone(), volume_id: volume_id.clone(), path }
}

fn terminal((service_id, _): &(String, String)) -> OpenTerminal {
    OpenTerminal { service_id: service_id.clone(), container: "shop".to_owned() }
}

async fn all_jobs(cx: &Cx) -> Vec<jobs::Model> {
    let jobs = jobs::Entity::find().order_by_asc(jobs::Column::Id);
    jobs.all(cx.db.read()).await.unwrap()
}

fn forbidden<T: std::fmt::Debug>(result: Result<T>) {
    assert!(matches!(result, Err(Error::Forbidden { .. })), "{result:?}");
}

fn missing<T: std::fmt::Debug>(result: Result<T>) {
    assert!(matches!(result, Err(Error::NotFound { .. })), "{result:?}");
}

fn waits<T: std::fmt::Debug>(result: Result<Outcome<T>>) {
    assert!(matches!(result, Ok(Outcome::Waiting { .. })), "{result:?}");
}

#[tokio::test]
async fn a_change_is_a_job_that_hides_the_content() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let at = plain(&cx, &team).await;
        let Outcome::Done { value, .. } =
            run(&cx, &team.admin, write(&at, TEXT.as_bytes())).await.unwrap()
        else {
            panic!("it waits")
        };
        let jobs = all_jobs(&cx).await;
        assert_eq!((jobs.len(), &jobs[0].id), (1, &value.job_id));
        let payload = &jobs[0].payload.0;
        assert_eq!((&payload["handler"], &payload["path"]), (&json!(WRITE), &json!("conf/.env")));
        assert_eq!(jobs[0].group_key.as_deref(), Some(&*format!("files:{}", at.1)));
        let (id, sealed) = (&payload["write_id"], &payload["content_sealed"]);
        let (id, sealed) = (id.as_str().unwrap(), sealed.as_str().unwrap());
        assert_eq!(open_content(&cx.secrets, id, sealed).unwrap(), TEXT.as_bytes());
        // Content from one change cannot be moved to another.
        assert!(open_content(&cx.secrets, "write_other", sealed).is_err());

        run(&cx, &team.admin, delete(&at)).await.unwrap();
        assert_eq!(all_jobs(&cx).await.len(), 2);

        let history = audit_events::Entity::find().all(cx.db.read()).await.unwrap();
        let everything = format!("{history:?} {:?}", all_jobs(&cx).await);
        assert!(everything.contains("files.write") && everything.contains("conf/.env"));
        for secret in [TEXT, &BASE64_STANDARD.encode(TEXT)] {
            assert!(!everything.contains(secret), "{everything}");
        }
    })
    .await;
}

#[tokio::test]
async fn only_an_admin_gets_to_files_and_terminals() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let at = plain(&cx, &team).await;
        forbidden(run(&cx, &team.member, write(&at, b"x")).await.map(drop));
        forbidden(run(&cx, &team.member, delete(&at)).await.map(drop));
        forbidden(run(&cx, &team.member, read(&at)).await.map(drop));
        forbidden(run(&cx, &team.member, terminal(&at)).await.map(drop));
        run(&cx, &team.admin, read(&at)).await.unwrap();
        run(&cx, &team.admin, terminal(&at)).await.unwrap();

        let stranger = Team::add(&cx, "other").await.owner;
        missing(run(&cx, &stranger, write(&at, b"x")).await.map(drop));
        missing(run(&cx, &stranger, delete(&at)).await.map(drop));
        missing(run(&cx, &stranger, read(&at)).await.map(drop));
        missing(run(&cx, &stranger, terminal(&at)).await.map(drop));
        assert!(all_jobs(&cx).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_ai_waits_for_approval() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let at = plain(&cx, &team).await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        waits(run(&cx, &ai, write(&at, b"x")).await);
        waits(run(&cx, &ai, delete(&at)).await);
        waits(run(&cx, &ai, read(&at)).await);
        waits(run(&cx, &ai, terminal(&at)).await);
        assert!(all_jobs(&cx).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_volume_of_another_service_is_not_there() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (one, two) = (plain(&cx, &team).await, plain(&cx, &team).await);
        let mixed = (one.0.clone(), two.1.clone());
        missing(run(&cx, &team.owner, write(&mixed, b"x")).await.map(drop));
        missing(run(&cx, &team.owner, delete(&mixed)).await.map(drop));
        missing(run(&cx, &team.owner, read(&mixed)).await.map(drop));
    })
    .await;
}

#[tokio::test]
async fn databases_and_server_folders_stay_closed() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let database = app(&cx, &team, ServiceKind::Database, VolumeKind::Volume).await;
        let folder = app(&cx, &team, ServiceKind::App, VolumeKind::Folder).await;
        for at in [&database, &folder] {
            for result in [
                run(&cx, &team.owner, write(at, b"x")).await.map(drop),
                run(&cx, &team.owner, delete(at)).await.map(drop),
                run(&cx, &team.owner, read(at)).await.map(drop),
            ] {
                assert!(matches!(result, Err(Error::Conflict { .. })), "{result:?}");
            }
        }
        // A role may allow terminals but not the data of databases.
        run(&cx, &team.owner, terminal(&database)).await.unwrap();
        let services_only = team.key.clone();
        let tx = cx.db.begin_write().await.unwrap();
        api_keys::Entity::update_many()
            .col_expr(api_keys::Column::Permissions, Expr::value(Json(json!(["services.*"]))))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let ordinary = plain(&cx, &team).await;
        run(&cx, &services_only, terminal(&ordinary)).await.unwrap();
        // A shell beside a folder of the server is a way to that folder.
        forbidden(run(&cx, &services_only, terminal(&folder)).await.map(drop));
        run(&cx, &team.owner, terminal(&folder)).await.unwrap();
        forbidden(run(&cx, &services_only, terminal(&database)).await.map(drop));
    })
    .await;
}

#[tokio::test]
async fn a_file_that_is_too_large_or_not_base64_is_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let at = plain(&cx, &team).await;
        run(&cx, &team.owner, write(&at, &vec![7; LARGEST_FILE])).await.unwrap();
        let large = run(&cx, &team.owner, write(&at, &vec![7; LARGEST_FILE + 1])).await;
        let mut wrong = write(&at, b"");
        wrong.content = "no base64!".to_owned().into();
        for result in [large, run(&cx, &team.owner, wrong).await] {
            let error = result.map(drop).unwrap_err();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "content_base64"));
        }
    })
    .await;
}

#[tokio::test]
async fn a_role_that_may_change_files_may_not_delete_them() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let at = plain(&cx, &team).await;
        let tx = cx.db.begin_write().await.unwrap();
        api_keys::Entity::update_many()
            .col_expr(api_keys::Column::Permissions, Expr::value(Json(json!(["volumes.update"]))))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        run(&cx, &team.key, write(&at, b"x")).await.unwrap();
        forbidden(run(&cx, &team.key, delete(&at)).await.map(drop));
    })
    .await;
}

/// A script in a volume runs beside these folders, so changing it gives them too.
#[tokio::test]
async fn changes_beside_folders_of_the_server_need_the_owner_of_the_install() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let at = app(&cx, &team, ServiceKind::Compose, VolumeKind::Volume).await;
        run(&cx, &team.admin, write(&at, b"x")).await.unwrap();
        run(&cx, &team.admin, delete(&at)).await.unwrap();

        let tx = cx.db.begin_write().await.unwrap();
        let row = services::Entity::find_by_id(&at.0).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        row.settings = Set(Json(json!({ "server_folders": ["/"] })));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        for refused in [
            run(&cx, &team.admin, write(&at, b"x")).await.map(drop),
            run(&cx, &team.admin, delete(&at)).await.map(drop),
            run(&cx, &team.admin, terminal(&at)).await.map(drop),
        ] {
            let error = refused.expect_err("it was allowed");
            assert!(
                matches!(&error, Error::Forbidden { permission } if permission == "servers.mount"),
                "{error}"
            );
        }
        run(&cx, &team.owner, write(&at, b"x")).await.unwrap();
        run(&cx, &team.owner, delete(&at)).await.unwrap();
        run(&cx, &team.owner, terminal(&at)).await.unwrap();
    })
    .await;
}
