//! Sources that need a connection.

use podnest_db::{
    entities::{connections, environments, jobs, members},
    kinds::{ConnectionKind, SourceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
};

use super::*;
use crate::{
    Actor, Outcome, ROLE_ADMIN,
    areas::{domains::CreateDomain, projects::CreateProject},
    run,
    testing::Team,
};

struct Shop {
    cx: Cx,
    team: Team,
    project: String,
    environment: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = done(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        for (id, kind, provider) in [
            ("con_github", ConnectionKind::Git, "github"),
            ("con_gitlab", ConnectionKind::Git, "gitlab"),
            ("con_hub", ConnectionKind::Registry, "registry"),
            ("con_dns", ConnectionKind::Dns, "cloudflare"),
        ] {
            let tx = cx.db.begin_write().await.unwrap();
            connections::Entity::insert(connections::ActiveModel {
                id: Set(id.into()),
                team_id: Set(team.id.clone()),
                kind: Set(kind),
                provider: Set(provider.into()),
                name: Set(id.into()),
                settings_sealed: Set("x".to_owned().into()),
                status: Set("ok".into()),
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        Self { cx, team, project, environment }
    }

    async fn admin_works_on_one_project(&self) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = members::Entity::find()
            .filter(members::Column::RoleId.eq(ROLE_ADMIN))
            .one(&*tx)
            .await
            .unwrap();
        let mut row = row.unwrap().into_active_model();
        row.project_id = Set(Some(self.project.clone()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    fn app(&self, source: SourceSpec) -> CreateService {
        let mut new = CreateService::new(&self.environment, ServiceKind::App, "Web");
        new.source = Some(source);
        new
    }
}

async fn done<A: Action>(cx: &Cx, actor: &Actor, action: A) -> A::Output {
    match run(cx, actor, action).await.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn source(kind: SourceKind, connection: &str, repo: &str) -> SourceSpec {
    SourceSpec {
        connection_id: Some(connection.into()),
        repo: Some(repo.into()),
        ..SourceSpec::of(kind)
    }
}

#[tokio::test]
async fn a_connection_must_fit_the_source() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for good in [
            source(SourceKind::Github, "con_github", "acme/shop"),
            source(SourceKind::Git, "con_gitlab", "acme/team/shop"),
            // Azure DevOps has names with spaces.
            source(SourceKind::Git, "con_gitlab", "My Project/My Shop"),
            source(SourceKind::Image, "con_hub", "acme/shop:1"),
        ] {
            done(&shop.cx, &shop.team.owner, shop.app(good)).await;
        }
        for (bad, field) in [
            (source(SourceKind::Github, "con_gitlab", "acme/shop"), "connection_id"),
            (source(SourceKind::Git, "con_github", "acme/shop"), "connection_id"),
            (source(SourceKind::Git, "con_hub", "acme/shop"), "connection_id"),
            (source(SourceKind::Git, "con_dns", "acme/shop"), "connection_id"),
            (source(SourceKind::Upload, "con_gitlab", "acme/shop"), "connection_id"),
            (source(SourceKind::Git, "con_gitlab", "https://git.example/shop.git"), "repo"),
            (source(SourceKind::Git, "con_gitlab", "--upload-pack=x"), "repo"),
            (source(SourceKind::Git, "con_gitlab", ""), "repo"),
        ] {
            let error = run(&shop.cx, &shop.team.owner, shop.app(bad.clone())).await.err().unwrap();
            assert!(matches!(&error, Error::Invalid { field: f, .. } if f == field), "{bad:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn somebody_with_one_project_cannot_read_code_through_the_teams_connection() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let private = || source(SourceKind::Github, "con_github", "acme/shop");
        let id = done(&shop.cx, &shop.team.owner, shop.app(private())).await.id;

        shop.admin_works_on_one_project().await;
        let admin = &shop.team.admin;
        let error = run(&shop.cx, admin, shop.app(private())).await.err().unwrap();
        assert_eq!(error.code(), "forbidden");
        let mut other = ChangeService::new(&id);
        other.source = Some(source(SourceKind::Github, "con_github", "acme/payroll"));
        assert_eq!(run(&shop.cx, admin, other).await.err().unwrap().code(), "forbidden");

        // What an owner chose may stay while something else changes.
        let mut branch = ChangeService::new(&id);
        branch.source = Some(SourceSpec { branch: Some("next".into()), ..private() });
        done(&shop.cx, admin, branch).await;
        let mut open = ChangeService::new(&id);
        let everyone = SourceSpec { connection_id: None, ..private() };
        open.source = Some(everyone);
        done(&shop.cx, admin, open).await;
    })
    .await;
}

/// The setting with these images.
fn bases(images: &[(&str, &str)]) -> (String, Value) {
    let one = |(image, id): &(&str, &str)| json!({ "image": image, "connection_id": id });
    ("base_images".into(), images.iter().map(one).collect())
}

#[tokio::test]
async fn private_base_images_need_a_registry_of_the_team() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let app = |images: &[(&str, &str)]| {
            let mut new = CreateService::new(&shop.environment, ServiceKind::App, "Web");
            new.settings = [bases(images)].into();
            new
        };
        let good = [("ghcr.io/acme/base", "con_hub"), ("127.0.0.1:5000/a/b", "con_hub")];
        done(&shop.cx, &shop.team.owner, app(&good)).await;
        for bad in [
            &[("ghcr.io/acme/base:1", "con_hub")][..],
            &[("ghcr.io/acme/base@sha256:00", "con_hub")],
            &[("ghcr.io/acme/*", "con_hub")],
            // The login and BuildKit's rules use small letters.
            &[("GHCR.io/acme/base", "con_hub")],
            &[("ghcr.io/", "con_hub")],
            &[("", "con_hub")],
            &[("ghcr.io/acme/base", "con_dns")],
            &[("ghcr.io/acme/base", "con_nobody")],
            // One registry gets one login.
            &[("ghcr.io/acme/a", "con_hub"), ("ghcr.io/acme/b", "con_other")],
        ] {
            assert!(run(&shop.cx, &shop.team.owner, app(bad)).await.is_err(), "{bad:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_new_base_image_needs_the_right_to_use_its_connection() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut new = CreateService::new(&shop.environment, ServiceKind::App, "Web");
        new.settings = [bases(&[("ghcr.io/acme/a", "con_hub")])].into();
        shop.admin_works_on_one_project().await;
        let admin = &shop.team.admin;
        let refused = run(&shop.cx, admin, new).await.err().unwrap();
        assert_eq!(refused.code(), "forbidden");

        let mut new = CreateService::new(&shop.environment, ServiceKind::App, "Web");
        new.settings = [bases(&[("ghcr.io/acme/a", "con_hub")])].into();
        let id = done(&shop.cx, &shop.team.owner, new).await.id;
        let change = |images: &[(&str, &str)]| {
            let mut change = ChangeService::new(&id);
            change.settings = [bases(images), ("memory_mb".into(), json!(300))].into();
            change
        };
        let more = change(&[("ghcr.io/acme/a", "con_hub"), ("ghcr.io/acme/b", "con_hub")]);
        assert_eq!(run(&shop.cx, admin, more).await.err().unwrap().code(), "forbidden");
        // What an owner chose may stay, and anyone who changes the app may take it away.
        done(&shop.cx, admin, change(&[("ghcr.io/acme/a", "con_hub")])).await;
        done(&shop.cx, admin, change(&[])).await;
    })
    .await;
}

fn reach(id: &str, value: &str) -> ChangeService {
    let mut change = ChangeService::new(id);
    change.settings = [("reach".into(), json!(value))].into();
    change
}

async fn routes_wait(shop: &Shop) -> usize {
    let jobs = jobs::Entity::find().all(shop.cx.db.read()).await.unwrap();
    jobs.iter().filter(|job| job.payload.0["handler"] == gate::APPLY).count()
}

#[tokio::test]
async fn who_can_open_an_app_is_a_choice_that_counts_at_once() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let id = done(&shop.cx, owner, shop.app(SourceSpec::of(SourceKind::Upload))).await.id;
        let now = async || {
            let row = services::Entity::find_by_id(&id).one(shop.cx.db.read()).await.unwrap();
            Reach::of(&row.unwrap())
        };
        assert_eq!(now().await, Reach::Public);

        let tx = shop.cx.db.begin_write().await.unwrap();
        let warnings = reach(&id, "private").preview(&tx).await.unwrap().warnings;
        assert!(warnings[0].contains("stop answering at once"), "{warnings:?}");
        assert_eq!(reach(&id, "public").preview(&tx).await.unwrap().warnings, [""; 0]);
        assert!(reach(&id, "friends").preview(&tx).await.is_err());
        let mut site = reach(&id, "nobody");
        site.settings.insert("build".into(), json!({ "method": "static", "dir": "public" }));
        assert!(site.preview(&tx).await.is_err(), "a website has visitors");
        drop(tx);

        let private = run(&shop.cx, owner, reach(&id, "private")).await.unwrap();
        assert_eq!(now().await, Reach::Private);
        assert_eq!(routes_wait(&shop).await, 1);
        let mut memory = ChangeService::new(&id);
        memory.settings = [("memory_mb".into(), json!(300))].into();
        done(&shop.cx, owner, memory).await;
        assert_eq!(routes_wait(&shop).await, 1, "nothing changed for visitors");

        // No new way in while it is closed.
        let domain = || CreateDomain::new(&id, "shop.example.com");
        let error = run(&shop.cx, owner, domain()).await.err().unwrap();
        assert!(error.public_message().contains("no address"), "{error:?}");

        let Outcome::Done { audit_event_id: undo, .. } = private else { panic!("no undo") };
        crate::undo(&shop.cx, owner, &undo).await.unwrap();
        assert_eq!(now().await, Reach::Public);
        assert_eq!(routes_wait(&shop).await, 2);
        done(&shop.cx, owner, domain()).await;
    })
    .await;
}

#[test]
fn a_choice_that_nobody_can_read_keeps_visitors_out() {
    assert_eq!(Reach::read(&json!({})), Reach::Public);
    assert_eq!(Reach::read(&json!({ "reach": "nobody" })), Reach::Nobody);
    assert_ne!(Reach::read(&json!({ "reach": "from a newer version" })), Reach::Public);
}
