use podnest_db::{
    entities::{audit_events, deploys, environments, servers, services, sources},
    kinds::{DeployState, DeployTrigger, ServerKind, SourceKind},
    sea_orm::{ActiveModelTrait, IntoActiveModel},
    testing::both,
};
use serde_json::Value;

use super::*;
use crate::{
    Actor, Outcome,
    areas::{
        deploys::{Rollback, switch_group},
        projects::CreateProject,
        services::CreateService,
    },
    run,
    testing::Team,
};

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
    app: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await).0.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let mut shop = Self { cx, team, environment, app: String::new() };
        shop.app = shop.service(ServiceKind::App, "Web").await;
        shop
    }

    async fn service(&self, kind: ServiceKind, name: &str) -> String {
        let new = CreateService::new(&self.environment, ServiceKind::App, name);
        let id = done(run(&self.cx, &self.team.owner, new).await).0.id;
        if kind != ServiceKind::App {
            let mut row = self.row(&id).await.into_active_model();
            row.kind = Set(kind);
            row.settings = Set(Json(json!({})));
            self.save(row).await;
        }
        id
    }

    async fn row(&self, id: &str) -> services::Model {
        let row = services::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap();
        row.unwrap()
    }

    /// Versions 1 to `count`. Each was live after the one before, and the last one still is.
    async fn versions(&self, service: &str, count: i64) -> Vec<String> {
        let kind = self.row(service).await.kind;
        let mut ids = Vec::new();
        for number in 1..=count {
            let id = self.version(service, kind, number, DeployState::Ready).await;
            ids.push(id);
        }
        self.live(service, ids.last().unwrap()).await;
        ids
    }

    async fn version(
        &self,
        service: &str,
        kind: ServiceKind,
        number: i64,
        state: DeployState,
    ) -> String {
        let id = new_id("dep");
        let image = format!("podnest-app/{service}:{id}");
        let (image, settings) = match kind {
            ServiceKind::App => (Some(image), json!({})),
            _ => (None, json!({ "images": { "web": format!("{image}-web") } })),
        };
        let tx = self.cx.db.begin_write().await.unwrap();
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set(id.clone()),
            service_id: Set(service.to_owned()),
            number: Set(number),
            state: Set(state),
            commit_sha: Set(Some(format!("c0{number}"))),
            image: Set(image),
            url_id: Set(id.clone()),
            settings: Set(Json(settings)),
            trigger: Set(DeployTrigger::Manual),
            live_at: Set(Some(number * 1000)),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn live(&self, service: &str, deploy: &str) {
        let mut row = self.row(service).await.into_active_model();
        row.live_deploy_id = Set(Some(deploy.to_owned()));
        self.save(row).await;
    }

    async fn save(&self, row: services::ActiveModel) {
        let tx = self.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn job(&self, group: &str, payload: Value) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let job = NewJob {
            kind: JobKind::Switch,
            payload,
            server_id: LOCAL_SERVER.to_owned(),
            group_key: Some(group.to_owned()),
            run_at_ms: 0,
        };
        queue::enqueue(&tx, job).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn drop_jobs(&self) {
        let tx = self.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The numbers of the versions that may go.
    async fn spare(&self, service: &str, most: usize) -> Vec<i64> {
        let service = self.row(service).await;
        let rows = spare(self.cx.db.read(), &service, most, None).await.unwrap();
        rows.into_iter().map(|row| row.number).collect()
    }

    async fn needed(&self, service: &str, deploy: &str) -> bool {
        let service = self.row(service).await;
        let ids = [deploy.to_owned()];
        left_over(self.cx.db.read(), &service, &ids).await.unwrap().is_empty()
    }

    async fn trims(&self) -> Vec<Value> {
        let all = jobs::Entity::find().filter(jobs::Column::GroupKey.starts_with(TRIM));
        let all = all.all(self.cx.db.read()).await.unwrap();
        all.into_iter().map(|job| job.payload.0["service_id"].clone()).collect()
    }
}

fn done<T>(result: Result<Outcome<T>>) -> (T, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        _ => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn the_oldest_go_first_and_never_the_live_one_or_the_one_before() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let stack = shop.service(ServiceKind::Compose, "Stack").await;
        for id in [&shop.app, &stack] {
            let all = shop.versions(id, 6).await;
            assert_eq!(shop.spare(id, 3).await, [1, 2]);
            assert_eq!(shop.spare(id, 5).await, [0i64; 0]);
            // Even if somebody asks for less than one.
            assert_eq!(shop.spare(id, 0).await, [1, 2, 3, 4]);

            // After going back to 2, the one before is 6. It is also the newest one.
            shop.live(id, &all[1]).await;
            assert_eq!(shop.spare(id, 1).await, [1, 3, 4, 5]);
        }
    })
    .await;
}

#[tokio::test]
async fn versions_that_were_given_up_do_not_count_whatever_is_in_their_settings() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let stack = shop.service(ServiceKind::Compose, "Stack").await;
        let all = shop.versions(&stack, 5).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let row = deploys::Entity::find_by_id(&all[1]).one(&*tx).await.unwrap().unwrap();
        let mut row = row.into_active_model();
        // A path that a person chose, which looks like the field.
        row.settings = Set(Json(json!({ "path": r#"a","images":{"web":"x"}"# })));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(shop.spare(&stack, 1).await, [1, 3]);
        assert!(!shop.needed(&stack, &all[1]).await && shop.needed(&stack, &all[0]).await);
    })
    .await;
}

#[tokio::test]
async fn the_one_before_stays_when_it_is_an_old_one() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let all = shop.versions(&shop.app, 6).await;
        // Somebody went back to 2 for a while, and then on to 6 again.
        let tx = shop.cx.db.begin_write().await.unwrap();
        let mut two = deploys::Entity::find_by_id(&all[1])
            .one(&*tx)
            .await
            .unwrap()
            .unwrap()
            .into_active_model();
        two.live_at = Set(Some(9000));
        two.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(shop.spare(&shop.app, 1).await, [1, 3, 4]);
    })
    .await;
}

#[tokio::test]
async fn a_version_that_a_job_works_with_stays() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let all = shop.versions(&shop.app, 5).await;
        done(run(&shop.cx, &shop.team.owner, Rollback { deploy_id: all[0].clone() }).await);
        assert_eq!(shop.spare(&shop.app, 1).await, [2, 3]);
        shop.drop_jobs().await;
        assert_eq!(shop.spare(&shop.app, 1).await, [1, 2, 3]);
        shop.job("other", json!({ "handler": "sleep", "deploy_id": all[1] })).await;
        assert_eq!(shop.spare(&shop.app, 1).await, [1, 3]);
    })
    .await;
}

#[tokio::test]
async fn nothing_goes_while_a_service_moves_goes_back_or_updates() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let all = shop.versions(&shop.app, 5).await;
        let failed = shop.version(&shop.app, ServiceKind::App, 6, DeployState::Failed).await;
        assert!(!shop.needed(&shop.app, &failed).await);

        let moving = json!({ "handler": crate::areas::moves::HANDLER, "service_id": shop.app });
        shop.job(&switch_group(&shop.app), moving).await;
        assert_eq!(shop.spare(&shop.app, 1).await, [0i64; 0]);
        assert!(shop.needed(&shop.app, &failed).await);
        shop.drop_jobs().await;
        assert_eq!(shop.spare(&shop.app, 1).await.len(), 3);

        let template = shop.service(ServiceKind::Template, "Blog").await;
        shop.versions(&template, 4).await;
        assert_eq!(shop.spare(&template, 1).await, [1, 2]);
        let mut row = shop.row(&template).await;
        row.settings.0["update"] = json!({ "deploy_id": all[0], "version": "1", "volumes": [] });
        let settings = row.settings.clone();
        let mut change = row.into_active_model();
        change.settings = Set(settings);
        shop.save(change).await;
        assert_eq!(shop.spare(&template, 1).await, [0i64; 0]);
    })
    .await;
}

#[tokio::test]
async fn only_images_of_failed_and_given_up_versions_are_left_over() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let all = shop.versions(&shop.app, 3).await;
        for id in &all {
            assert!(shop.needed(&shop.app, id).await);
        }
        for (number, state, needed) in [
            (4, DeployState::Queued, true),
            (5, DeployState::Building, true),
            (6, DeployState::Starting, true),
            (7, DeployState::Failed, false),
            (8, DeployState::Canceled, false),
        ] {
            let id = shop.version(&shop.app, ServiceKind::App, number, state).await;
            assert_eq!(shop.needed(&shop.app, &id).await, needed, "{state:?}");
            // Tried again.
            shop.job("deploy", json!({ "deploy_id": id })).await;
            assert!(shop.needed(&shop.app, &id).await, "{state:?}");
            shop.drop_jobs().await;
        }
        let action = remove_versions(&shop.app, &all[..1]);
        done(run(&shop.cx, &Actor::system("make room"), action).await);
        assert!(!shop.needed(&shop.app, &all[0]).await && shop.needed(&shop.app, &all[1]).await);
        // The live one always is, whatever the rest says.
        shop.live(&shop.app, &all[0]).await;
        assert!(shop.needed(&shop.app, &all[0]).await);
    })
    .await;
}

fn remove_versions(service: &str, ids: &[String]) -> RemoveVersions {
    RemoveVersions {
        service_id: service.to_owned(),
        deploy_ids: ids.to_vec(),
        why: "The disk was almost full.".to_owned(),
    }
}

#[tokio::test]
async fn what_was_given_up_is_in_the_activity_list_and_cannot_go_live() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let all = shop.versions(&shop.app, 4).await;
        let (gone, event) = done(
            run(&shop.cx, &Actor::system("make room"), remove_versions(&shop.app, &all[..2])).await,
        );
        assert_eq!(gone, all[..2]);
        assert_eq!(shop.spare(&shop.app, 1).await, [0i64; 0]);
        let event = audit_events::Entity::find_by_id(event).one(shop.cx.db.read()).await.unwrap();
        let event = event.unwrap();
        assert_eq!(event.action, "versions.remove");
        assert!(format!("{event:?}").contains("almost full"), "{event:?}");

        // The live one, the one before, one of somebody else, and one that is gone already.
        let other = shop.service(ServiceKind::App, "Other").await;
        let others = shop.versions(&other, 4).await;
        for id in [&all[3], &all[2], &others[0], &all[0]] {
            let action = remove_versions(&shop.app, std::slice::from_ref(id));
            let error = run(&shop.cx, &Actor::system("make room"), action).await.err().unwrap();
            assert!(error.public_message().contains("needed again"), "{error}");
        }
    })
    .await;
}

#[tokio::test]
async fn only_a_version_from_a_commit_can_be_built_again() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let stack = shop.service(ServiceKind::Compose, "Stack").await;
        for (id, kind, again) in [
            (&shop.app, SourceKind::Git, true),
            (&shop.app, SourceKind::Upload, false),
            (&shop.app, SourceKind::Image, false),
            (&stack, SourceKind::Git, true),
        ] {
            let tx = shop.cx.db.begin_write().await.unwrap();
            let of = sources::Column::ServiceId.eq(id);
            sources::Entity::delete_many().filter(of).exec(&*tx).await.unwrap();
            sources::Entity::insert(sources::ActiveModel {
                id: Set(new_id("src")),
                service_id: Set(id.clone()),
                kind: Set(kind),
                root_dir: Set(String::new()),
                watch_paths: Set(Json(json!([]))),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            let service = shop.row(id).await;
            let version = shop.version(id, service.kind, 1, DeployState::Ready).await;
            let row = deploys::Entity::find_by_id(version).one(shop.cx.db.read()).await.unwrap();
            let mut row = row.unwrap();
            let db = shop.cx.db.read();
            assert_eq!(is_from_git(db, &service, &row).await.unwrap(), again, "{kind:?}");
            // One of its parts was downloaded.
            if service.kind == ServiceKind::Compose {
                row.settings.0["image_ids"] = json!({ "db": "sha256:1" });
                assert!(!is_from_git(db, &service, &row).await.unwrap());
            }
            row.commit_sha = None;
            assert!(!is_from_git(db, &service, &row).await.unwrap());
            let tx = shop.cx.db.begin_write().await.unwrap();
            deploys::Entity::delete_many().exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn the_work_for_one_app_waits_on_its_own_server_and_behind_its_own_team() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("far".into()),
            team_id: Set(Some(shop.team.id.clone())),
            name: Set("Far".into()),
            kind: Set(ServerKind::Ssh),
            status: Set("online".into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let other = shop.service(ServiceKind::App, "Other").await;
        for id in [&shop.app, &other] {
            let mut row = shop.row(id).await.into_active_model();
            row.server_id = Set("far".into());
            shop.save(row).await;
            let keep = KeepVersions { service_id: id.clone(), kept: Some(1) };
            done(run(&shop.cx, &shop.team.owner, keep).await);
        }
        let all = jobs::Entity::find().filter(jobs::Column::GroupKey.starts_with(TRIM));
        let all = all.all(shop.cx.db.read()).await.unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|job| job.server_id == "far"));
        assert_eq!(all[0].group_key, all[1].group_key);
    })
    .await;
}

#[tokio::test]
async fn a_person_chooses_how_many_stay_and_can_undo_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (cx, owner) = (&shop.cx, &shop.team.owner);
        let db = cx.db.read();
        let now = async || kept(db, &shop.app, ServiceKind::App).await.unwrap();
        assert_eq!(rules(db).await.unwrap(), Rules { kept: 10, automatic: true, percent: 85 });
        assert_eq!(now().await, 10);

        let three = Rules { kept: 3, ..Default::default() };
        let (_, event) = done(run(cx, owner, SetRules { rules: three }).await);
        assert_eq!((now().await, shop.trims().await), (3, vec![Value::Null]));

        let keep = |kept| KeepVersions { service_id: shop.app.clone(), kept };
        done(run(cx, owner, keep(Some(8))).await);
        assert_eq!((now().await, shop.trims().await.len()), (8, 1));
        let (_, fewer) = done(run(cx, owner, keep(Some(2))).await);
        assert_eq!(now().await, 2);
        assert!(shop.trims().await.contains(&json!(shop.app)));
        crate::undo(cx, owner, &fewer).await.unwrap();
        assert_eq!(now().await, 8);
        done(run(cx, owner, keep(None)).await);
        assert_eq!((now().await, own_number(db, &shop.app).await.unwrap()), (3, None));

        crate::undo(cx, owner, &event).await.unwrap();
        assert_eq!(now().await, 10);
        // Nobody can go back to an earlier version of a template.
        assert_eq!(kept(db, &shop.app, ServiceKind::Template).await.unwrap(), 1);
    })
    .await;
}

#[tokio::test]
async fn wrong_numbers_and_other_people_are_refused() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let cx = &shop.cx;
        let owner = &shop.team.owner;
        for rules in [
            Rules { kept: 0, ..Default::default() },
            Rules { kept: 51, ..Default::default() },
            Rules { percent: 49, ..Default::default() },
            Rules { percent: 96, ..Default::default() },
        ] {
            assert!(run(cx, owner, SetRules { rules }).await.is_err(), "{rules:?}");
        }
        let keep = |kept| KeepVersions { service_id: shop.app.clone(), kept: Some(kept) };
        assert!(run(cx, owner, keep(0)).await.is_err());
        let database = shop.service(ServiceKind::Database, "Data").await;
        let action = KeepVersions { service_id: database, kept: Some(3) };
        assert!(run(cx, owner, action).await.is_err());

        let other = Team::add(cx, "other").await;
        let now = || MakeRoom { server_id: LOCAL_SERVER.to_owned() };
        let rules = Rules::default();
        for person in [&other.owner, &shop.team.member] {
            assert!(run(cx, person, SetRules { rules }).await.is_err());
            assert!(run(cx, person, now()).await.is_err());
        }
        assert!(run(cx, &other.owner, keep(3)).await.is_err());

        done(run(cx, owner, now()).await);
        assert!(is_busy(cx.db.read(), LOCAL_SERVER).await.unwrap());
        // Twice at once does nothing useful.
        assert!(run(cx, owner, now()).await.is_err());
    })
    .await;
}
