use std::time::Duration;

use podnest_db::{
    entities::{deploys, environments, members, roles},
    kinds::{DeployState, DeployTrigger, ServerKind, VolumeKind},
    sea_orm::{ActiveModelTrait, sea_query::Expr},
    testing::both,
};

use super::*;
use crate::{
    LOCAL_SERVER, Outcome,
    areas::{
        audit::{empty_bin, is_newest},
        deploys::set_stopped,
        projects::CreateProject,
        servers::{AddServer, DeleteServer, OFFLINE, ONLINE},
        services::CreateService,
        swarm,
        volumes::{CreateVolume, DeleteVolume},
    },
    preview, run,
    testing::Team,
};

struct Shop {
    cx: Cx,
    team: Team,
    app: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = CreateProject::new(&team.id, "Shop");
        let project = done(run(&cx, &team.owner, project).await).id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let new = |name: &str| CreateService::new(&environment, ServiceKind::App, name);
        let app = done(run(&cx, &team.owner, new("Web")).await).id;
        done(run(&cx, &team.owner, new("Mail")).await);
        Self { cx, team, app }
    }

    async fn server(&self, id: &str, team_id: Option<&str>, status: &str) {
        let tx = self.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set(id.into()),
            team_id: Set(team_id.map(str::to_owned)),
            name: Set(format!("Server {id}")),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("192.0.2.7".into())),
            status: Set(status.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    fn to(&self, server: &str) -> MoveService {
        MoveService::new(&self.app, server)
    }

    async fn refused(&self, server: &str) -> String {
        let result = run(&self.cx, &self.team.owner, self.to(server)).await;
        result.map(|_| ()).expect_err(server).public_message()
    }

    async fn jobs(&self) -> Vec<jobs::Model> {
        let mine = jobs::Column::GroupKey.eq(switch_group(&self.app));
        jobs::Entity::find().filter(mine).all(self.cx.db.read()).await.unwrap()
    }
}

fn done(result: Result<Outcome<Ref>>) -> Ref {
    match result.unwrap() {
        Outcome::Done { value, .. } => value,
        _ => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn it_only_asks_engine_to_move() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.server("two", None, ONLINE).await;

        let tx = shop.cx.db.begin_write().await.unwrap();
        let warnings = shop.to("two").preview(&tx).await.unwrap().warnings.join("\n");
        drop(tx);
        for text in ["Server two (192.0.2.7)", "24 more hours", "any more: Mail.", "runs on both"] {
            assert!(warnings.contains(text), "{warnings}");
        }

        let denied = run(&shop.cx, &shop.team.member, shop.to("two")).await;
        assert!(matches!(denied, Err(Error::Forbidden { .. })));
        done(run(&shop.cx, &shop.team.owner, shop.to("two")).await);
        let jobs = shop.jobs().await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].payload.0["server_id"], "two");
        // The app is where it was until engine says so.
        let service = Found::find(shop.cx.db.read(), &shop.app).await.unwrap().service;
        assert_eq!(service.server_id, LOCAL_SERVER);
        assert!(shop.refused("two").await.contains("already moving"));
        let mut long = shop.to("two");
        long.old_server_hours = 169;
        assert!(run(&shop.cx, &shop.team.owner, long).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn people_see_that_a_move_runs_or_failed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.server("two", None, ONLINE).await;
        let last = async || last_move(shop.cx.db.read(), &shop.app).await.unwrap();
        assert_eq!(last().await, LastMove::default());
        done(run(&shop.cx, &shop.team.owner, shop.to("two")).await);
        let mut wanted =
            LastMove { state: Some(MoveState::Moving), server_id: Some("two".into()), error: None };
        assert_eq!(last().await, wanted);

        let set = async |state, error: Option<&str>| {
            let tx = shop.cx.db.begin_write().await.unwrap();
            jobs::Entity::update_many()
                .col_expr(jobs::Column::State, Expr::value(state))
                .col_expr(jobs::Column::Error, Expr::value(error))
                .exec(&*tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        set(JobState::Failed, Some("The disk is full.")).await;
        wanted.state = Some(MoveState::Failed);
        wanted.error = Some("The disk is full.".into());
        assert_eq!(last().await, wanted);
        // A new try takes its place.
        done(run(&shop.cx, &shop.team.owner, shop.to("two")).await);
        assert_eq!(last().await.state, Some(MoveState::Moving));
        set(JobState::Done, None).await;
        assert_eq!(last().await, LastMove::default());
    })
    .await;
}

#[tokio::test]
async fn a_stopped_app_is_not_tried_first() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.server("two", None, ONLINE).await;
        for stopped in [false, true] {
            let tx = shop.cx.db.begin_write().await.unwrap();
            set_stopped(&tx, &shop.app, stopped).await.unwrap();
            let warnings = shop.to("two").preview(&tx).await.unwrap().warnings.join("\n");
            assert_eq!(warnings.contains("It is stopped"), stopped, "{warnings}");
            assert!(warnings.contains("still come to this server"), "{warnings}");
        }
    })
    .await;
}

#[tokio::test]
async fn some_servers_and_moments_are_refused() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let other = Team::add(&shop.cx, "other").await;
        shop.server("two", None, ONLINE).await;
        shop.server("away", None, OFFLINE).await;
        shop.server("theirs", Some(&other.id), ONLINE).await;
        assert!(shop.refused(LOCAL_SERVER).await.contains("already on"));
        assert!(shop.refused("away").await.contains("cannot reach Server away"));
        let hidden = shop.refused("theirs").await;
        assert_eq!(hidden, shop.refused("nowhere").await);

        let tx = shop.cx.db.begin_write().await.unwrap();
        service_servers::Entity::insert(service_servers::ActiveModel {
            id: Set("one".into()),
            service_id: Set(shop.app.clone()),
            server_id: Set(LOCAL_SERVER.into()),
            replicas: Set(1),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(shop.refused("two").await.contains("several servers"));

        let tx = shop.cx.db.begin_write().await.unwrap();
        service_servers::Entity::delete_many().exec(&*tx).await.unwrap();
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set("dep_1".into()),
            service_id: Set(shop.app.clone()),
            number: Set(1),
            state: Set(DeployState::Queued),
            url_id: Set("abcdefghij".into()),
            trigger: Set(DeployTrigger::Manual),
            settings: Set(Json(json!({}))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(shop.refused("two").await.contains("running deploy"));
        assert!(shop.jobs().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_server_that_still_serves_an_app_cannot_be_deleted() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.server("two", None, ONLINE).await;
        let left = |until_ms| Left {
            server_id: "two".into(),
            deploy_id: "dep_1".into(),
            until_ms,
            earlier: Vec::new(),
            data: false,
        };
        let save = async |all: &[Left]| {
            let tx = shop.cx.db.begin_write().await.unwrap();
            save_left(&tx, &shop.app, all).await.unwrap();
            tx.commit().await.unwrap();
        };
        // Also when its time is over, because something may still be there.
        save(&[left(0)]).await;
        let delete = || run(&shop.cx, &shop.team.owner, DeleteServer { id: "two".into() });
        let error = delete().await.map(|_| ()).unwrap_err().public_message();
        assert!(error.contains("moved away"), "{error}");
        save(&[]).await;
        // It has no key in this test, which is only asked for after that.
        let error = delete().await.map(|_| ()).unwrap_err();
        assert!(matches!(error, Error::Internal(_)), "{error:?}");
    })
    .await;
}

#[tokio::test]
async fn what_keeps_data_stops_and_leaves_a_copy() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.server("two", None, ONLINE).await;
        let change = async |kind: ServiceKind, settings: serde_json::Value| {
            let tx = shop.cx.db.begin_write().await.unwrap();
            let row = services::ActiveModel {
                id: Set(shop.app.clone()),
                kind: Set(kind),
                settings: Set(Json(settings)),
                ..Default::default()
            };
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        change(ServiceKind::Database, json!({})).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let warnings = shop.to("two").preview(&tx).await.unwrap().warnings.join("\n");
        drop(tx);
        for text in ["It stops while", "keeps a copy", "for 24 hours", "public port"] {
            assert!(warnings.contains(text), "{warnings}");
        }

        // Who may only change apps cannot move a database.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let everything = shop.team.member.id.clone();
        roles::Entity::insert(roles::ActiveModel {
            id: Set("role_apps".into()),
            team_id: Set(Some(shop.team.id.clone())),
            name: Set("Apps".into()),
            permissions: Set(Json(json!(["services.*"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, Expr::value("role_apps"))
            .filter(members::Column::UserId.eq(everything))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let member = &shop.team.member;
        let refused = run(&shop.cx, member, shop.to("two")).await;
        assert!(matches!(refused, Err(Error::Forbidden { .. })));
        change(ServiceKind::App, json!({})).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let needs = shop.to("two").needs(&tx).await.unwrap();
        drop(tx);
        assert!(needs.is_empty(), "{needs:?}");

        // An app with a volume too, also if the volume is in the bin.
        change(ServiceKind::App, json!({})).await;
        let owner = &shop.team.owner;
        let volume = CreateVolume::new(&shop.app, "Uploads", "/srv/uploads");
        let id = done(run(&shop.cx, owner, volume).await).id;
        let bin = DeleteVolume { service_id: shop.app.clone(), id };
        run(&shop.cx, owner, bin).await.unwrap();
        let tx = shop.cx.db.begin_write().await.unwrap();
        let warnings = shop.to("two").preview(&tx).await.unwrap().warnings.join("\n");
        drop(tx);
        assert!(warnings.contains("It stops while"), "{warnings}");
        assert!(!warnings.contains("runs on both"), "{warnings}");

        change(ServiceKind::Compose, json!({ "server_folders": ["/mnt/films"] })).await;
        assert!(shop.refused("two").await.contains("folders of its server"));

        // Switched on, and then switched off but not deployed since.
        change(ServiceKind::Compose, json!({ "swarm": true })).await;
        assert!(shop.refused("two").await.contains("Docker Swarm"));
        change(ServiceKind::Compose, json!({ "swarm": false })).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        swarm::place(&tx, &shop.app, &swarm::Placed::default()).await.unwrap();
        tx.commit().await.unwrap();
        assert!(shop.refused("two").await.contains("Docker Swarm"));
        let tx = shop.cx.db.begin_write().await.unwrap();
        swarm::forget(&tx, &shop.app).await.unwrap();
        tx.commit().await.unwrap();

        // Its copies from before the update are only on the old server.
        let update = json!({ "deploy_id": "", "version": "", "volumes": [], "copied": true });
        change(ServiceKind::Template, json!({ "update": update })).await;
        assert!(shop.refused("two").await.contains("last update"));

        // A backup that runs, for example.
        change(ServiceKind::Database, json!({})).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({}),
            server_id: LOCAL_SERVER.into(),
            group_key: Some(shop.app.clone()),
            run_at_ms: 0,
        };
        queue::enqueue(&tx, job).await.unwrap();
        tx.commit().await.unwrap();
        assert!(shop.refused("two").await.contains("last change"));
    })
    .await;
}

#[tokio::test]
async fn an_older_copy_of_the_database_is_not_trusted() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let hours = |hours: u64| shop.team.clock.advance(Duration::from_secs(hours * 60 * 60));
        let look = async || empty_bin(&shop.cx).await.unwrap();
        let newest = async || is_newest(&shop.cx).await.unwrap();
        assert!(!newest().await, "nothing is known yet");
        look().await;
        assert!(newest().await, "a new install");
        hours(1);
        look().await;
        assert!(newest().await);
        hours(3);
        assert!(!newest().await);
        for hour in 0..24 {
            look().await;
            assert!(!newest().await, "{hour}");
            hours(1);
        }
        look().await;
        assert!(newest().await);
    })
    .await;
}

#[tokio::test]
async fn data_that_two_services_use_stays_together() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.server("two", None, ONLINE).await;
        let folder = async |service_id: &str, of: &str| {
            let tx = shop.cx.db.begin_write().await.unwrap();
            volumes::Entity::delete_many().exec(&*tx).await.unwrap();
            volumes::Entity::insert(volumes::ActiveModel {
                id: Set("vol_1".into()),
                service_id: Set(service_id.into()),
                name: Set("Orders".into()),
                mount_path: Set("/orders".into()),
                kind: Set(VolumeKind::Database),
                marker_id: Set(Some(of.into())),
                deleted_at: Set(None),
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        };
        folder(&shop.app, "svc_database").await;
        assert!(shop.refused("two").await.contains("folder of a database"));
        let all = services::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let mail = all.iter().find(|one| one.name == "Mail").unwrap();
        folder(&mail.id, &shop.app).await;
        assert!(shop.refused("two").await.contains("Other apps have"));
    })
    .await;
}

#[tokio::test]
async fn a_server_that_is_gone_can_be_deleted_although_apps_moved_away_from_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let add = AddServer::new(None, "Old", "a.com", 22, "root", None).unwrap();
        let Outcome::Done { value: old, .. } =
            run(&shop.cx, &shop.team.owner, add).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        let set_status = async |status: &str| {
            let tx = shop.cx.db.begin_write().await.unwrap();
            let mut server =
                servers::ActiveModel { id: Set(old.id.clone()), ..Default::default() };
            server.status = Set(status.into());
            server.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        let (here, elsewhere) = (
            Left { server_id: old.id.clone(), until_ms: i64::MAX, ..Left::default() },
            Left { server_id: "srv_other".into(), until_ms: i64::MAX, ..Left::default() },
        );
        let tx = shop.cx.db.begin_write().await.unwrap();
        save_left(&tx, &shop.app, &[here.clone(), elsewhere.clone()]).await.unwrap();
        tx.commit().await.unwrap();
        let delete = || DeleteServer { id: old.id.clone() };

        set_status(ONLINE).await;
        let error = run(&shop.cx, &shop.team.owner, delete()).await.map(|_| ()).unwrap_err();
        assert!(error.public_message().contains("moved away"), "{error}");

        set_status(OFFLINE).await;
        let change = preview(&shop.cx, &shop.team.owner, delete()).await.unwrap();
        assert!(change.warnings.iter().any(|one| one.contains("moved away")), "{change:?}");
        run(&shop.cx, &shop.team.owner, delete()).await.unwrap();
        // `engine` forgets it at its next look, together with the versions that were only there.
        let all = left(shop.cx.db.read(), &shop.app).await.unwrap();
        assert_eq!(all, [Left { until_ms: 0, ..here }, elsewhere]);
    })
    .await;
}
