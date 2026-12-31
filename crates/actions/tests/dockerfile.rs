//! Apps from a Dockerfile that a person pastes.

use podnest_actions::{
    Action, Actor, ActorKind, Cx, Outcome,
    areas::{
        copies::DuplicateService,
        deploys::CreateDeploy,
        pending_changes,
        projects::CreateProject,
        services::{
            AppSettings, ChangeService, CreateService, Found, ShowDockerfile, SourceSpec,
            open_dockerfile,
        },
    },
    run,
    testing::Team,
    undo,
};
use podnest_db::{
    Db,
    entities::*,
    kinds::{ServiceKind, SourceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use serde_json::{Value, json};

const ONE: &str = "FROM alpine\nENV KEY=hunter2\nCMD [\"one\"]\n";
const TWO: &str = "FROM alpine\nENV KEY=swordfish\nCMD [\"two\"]\n";

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let new = CreateProject::new(&team.id, "Shop");
        let project = done(run(&cx, &team.owner, new).await.unwrap()).0.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read());
        let environment = environment.await.unwrap().unwrap().id;
        Self { cx, team, environment }
    }

    async fn go<A: Action>(&self, action: A) -> (A::Output, String) {
        done(run(&self.cx, &self.team.owner, action).await.unwrap())
    }

    async fn refused<A: Action>(&self, action: A) -> String {
        let outcome = run(&self.cx, &self.team.owner, action).await;
        outcome.err().expect("it must be refused").public_message()
    }

    fn pasted(&self, text: &str) -> CreateService {
        let mut new = CreateService::new(&self.environment, ServiceKind::App, "Web");
        new.dockerfile = Some(text.into());
        new
    }

    async fn settings(&self, id: &str) -> Value {
        let row = services::Entity::find_by_id(id).one(self.cx.db.read()).await;
        row.unwrap().unwrap().settings.0
    }

    async fn text(&self, id: &str) -> Option<String> {
        let text = open_dockerfile(&self.cx, id, &self.settings(id).await).unwrap();
        text.map(|text| text.expose().to_owned())
    }

    async fn source(&self, id: &str) -> SourceKind {
        SourceSpec::find(self.cx.db.read(), id).await.unwrap().unwrap().kind
    }

    async fn show(&self, id: &str, deploy_id: Option<&str>) -> String {
        let deploy_id = deploy_id.map(Into::into);
        self.go(ShowDockerfile { id: id.into(), deploy_id }).await.0.dockerfile
    }
}

fn done<T>(outcome: Outcome<T>) -> (T, String) {
    match outcome {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn paste(id: &str, text: &str) -> ChangeService {
    let mut change = ChangeService::new(id);
    change.dockerfile = Some(text.into());
    change
}

#[tokio::test]
async fn a_text_is_pasted_changed_and_taken_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.go(shop.pasted(ONE)).await.0.id;
        assert_eq!(shop.source(&id).await, SourceKind::Inline);
        assert_eq!(shop.text(&id).await.as_deref(), Some(ONE));
        let first = shop.go(CreateDeploy::new(&id, None)).await.0.id;

        let (_, event) = shop.go(paste(&id, TWO)).await;
        assert_eq!(shop.show(&id, None).await, TWO);
        // Each version keeps the text it was made with.
        assert_eq!(shop.show(&id, Some(&first)).await, ONE);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(shop.text(&id).await.as_deref(), Some(ONE));

        // Neither the database nor the history holds the text itself.
        let (events, rows) = (
            audit_events::Entity::find().all(shop.cx.db.read()).await.unwrap(),
            deploys::Entity::find().all(shop.cx.db.read()).await.unwrap(),
        );
        let all = format!("{events:?}{rows:?}{}", shop.settings(&id).await);
        assert!(!all.contains("hunter2") && !all.contains("swordfish"), "{all}");
        // Nor does what the API shows, not even sealed.
        let settings = AppSettings::read(&shop.settings(&id).await).unwrap().shown();
        assert!(settings.get("dockerfile").is_none(), "{settings}");
    })
    .await;
}

#[tokio::test]
async fn a_new_text_waits_for_a_deploy_and_is_not_shown() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.go(shop.pasted(ONE)).await.0.id;
        let live = shop.go(CreateDeploy::new(&id, None)).await.0.id;
        let tx = shop.cx.db.begin_write().await.unwrap();
        services::Entity::update(services::ActiveModel {
            id: Set(id.clone()),
            live_deploy_id: Set(Some(live)),
            ..Default::default()
        })
        .exec(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        shop.go(paste(&id, TWO)).await;

        let app = Found::find_active(shop.cx.db.read(), &id).await.unwrap();
        let found = pending_changes::find(&shop.cx, shop.cx.db.read(), &app).await.unwrap();
        let [change] = &found.changes[..] else { panic!("{found:?}") };
        assert_eq!((change.name.as_str(), change.secret), ("dockerfile", true));
        assert_eq!((&change.before, &change.after), (&None, &None));
    })
    .await;
}

#[tokio::test]
async fn an_app_moves_between_a_text_and_git() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut new = CreateService::new(&shop.environment, ServiceKind::App, "Web");
        let git = SourceSpec {
            repo: Some("https://git.example/shop.git".into()),
            ..SourceSpec::of(SourceKind::Git)
        };
        new.source = Some(git.clone());
        let id = shop.go(new).await.0.id;

        let (_, event) = shop.go(paste(&id, ONE)).await;
        assert_eq!(shop.source(&id).await, SourceKind::Inline);
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!((shop.source(&id).await, shop.text(&id).await), (SourceKind::Git, None));

        shop.go(paste(&id, ONE)).await;
        // To name the same source again takes nothing away.
        let mut same = ChangeService::new(&id);
        same.source = Some(SourceSpec::of(SourceKind::Inline));
        shop.go(same).await;
        assert_eq!(shop.text(&id).await.as_deref(), Some(ONE));

        let mut back = ChangeService::new(&id);
        back.source = Some(git);
        let (_, event) = shop.go(back).await;
        assert_eq!((shop.source(&id).await, shop.text(&id).await), (SourceKind::Git, None));
        undo(&shop.cx, &shop.team.owner, &event).await.unwrap();
        assert_eq!(shop.source(&id).await, SourceKind::Inline);
        assert_eq!(shop.text(&id).await.as_deref(), Some(ONE));
    })
    .await;
}

#[tokio::test]
async fn what_cannot_work_is_refused_at_once() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let why = shop.refused(shop.pasted("FROM alpine\nCOPY app /app\n")).await;
        assert!(why.contains("Line 2") && why.contains("\"app\""), "{why}");
        shop.refused(shop.pasted(" \n")).await;

        let mut both_ways = shop.pasted(ONE);
        both_ways.source = Some(SourceSpec::of(SourceKind::Upload));
        shop.refused(both_ways).await;
        for (name, value) in [
            ("build", json!({ "method": "railpack" })),
            ("build", json!({ "method": "dockerfile", "path": "web/Dockerfile" })),
            ("build_command", json!("npm run build")),
            ("build_on", json!("github")),
            // Only Podnest itself writes it.
            ("dockerfile", json!("x")),
        ] {
            let mut new = shop.pasted(ONE);
            new.settings.insert(name.into(), value.clone());
            shop.refused(new).await;
        }

        let id = shop.go(shop.pasted(ONE)).await.0.id;
        shop.refused(paste(&id, "COPY a b")).await;
        let mut change = ChangeService::new(&id);
        change.settings.insert("build".into(), json!({ "method": "railpack" }));
        shop.refused(change).await;
        let mut change = ChangeService::new(&id);
        change.settings.insert("dockerfile".into(), json!("x"));
        shop.refused(change).await;
        let commit = CreateDeploy::new(&id, Some("1".repeat(40)));
        shop.refused(commit).await;

        // Such as one from an export, which does not hold the text.
        let mut empty = CreateService::new(&shop.environment, ServiceKind::App, "Empty");
        empty.source = Some(SourceSpec::of(SourceKind::Inline));
        let empty = shop.go(empty).await.0.id;
        let why = shop.refused(CreateDeploy::new(&empty, None)).await;
        assert!(why.contains("Dockerfile"), "{why}");
    })
    .await;
}

#[tokio::test]
async fn a_copy_has_the_text_too() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.go(shop.pasted(ONE)).await.0.id;
        let copy = shop.go(DuplicateService::new(&id, "Copy")).await.0.id;
        assert_eq!(shop.source(&copy).await, SourceKind::Inline);
        // Sealed again, because the text of one app cannot be opened for another.
        assert_eq!(shop.show(&copy, None).await, ONE);
    })
    .await;
}

#[tokio::test]
async fn only_who_may_change_the_app_reads_the_text() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.go(shop.pasted(ONE)).await.0.id;
        let other = shop.go(shop.pasted(TWO)).await.0.id;
        let theirs = shop.go(CreateDeploy::new(&other, None)).await.0.id;
        let show = || ShowDockerfile { id: id.clone(), deploy_id: None };
        assert!(run(&shop.cx, &shop.team.member, show()).await.is_err());
        // The deploy of another app is no way around it.
        let mixed = ShowDockerfile { id: id.clone(), deploy_id: Some(theirs) };
        shop.refused(mixed).await;

        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        for waits in [
            matches!(run(&shop.cx, &ai, show()).await.unwrap(), Outcome::Waiting { .. }),
            matches!(run(&shop.cx, &ai, paste(&id, TWO)).await.unwrap(), Outcome::Waiting { .. }),
        ] {
            assert!(waits);
        }
        assert_eq!(shop.text(&id).await.as_deref(), Some(ONE));
    })
    .await;
}
