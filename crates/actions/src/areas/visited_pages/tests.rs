use podnest_db::{entities::environments, testing::both};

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

fn set(service_id: &str, on: bool, skip: &[&str]) -> SetVisitedPages {
    let skip = skip.iter().map(|path| (*path).to_owned()).collect();
    SetVisitedPages { service_id: service_id.to_owned(), on, skip }
}

#[tokio::test]
async fn it_is_off_until_an_admin_switches_it_on_and_undo_puts_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = service(&cx, &team, ServiceKind::App, "public").await;
        let now = async || of(db.read(), &id).await.unwrap();
        assert_eq!(now().await, VisitedPages::default());
        assert!(run(&cx, &team.member, set(&id, true, &[])).await.is_err());

        let done = run(&cx, &team.admin, set(&id, true, &[" /cart ", "", "/cart"])).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = done else { panic!("it waits for approval") };
        assert_eq!(now().await, VisitedPages { on: true, skip: vec!["/cart".into()] });
        assert_eq!(all(db.read()).await.unwrap(), *std::slice::from_ref(&id));
        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert_eq!(now().await, VisitedPages::default());
        assert!(all(db.read()).await.unwrap().is_empty());

        // What was named stays while it is off.
        run(&cx, &team.admin, set(&id, false, &["/cart"])).await.unwrap();
        assert_eq!(now().await.skip, ["/cart"]);
        for wrong in ["cart", "/cart?a=1", "/c*", "/a\nb"] {
            assert!(run(&cx, &team.admin, set(&id, true, &[wrong])).await.is_err(), "{wrong}");
        }
        let tx = db.begin_write().await.unwrap();
        forget(&tx, &id).await.unwrap();
        tx.commit().await.unwrap();
        assert!(all(db.read()).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_an_app_with_visitors_has_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        for (kind, reach) in [
            (ServiceKind::Database, "public"),
            (ServiceKind::App, "private"),
            (ServiceKind::App, "nobody"),
        ] {
            let id = service(&cx, &team, kind, reach).await;
            assert!(run(&cx, &team.owner, set(&id, true, &[])).await.is_err(), "{reach}");
        }
    })
    .await;
}

async fn views(db: &Db, service_id: &str, day: i64, path: &str, count: i64) {
    let row = visitor_counts::ActiveModel {
        service_id: Set(service_id.to_owned()),
        day: Set(day),
        kind: Set(PAGE.to_owned()),
        name: Set(path.to_owned()),
        count: Set(count),
    };
    visitor_counts::Entity::insert(row).exec_without_returning(db.usage()).await.unwrap();
}

#[tokio::test]
async fn the_most_visited_pages_of_the_last_days_come_first() {
    both(|db| async move {
        let today = 20_000;
        let most = async |skip: &[&str]| {
            let skip: Vec<String> = skip.iter().map(|path| (*path).to_owned()).collect();
            let now_ms = today * DAY_MS + 5;
            let all = most_visited(&db, "svc_1", &skip, now_ms).await.unwrap();
            all.into_iter().map(|page| (page.path, page.views)).collect::<Vec<_>>()
        };
        assert!(most(&[]).await.is_empty());
        for (day, path, count) in [
            (today, "/", 4),
            (today - 6, "/", 5),
            (today, "/prices", 20),
            // Too few, too old, or of another app.
            (today, "/rare", 4),
            (today - 7, "/old", 90),
            // What may change something, or is not one page.
            (today, "/Log-Out", 90),
            (today, "/item/3/delete", 90),
            (today, "/invite/*", 90),
            (today, "*", 90),
            (today, "/.podnest/login", 90),
            (today, "/account", 8),
            (today, "/Account/orders", 7),
            (today, "/accounting", 6),
        ] {
            views(&db, "svc_1", day, path, count).await;
        }
        views(&db, "svc_2", today, "/other", 90).await;
        let named = |all: &[(&str, i64)]| {
            all.iter().map(|(path, views)| ((*path).to_owned(), *views)).collect::<Vec<_>>()
        };
        let all = [
            ("/prices", 20),
            ("/", 9),
            ("/account", 8),
            ("/Account/orders", 7),
            ("/accounting", 6),
        ];
        assert_eq!(most(&[]).await, named(&all));
        assert_eq!(most(&["/account/"]).await, named(&[all[0], all[1], all[4]]));
        assert_eq!(most(&["/"]).await, named(&[all[0], all[2], all[3], all[4]]));

        for number in 0..30 {
            views(&db, "svc_1", today, &format!("/many/{number}"), 50).await;
        }
        assert_eq!(most(&[]).await.len(), MOST_PAGES);
    })
    .await;
}
