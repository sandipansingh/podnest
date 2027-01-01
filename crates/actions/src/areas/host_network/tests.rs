use podnest_db::{
    Db,
    entities::{deploys, environments, services},
    kinds::{DeployState, DeployTrigger, SourceKind},
    sea_orm::{ActiveModelTrait, IntoActiveModel, sea_query::Expr},
    testing::both,
};

use super::*;
use crate::{
    Outcome,
    areas::{
        copies::ChangeEnvironment,
        deploys::UploadDeploy,
        environments::CreateEnvironment,
        ports::{SetPorts, WantedPort},
        projects::CreateProject,
        services::{ChangeService, CreateService},
        volumes::CreateVolume,
    },
    run,
    testing::Team,
    undo,
};

struct Home {
    cx: Cx,
    team: Team,
    app: String,
}

fn done(result: Result<Outcome<Ref>>) -> (String, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id, .. } => (value.id, audit_event_id),
        _ => panic!("it waits for approval"),
    }
}

/// An app that fits: nobody opens it through Podnest, and its versions never run together.
async fn app(cx: &Cx, team: &Team) -> String {
    let project = CreateProject::new(&team.id, "Home");
    let project = done(run(cx, &team.owner, project).await).0;
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project))
        .one(cx.db.read())
        .await
        .unwrap()
        .unwrap();
    let app = CreateService::new(&environment.id, ServiceKind::App, "Assistant");
    let app = done(run(cx, &team.owner, app).await).0;
    set(cx, team, &app, json!({ "reach": "nobody", "stop_first": true })).await.unwrap();
    app
}

async fn set(cx: &Cx, team: &Team, app: &str, settings: Value) -> Result<()> {
    let mut change = ChangeService::new(app);
    change.settings = serde_json::from_value(settings).unwrap();
    run(cx, &team.owner, change).await.map(drop)
}

impl Home {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let app = app(&cx, &team).await;
        Self { cx, team, app }
    }

    fn switch(&self, on: bool) -> ChangeHostNetwork {
        ChangeHostNetwork { service_id: self.app.clone(), on }
    }

    async fn go<A: Action<Output = Ref>>(&self, action: A) -> (String, String) {
        done(run(&self.cx, &self.team.owner, action).await)
    }

    async fn refused<A: Action>(&self, action: A) -> String {
        match run(&self.cx, &self.team.owner, action).await {
            Err(error) => error.public_message(),
            Ok(_) => panic!("{} was taken", A::NAME),
        }
    }

    async fn needs_more<A: Action>(&self, action: A) {
        match run(&self.cx, &self.team.admin, action).await.map(drop) {
            Err(Error::Forbidden { permission }) => assert_eq!(permission, PERMISSION),
            other => panic!("{}: {other:?}", A::NAME),
        }
    }

    async fn has(&self, deploy: &str) -> bool {
        has_version(self.cx.db.read(), &self.app, deploy).await.unwrap()
    }
}

#[tokio::test]
async fn only_somebody_with_the_permission_switches_it_on() {
    both(|db| async move {
        let home = Home::new(db).await;
        let db = home.cx.db.read();
        home.needs_more(home.switch(true)).await;
        assert!(!is_on(db, &home.app).await.unwrap());

        home.go(home.switch(true)).await;
        assert!(is_on(db, &home.app).await.unwrap());
        // From now on, whoever brings other code needs it too.
        let mut command = ChangeService::new(&home.app);
        command.settings = [("start_command".to_owned(), json!("sh"))].into();
        home.needs_more(command).await;
        home.needs_more(CreateVolume::new(&home.app, "Code", "/app")).await;
        home.needs_more(UploadDeploy::new(&home.app)).await;
        let found = Found::find_active(db, &home.app).await.unwrap();
        let inside = crate::areas::compose::needs_inside(db, &found.service).await.unwrap();
        assert_eq!(inside[0].0, PERMISSION);

        // Everybody who may change the app may take it away, but not give it back.
        let off = done(run(&home.cx, &home.team.admin, home.switch(false)).await).1;
        assert!(!is_on(db, &home.app).await.unwrap());
        // A container can still be there, so nothing gets easier before `engine` has looked.
        home.needs_more(UploadDeploy::new(&home.app)).await;
        assert!(!crate::areas::compose::needs_inside(db, &found.service).await.unwrap().is_empty());
        assert_eq!(all_leaving(db).await.unwrap(), [&*home.app]);
        let back = undo(&home.cx, &home.team.admin, &off).await.map(drop);
        assert!(matches!(back, Err(Error::Forbidden { .. })), "{back:?}");
        undo(&home.cx, &home.team.owner, &off).await.unwrap();
        assert!(is_on(db, &home.app).await.unwrap());
        let look = async || {
            let tx = home.cx.db.begin_write().await.unwrap();
            left(&tx, &home.app).await.unwrap();
            tx.commit().await.unwrap();
        };
        look().await;
        assert!(is_on(db, &home.app).await.unwrap(), "it was on again");
        home.go(home.switch(false)).await;
        look().await;
        assert!(!may_be_there(db, &home.app).await.unwrap());
        let upload = run(&home.cx, &home.team.admin, UploadDeploy::new(&home.app)).await;
        assert!(!matches!(upload.map(drop), Err(Error::Forbidden { .. })));
    })
    .await;
}

#[tokio::test]
async fn it_does_not_move_to_other_people_without_the_permission() {
    both(|db| async move {
        let home = Home::new(db).await;
        let found = Found::find_active(home.cx.db.read(), &home.app).await.unwrap();
        let staging = CreateEnvironment::new(&found.place.project.id, "Staging");
        let staging = home.go(staging).await.0;
        home.go(home.switch(true)).await;
        home.needs_more(ChangeEnvironment {
            service_id: home.app.clone(),
            environment_id: staging,
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn the_warning_names_the_code_that_was_saved_before() {
    both(|db| async move {
        let home = Home::new(db).await;
        let tx = home.cx.db.begin_write().await.unwrap();
        let mut source = SourceSpec::of(SourceKind::Image);
        source.repo = Some("someone/home".into());
        source.save(&tx, &new_id("src"), &home.app).await.unwrap();
        let change = home.switch(true).preview(&tx).await.unwrap();
        assert!(change.warnings[0].contains("someone/home"), "{:?}", change.warnings);
    })
    .await;
}

#[tokio::test]
async fn another_team_never_gets_it() {
    both(|db| async move {
        let (cx, _first) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "Other").await;
        let app = app(&cx, &other).await;
        let on = ChangeHostNetwork { service_id: app.clone(), on: true };
        let refused = run(&cx, &other.owner, on).await.map(drop).unwrap_err();
        // They do not even learn that the first team has servers.
        assert!(matches!(refused, Error::NotFound { what } if what == "server"));
        assert!(!is_on(db.read(), &app).await.unwrap());
        // `engine` asks again, whatever the database says.
        let found = Found::find_active(db.read(), &app).await.unwrap();
        let refused = check_app(db.read(), &found).await.unwrap_err();
        assert!(refused.public_message().contains("first team"), "{refused}");
    })
    .await;
}

#[tokio::test]
async fn a_preview_never_gets_it() {
    both(|db| async move {
        let home = Home::new(db).await;
        let found = Found::find_active(home.cx.db.read(), &home.app).await.unwrap();
        let tx = home.cx.db.begin_write().await.unwrap();
        environments::Entity::update_many()
            .col_expr(environments::Column::Kind, Expr::value(EnvironmentKind::Preview))
            .filter(environments::Column::Id.eq(&found.service.environment_id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(home.refused(home.switch(true)).await.contains("preview"));
    })
    .await;
}

#[tokio::test]
async fn what_does_not_work_there_is_refused_before_and_after() {
    both(|db| async move {
        let home = Home::new(db).await;
        let (cx, team, app) = (&home.cx, &home.team, &*home.app);
        let port = || SetPorts {
            service_id: app.into(),
            ports: vec![WantedPort { container: 8123, ..Default::default() }],
        };
        let none = || SetPorts { service_id: app.into(), ports: vec![] };
        let fits = json!({
            "reach": "nobody", "stop_first": true, "copies": 1, "docker": null,
        });
        let wrong = [
            json!({ "reach": "public" }),
            json!({ "reach": "private" }),
            json!({ "stop_first": false }),
            json!({ "copies": 2 }),
            json!({ "docker": { "sysctls": { "net.core.somaxconn": "9" } } }),
            json!({ "docker": { "drop_rights": true, "keep_rights": ["NET_BIND_SERVICE"] } }),
        ];
        for settings in &wrong {
            set(cx, team, app, settings.clone()).await.unwrap();
            home.refused(home.switch(true)).await;
            set(cx, team, app, fits.clone()).await.unwrap();
        }
        home.go(port()).await;
        assert!(home.refused(home.switch(true)).await.contains("ports"));
        home.go(none()).await;

        home.go(home.switch(true)).await;
        for settings in wrong {
            assert!(set(cx, team, app, settings.clone()).await.is_err(), "{settings}");
        }
        home.refused(port()).await;
        let moved = crate::areas::moves::refuse_shared(cx.db.read(), app).await.unwrap_err();
        assert!(moved.public_message().contains("network of its server"), "{moved}");
        assert!(crate::areas::spread::is_single(cx.db.read(), app).await.unwrap());
        // Other settings can still change.
        set(cx, team, app, json!({ "memory_mb": 1024 })).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn only_versions_from_after_the_yes_get_it() {
    both(|db| async move {
        let home = Home::new(db).await;
        // The ID says when it was made.
        let (old, new) = (format!("dep_0{:025}", 1), format!("dep_7{:025}", 2));
        assert!(!home.has(&new).await);
        home.go(home.switch(true)).await;
        assert!(!home.has(&old).await);
        assert!(home.has(&new).await);
        home.go(home.switch(false)).await;
        assert!(!home.has(&new).await);
    })
    .await;
}

#[tokio::test]
async fn switching_it_off_restarts_the_app() {
    both(|db| async move {
        let home = Home::new(db).await;
        let (cx, id) = (&home.cx, format!("dep_7{:025}", 1));
        let tx = cx.db.begin_write().await.unwrap();
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set(id.clone()),
            service_id: Set(home.app.clone()),
            url_id: Set("u1".into()),
            number: Set(1),
            state: Set(DeployState::Ready),
            trigger: Set(DeployTrigger::Manual),
            settings: Set(Json(json!({}))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let app = services::Entity::find_by_id(&home.app).one(&*tx).await.unwrap().unwrap();
        let mut app = app.into_active_model();
        app.live_deploy_id = Set(Some(id));
        app.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let jobs = async || {
            use podnest_db::entities::jobs;
            let group = crate::areas::deploys::switch_group(&home.app);
            let all = jobs::Entity::find().filter(jobs::Column::GroupKey.eq(group));
            all.all(cx.db.read()).await.unwrap().len()
        };
        // The live version stays where it is until the next deploy.
        let before = jobs().await;
        home.go(home.switch(true)).await;
        assert_eq!(jobs().await, before);
        home.go(home.switch(false)).await;
        assert_eq!(jobs().await, before + 1);
    })
    .await;
}
