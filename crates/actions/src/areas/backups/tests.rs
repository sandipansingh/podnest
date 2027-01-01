use podnest_core::Secret;
use podnest_db::{
    Db,
    entities::*,
    kinds::StoreKind,
    sea_orm::{ActiveModelTrait, IntoActiveModel, QueryOrder},
    testing::both,
    values::Json,
};

use super::*;
use crate::{
    Action, Actor, ActorKind, Outcome,
    areas::{
        databases::{CreateDatabase, NewDatabase},
        projects::CreateProject,
    },
    run,
    testing::Team,
    undo,
};

mod calls;
mod files;
mod stop;
mod with_deploy;

const PASSWORD: &str = "store-password";

/// A team with a database, and a place for backups.
struct Shop {
    cx: Cx,
    team: Team,
    service: String,
    store: String,
}

fn webdav(url: &str, password: Option<&str>) -> Fields {
    let mut fields = Fields::from([("url".into(), Some(Secret::from(url)))]);
    if let Some(password) = password {
        fields.insert("username".into(), Some(Secret::from("me")));
        fields.insert("password".into(), Some(Secret::from(password)));
    }
    fields
}

fn local(team: &str) -> CreateStore {
    let settings = Fields::from([("folder".into(), Some(Secret::from("/mnt/backups")))]);
    CreateStore::new(team.into(), StoreKind::Local, "Disk".into(), settings)
}

impl Shop {
    async fn new(db: Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = CreateProject::new(&team.id, "Shop");
        done(run(&cx, &team.owner, project).await);
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        let database = CreateDatabase::new(NewDatabase {
            environment_id: environment.id,
            server_id: LOCAL_SERVER.into(),
            name: "Shop DB".into(),
            engine: "postgres".into(),
            ..Default::default()
        })
        .unwrap();
        let service = done(run(&cx, &team.admin, database).await).0.id;
        let settings = webdav("https://nas.example.com/backups", Some(PASSWORD));
        let store = CreateStore::new(team.id.clone(), StoreKind::Webdav, "NAS".into(), settings);
        let store = done(run(&cx, &team.admin, store).await).0.id;
        Self { cx, team, service, store }
    }

    async fn run<A: Action>(&self, action: A) -> (A::Output, String) {
        done(run(&self.cx, &self.team.admin, action).await)
    }

    async fn fails<A: Action>(&self, action: A) -> Error {
        run(&self.cx, &self.team.admin, action).await.err().expect("an error")
    }

    async fn undo(&self, event: &str) {
        done(undo(&self.cx, &self.team.admin, event).await);
    }

    async fn plan(&self) -> String {
        self.run(self.new_plan("0 3 * * *", None)).await.0.id
    }

    fn new_plan(&self, schedule: &str, time_zone: Option<&str>) -> CreatePlan {
        CreatePlan::new(
            self.service.clone(),
            self.store.clone(),
            schedule.into(),
            time_zone.map(str::to_owned),
            Some(7),
            None,
        )
    }

    async fn backup(&self) -> String {
        self.run(CreateBackup::new(&self.service, &self.store)).await.0.id
    }

    async fn state(&self, id: &str, state: BackupState) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let mut row = find_backup(&tx, id).await.unwrap().into_active_model();
        row.state = Set(state);
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Lets engine finish every job.
    async fn finish_jobs(&self) {
        let tx = self.cx.db.begin_write().await.unwrap();
        jobs::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The newest job.
    async fn job(&self) -> jobs::Model {
        let jobs = jobs::Entity::find().order_by_desc(jobs::Column::Id);
        jobs.one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn project(&self, service: &str) -> String {
        let db = self.cx.db.read();
        let row = services::Entity::find_by_id(service).one(db).await.unwrap().unwrap();
        Place::find(db, &row.environment_id).await.unwrap().project.id
    }

    /// Gives a person exactly these permissions, each in one project.
    async fn may(&self, person: &Actor, rights: &[(&str, &[&str])]) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let old = members::Entity::delete_many().filter(members::Column::UserId.eq(&person.id));
        old.exec(&*tx).await.unwrap();
        for (project, permissions) in rights {
            let id = new_id("role");
            let role = roles::ActiveModel {
                id: Set(id.clone()),
                team_id: Set(Some(self.team.id.clone())),
                name: Set(id.clone()),
                permissions: Set(Json(json!(permissions))),
                built_in: Set(false),
            };
            roles::Entity::insert(role).exec_without_returning(&*tx).await.unwrap();
            let member = members::ActiveModel {
                id: Set(new_id("mbr")),
                team_id: Set(self.team.id.clone()),
                user_id: Set(person.id.clone()),
                role_id: Set(id),
                project_id: Set(Some((*project).to_owned())),
                ..Default::default()
            };
            members::Entity::insert(member).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
    }

    async fn refuses<A: Action>(&self, person: &Actor, action: A, missing: &str) {
        match crate::preview(&self.cx, person, action).await {
            Err(Error::Forbidden { permission }) => assert_eq!(permission, missing),
            other => panic!("{missing} was not asked for: {other:?}"),
        }
    }

    async fn plan_row(&self, id: &str) -> Option<backup_plans::Model> {
        backup_plans::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap()
    }

    async fn store_row(&self) -> backup_stores::Model {
        let row = backup_stores::Entity::find_by_id(&self.store);
        row.one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn saved(&self, field: &str) -> Option<String> {
        let settings = settings(&self.cx.secrets, &self.store_row().await).unwrap();
        settings.get(field).map(|value| value.expose().to_owned())
    }

    async fn rows(&self) -> Vec<backups::Model> {
        let rows = backups::Entity::find().order_by_asc(backups::Column::Id);
        rows.all(self.cx.db.read()).await.unwrap()
    }
}

fn done<T>(outcome: Result<Outcome<T>>) -> (T, String) {
    match outcome.unwrap() {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn field(error: Error) -> String {
    match error {
        Error::Invalid { field, .. } => field,
        error => panic!("{error}"),
    }
}

#[tokio::test]
async fn a_backup_is_saved_together_with_its_job() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.finish_jobs().await;
        let id = shop.backup().await;
        let row = shop.rows().await.remove(0);
        assert_eq!(
            (&row.id, row.state, row.reason),
            (&id, BackupState::Queued, BackupReason::Manual)
        );
        assert_eq!((row.expires_at, row.location), (None, None));
        let job = shop.job().await;
        assert_eq!(job.payload.0, json!({ "handler": MAKE, "backup_id": id }));
        assert_eq!((job.kind, job.server_id.as_str()), (JobKind::Backup, LOCAL_SERVER));
        // So it never runs together with an update or a restore of the same database.
        assert_eq!(job.group_key, Some(shop.service.clone()));
    })
    .await;
}

#[tokio::test]
async fn a_restore_saves_the_data_of_now_first_and_can_be_undone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        assert_eq!(shop.fails(RestoreData::new(&id, false)).await.code(), "conflict");
        shop.state(&id, BackupState::Done).await;
        shop.finish_jobs().await;
        let member = run(&shop.cx, &shop.team.member, RestoreData::new(&id, false)).await;
        assert_eq!(member.unwrap_err().code(), "forbidden");

        let (_, event) = shop.run(RestoreData::new(&id, false)).await;
        let before = shop.rows().await.remove(1);
        assert_eq!(
            (before.state, before.reason),
            (BackupState::Queued, BackupReason::BeforeRestore)
        );
        assert_eq!(before.expires_at, Some(shop.cx.clock.now_ms() + 7 * DAY_MS));
        let job = shop.job().await;
        assert_eq!((job.kind, &job.group_key), (JobKind::Restore, &Some(shop.service.clone())));
        let names = json!({ "handler": RESTORE, "backup_id": id, "before_id": before.id });
        assert_eq!(job.payload.0, names);

        // Nobody can take either of them away meanwhile, or start it twice.
        for used in [&id, &before.id] {
            let delete = DeleteBackup { id: used.clone() };
            assert_eq!(shop.fails(delete).await.code(), "conflict");
        }
        assert_eq!(shop.fails(RestoreData::new(&id, false)).await.code(), "conflict");

        shop.finish_jobs().await;
        shop.state(&before.id, BackupState::Done).await;
        shop.undo(&event).await;
        assert_eq!(shop.job().await.payload.0["backup_id"], *before.id);
        assert_eq!(shop.rows().await.len(), 3, "the undo can be undone too");
    })
    .await;
}

#[tokio::test]
async fn a_restore_without_a_copy_says_that_it_is_final() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        shop.state(&id, BackupState::Done).await;
        let (_, event) = shop.run(RestoreData::new(&id, true)).await;
        assert_eq!(shop.job().await.payload.0["before_id"], Value::Null);
        assert_eq!(shop.rows().await.len(), 1);
        undo(&shop.cx, &shop.team.admin, &event).await.unwrap_err();
    })
    .await;
}

#[tokio::test]
async fn a_restore_warns_of_a_backup_that_failed_its_check() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        shop.state(&id, BackupState::Done).await;
        let warnings = async || {
            let restore = RestoreData::new(&id, false);
            let change = crate::preview(&shop.cx, &shop.team.admin, restore).await.unwrap();
            change.warnings.join(" ")
        };
        assert!(!warnings().await.contains("check"));
        let tx = shop.cx.db.begin_write().await.unwrap();
        let mut row = find_backup(&tx, &id).await.unwrap().into_active_model();
        row.verify_result = Set(Some("A table is missing.".into()));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(warnings().await.contains("failed its last check: A table is missing."));
    })
    .await;
}

#[tokio::test]
async fn a_backup_is_deleted_only_when_nothing_uses_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        assert_eq!(shop.fails(DeleteBackup { id: id.clone() }).await.code(), "conflict");
        shop.finish_jobs().await;
        shop.state(&id, BackupState::Done).await;
        shop.run(DeleteBackup { id: id.clone() }).await;
        // The row stays until the file is gone.
        assert_eq!(shop.rows().await.len(), 1);
        assert_eq!(shop.job().await.payload.0, json!({ "handler": REMOVE, "backup_id": id }));
        assert_eq!(shop.fails(RestoreData::new(&id, false)).await.code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_stopped_database_or_one_in_the_bin_is_refused() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        shop.state(&id, BackupState::Done).await;
        shop.finish_jobs().await;
        let change = async |settings: Value, deleted_at| {
            let tx = shop.cx.db.begin_write().await.unwrap();
            let row = services::Entity::find_by_id(&shop.service).one(&*tx).await.unwrap().unwrap();
            let mut row = row.into_active_model();
            row.settings = Set(Json(settings));
            row.deleted_at = Set(deleted_at);
            row.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        change(json!({ "memory_mb": 512, "stopped": true }), None).await;
        let make = || CreateBackup::new(&shop.service, &shop.store);
        assert_eq!(shop.fails(make()).await.code(), "conflict");
        assert_eq!(shop.fails(RestoreData::new(&id, false)).await.code(), "conflict");
        change(json!({ "memory_mb": 512 }), Some(1)).await;
        assert_eq!(shop.fails(make()).await.code(), "not_found");
        assert_eq!(shop.fails(RestoreData::new(&id, false)).await.code(), "not_found");
    })
    .await;
}

/// Its volumes are backed up, so it needs some. It may be stopped: that is what a backup does.
#[tokio::test]
async fn an_app_or_project_needs_volumes() {
    for of in [ServiceKind::App, ServiceKind::Compose, ServiceKind::Template] {
        both(|db| async move {
            let shop = Shop::new(db).await;
            let make = || CreateBackup::new(&shop.service, &shop.store).offline(true);
            let kind = async |kind| {
                let tx = shop.cx.db.begin_write().await.unwrap();
                let row =
                    services::Entity::find_by_id(&shop.service).one(&*tx).await.unwrap().unwrap();
                let mut row = row.into_active_model();
                row.kind = Set(kind);
                row.settings = Set(Json(json!({ "stopped": true })));
                row.update(&*tx).await.unwrap();
                volumes::Entity::delete_many().exec(&*tx).await.unwrap();
                tx.commit().await.unwrap();
            };
            let planned = shop.plan().await;
            let (_, deleted) = shop.run(DeletePlan { id: planned }).await;
            kind(of).await;
            assert_eq!(shop.fails(make()).await.code(), "conflict");
            let volume = async |kind, deleted_at| {
                let tx = shop.cx.db.begin_write().await.unwrap();
                let id = new_id("vol");
                let row = volumes::ActiveModel {
                    id: Set(id.clone()),
                    service_id: Set(shop.service.clone()),
                    name: Set(id),
                    mount_path: Set("/data".into()),
                    kind: Set(kind),
                    deleted_at: Set(deleted_at),
                    ..Default::default()
                };
                row.insert(&*tx).await.unwrap();
                tx.commit().await.unwrap();
            };
            // A folder of the server is not Podnest's, and one in the bin is gone for the project.
            volume(VolumeKind::Folder, None).await;
            volume(VolumeKind::Volume, Some(1)).await;
            assert_eq!(shop.fails(make()).await.code(), "conflict");
            volume(VolumeKind::Volume, None).await;
            // A plan from before it had files comes back too.
            shop.undo(&deleted).await;

            let shown = crate::preview(&shop.cx, &shop.team.admin, make()).await.unwrap();
            assert!(
                shown.warnings.iter().any(|text| text.contains("It is offline while")),
                "{:?}",
                shown.warnings
            );

            // Now it stops something, so an AI asks first, and it takes the right to do so.
            let plan = || shop.new_plan("0 3 * * *", None);
            assert_eq!(shop.fails(plan()).await.code(), "conflict");
            let untold = CreateBackup::new(&shop.service, &shop.store);
            assert_eq!(shop.fails(untold).await.code(), "conflict");
            let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
            let made = run(&shop.cx, &ai, make()).await.unwrap();
            assert!(matches!(made, Outcome::Waiting { .. }));
            let made = run(&shop.cx, &ai, plan().offline(true)).await.unwrap();
            assert!(matches!(made, Outcome::Waiting { .. }));
            let project = shop.project(&shop.service).await;
            let member = &shop.team.member;
            shop.may(member, &[(&project, &["backups.*"])]).await;
            shop.refuses(member, make(), "services.restart").await;
            shop.refuses(member, plan().offline(true), "services.restart").await;
            let planned = shop.run(plan().offline(true)).await.0.id;
            let edit = PlanEdit { keep_days: Some(3), ..Default::default() };
            let change = ChangePlan { id: planned.clone(), edit };
            shop.refuses(member, change, "services.restart").await;
            let (_, event) = shop.run(DeletePlan { id: planned }).await;
            let back = undo(&shop.cx, member, &event).await;
            assert_eq!(back.err().map(|error| error.code()), Some("forbidden"));
            shop.undo(&event).await;
            shop.may(member, &[(&project, &["backups.*", "services.restart"])]).await;
            done(run(&shop.cx, member, make()).await);

            let id = shop.run(make()).await.0.id;
            shop.state(&id, BackupState::Done).await;
            shop.finish_jobs().await;
            shop.run(RestoreData::new(&id, false)).await;
            assert_eq!(shop.job().await.payload.0["handler"], RESTORE);
        })
        .await;
    }
}

#[tokio::test]
async fn a_plan_is_checked_changed_and_brought_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for (schedule, zone, wrong) in [
            ("every day", None, "schedule"),
            ("* * * * * *", None, "schedule"),
            ("0 3 * * *", Some("Mars/Base"), "time_zone"),
        ] {
            assert_eq!(field(shop.fails(shop.new_plan(schedule, zone)).await), wrong);
        }
        let id = shop.plan().await;
        let first = shop.plan_row(&id).await.unwrap();
        assert_eq!(
            (first.time_zone.as_str(), first.keep_count, first.enabled),
            ("UTC", Some(7), true)
        );

        // A new limit counts for the backups that are already there.
        let new = NewBackup {
            service_id: shop.service.clone(),
            part: None,
            store_id: shop.store.clone(),
            plan_id: Some(id.clone()),
            reason: BackupReason::Schedule,
            expires_at: None,
        };
        let tx = shop.cx.db.begin_write().await.unwrap();
        let backup = enqueue(&shop.cx, &tx, new).await.unwrap();
        tx.commit().await.unwrap();
        let edit = PlanEdit { keep_count: Some(0), keep_days: Some(2), ..Default::default() };
        let (_, event) = shop.run(ChangePlan { id: id.clone(), edit }).await;
        let row = shop.plan_row(&id).await.unwrap();
        assert_eq!((row.keep_count, row.keep_days), (None, Some(2)));
        let made_at = podnest_core::created_at_ms(&backup).unwrap();
        assert_eq!(shop.rows().await[0].expires_at, Some(made_at + 2 * DAY_MS));
        shop.undo(&event).await;
        assert_eq!(shop.plan_row(&id).await.unwrap(), first);
        assert_eq!(shop.rows().await[0].expires_at, None);

        let edit = PlanEdit { keep_count: Some(-1), ..Default::default() };
        assert_eq!(field(shop.fails(ChangePlan { id: id.clone(), edit }).await), "keep_count");

        let (_, event) = shop.run(DeletePlan { id: id.clone() }).await;
        assert_eq!(shop.plan_row(&id).await, None);
        assert_eq!(shop.rows().await.len(), 1, "what it made stays");
        shop.undo(&event).await;
        assert_eq!(shop.plan_row(&id).await.unwrap(), first);
    })
    .await;
}

#[tokio::test]
async fn a_plan_keeps_by_day_week_and_month() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let saved = async |id: &str| ByTime::of(shop.cx.db.read(), id).await.unwrap();
        let all = ByTime { daily: 7, weekly: 4, monthly: 6 };
        // A number and these together would delete what the other one keeps.
        let both = shop.new_plan("0 3 * * *", None).by_time(all);
        assert_eq!(field(shop.fails(both).await), "keep_count");
        let new = |by_time| {
            let (service, store) = (shop.service.clone(), shop.store.clone());
            CreatePlan::new(service, store, "0 * * * *".into(), None, None, None).by_time(by_time)
        };
        let wrong = new(ByTime { weekly: -1, ..all });
        assert_eq!(field(shop.fails(wrong).await), "keep_weekly");
        let id = shop.run(new(all)).await.0.id;
        assert_eq!(saved(&id).await, Some(all));
        let change = |edit| ChangePlan { id: id.clone(), edit };
        let edit = PlanEdit { keep_days: Some(3), ..Default::default() };
        assert_eq!(field(shop.fails(change(edit)).await), "keep_days");

        let edit = PlanEdit { keep_monthly: Some(0), ..Default::default() };
        let (_, event) = shop.run(change(edit)).await;
        assert_eq!(saved(&id).await, Some(ByTime { monthly: 0, ..all }));
        shop.undo(&event).await;
        assert_eq!(saved(&id).await, Some(all));
        let edit = PlanEdit {
            keep_count: Some(5),
            keep_daily: Some(0),
            keep_weekly: Some(0),
            keep_monthly: Some(0),
            ..Default::default()
        };
        let (_, event) = shop.run(change(edit)).await;
        assert_eq!(saved(&id).await, None);
        assert_eq!(shop.plan_row(&id).await.unwrap().keep_count, Some(5));
        shop.undo(&event).await;
        assert_eq!(saved(&id).await, Some(all));
        assert_eq!(shop.plan_row(&id).await.unwrap().keep_count, None);

        let (_, event) = shop.run(DeletePlan { id: id.clone() }).await;
        assert_eq!(saved(&id).await, None);
        shop.undo(&event).await;
        assert_eq!(saved(&id).await, Some(all));
        let tx = shop.cx.db.begin_write().await.unwrap();
        service_removed(&shop.cx, &tx, std::slice::from_ref(&shop.service)).await.unwrap();
        tx.commit().await.unwrap();
        assert!(ByTime::all(shop.cx.db.read()).await.unwrap().is_empty());
    })
    .await;
}

/// Good backups of a plan, made one after the other on the same day.
async fn good_ones(shop: &Shop, plan: &str, count: usize) -> Vec<String> {
    let mut all = Vec::new();
    for _ in 0..count {
        let new = NewBackup {
            service_id: shop.service.clone(),
            part: None,
            store_id: shop.store.clone(),
            plan_id: Some(plan.to_owned()),
            reason: BackupReason::Schedule,
            expires_at: None,
        };
        let tx = shop.cx.db.begin_write().await.unwrap();
        let id = enqueue(&shop.cx, &tx, new).await.unwrap();
        let mut row = find_backup(&tx, &id).await.unwrap().into_active_model();
        row.state = Set(BackupState::Done);
        row.verified_at = Set(Some(1));
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        all.push(id);
    }
    shop.finish_jobs().await;
    all
}

#[tokio::test]
async fn a_stricter_plan_names_what_it_deletes() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let plan = shop.plan().await;
        let made = good_ones(&shop, &plan, 4).await;
        let warnings = async |edit| {
            let change = ChangePlan { id: plan.clone(), edit };
            crate::preview(&shop.cx, &shop.team.admin, change).await.unwrap().warnings
        };
        let count = |count| PlanEdit { keep_count: Some(count), ..Default::default() };
        assert!(warnings(count(4)).await.is_empty());
        let one = warnings(count(3)).await;
        assert!(one[0].starts_with("The backup from "), "{one:?}");
        assert!(one[0].ends_with("Undo does not bring it back."), "{one:?}");
        let three = warnings(count(1)).await;
        assert!(three[0].starts_with("3 backups are deleted"), "{three:?}");
        assert!(three[0].contains("Undo does not bring them back. They are from "), "{three:?}");

        // One that is being deleted holds no place, or the next good one would go too.
        let tx = shop.cx.db.begin_write().await.unwrap();
        remove_later(&shop.cx, &tx, &made[3]).await.unwrap();
        tx.commit().await.unwrap();
        let old = Kept::load(shop.cx.db.read()).await.unwrap();
        assert!(old.old(i64::MAX).is_empty());
        let edit = count(1);
        shop.run(ChangePlan { id: plan.clone(), edit }).await;
        let kept = Kept::load(shop.cx.db.read()).await.unwrap();
        let old: Vec<_> = kept.old(i64::MAX).into_iter().map(|row| row.id.clone()).collect();
        assert_eq!(old, [made[1].clone(), made[0].clone()]);
    })
    .await;
}

#[tokio::test]
async fn the_password_of_a_store_cannot_be_sent_elsewhere() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let change = |settings| ChangeStore { id: shop.store.clone(), name: None, settings };
        let elsewhere = "https://thief.example.com/";
        assert_eq!(field(shop.fails(change(webdav(elsewhere, None))).await), "password");
        assert_eq!(shop.saved("url").await.unwrap(), "https://nas.example.com/backups");

        // With the password filled in again, or only a new password, it is fine.
        let (_, event) = shop.run(change(webdav(elsewhere, Some("new")))).await;
        assert_eq!(shop.saved("url").await.unwrap(), elsewhere);
        assert_eq!(shop.saved("password").await.unwrap(), "new");
        shop.undo(&event).await;
        assert_eq!(shop.saved("password").await.unwrap(), PASSWORD);
        let only = Fields::from([("password".into(), Some(Secret::from("newer")))]);
        shop.run(change(only)).await;
        assert_eq!(shop.saved("password").await.unwrap(), "newer");

        let mut unknown = webdav(elsewhere, Some("x"));
        unknown.insert("folder".into(), Some(Secret::from("/etc")));
        assert_eq!(field(shop.fails(change(unknown)).await), "folder");

        // Nothing that people can read holds a password, not even what waits to be undone.
        let events = audit_events::Entity::find().all(shop.cx.db.read()).await.unwrap();
        assert!(events.len() > 5);
        for text in [PASSWORD, "newer"] {
            assert!(!format!("{events:?}").contains(text), "{text} is in the audit log");
            assert!(!format!("{:?}", shop.store_row().await).contains(text));
        }
    })
    .await;
}

#[tokio::test]
async fn a_store_in_use_stays_and_an_unused_one_can_come_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let delete = || DeleteStore { id: shop.store.clone() };
        let plan = shop.plan().await;
        assert_eq!(shop.fails(delete()).await.code(), "conflict");
        shop.run(DeletePlan { id: plan }).await;
        let before = shop.store_row().await;
        let (_, event) = shop.run(delete()).await;
        shop.undo(&event).await;
        let after = shop.store_row().await;
        assert_eq!((after.name, after.kind), (before.name, before.kind));
        assert_eq!(shop.saved("password").await.unwrap(), PASSWORD);

        // One that failed holds nothing, and may be the reason to remove the place.
        let backup = shop.backup().await;
        for state in [BackupState::Queued, BackupState::Done, BackupState::Failed] {
            shop.state(&backup, state).await;
            // It is tried once more.
            assert_eq!(shop.fails(delete()).await.code(), "conflict");
        }
        shop.finish_jobs().await;
        shop.state(&backup, BackupState::Done).await;
        assert_eq!(shop.fails(delete()).await.code(), "conflict");
        shop.state(&backup, BackupState::Failed).await;
        // This never ends in a place that does not work.
        shop.run(DeleteBackup { id: backup }).await;
        let shown = crate::preview(&shop.cx, &shop.team.owner, delete()).await.unwrap();
        assert_eq!(shown.warnings, ["The backup that failed there leaves the list too."]);
        let (_, event) = shop.run(delete()).await;
        assert!(shop.rows().await.is_empty());
        shop.undo(&event).await;
        assert_eq!(shop.saved("password").await.unwrap(), PASSWORD);
    })
    .await;
}

/// Ends the check of a place as engine does.
async fn checked(shop: &Shop, error: Option<&str>) {
    shop.run(CheckStore { id: shop.store.clone() }).await;
    let mut job = shop.job().await.into_active_model();
    job.state = Set(if error.is_some() { JobState::Failed } else { JobState::Done });
    job.error = Set(error.map(str::to_owned));
    let tx = shop.cx.db.begin_write().await.unwrap();
    job.update(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_store_that_does_not_work_is_known_until_it_works() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let problem = async || {
            let row = shop.store_row().await;
            store_problems(shop.cx.db.read(), &[row]).await.unwrap().remove(&shop.store)
        };
        assert_eq!(problem().await, None);
        checked(&shop, Some("No such folder.")).await;
        assert_eq!(problem().await.as_deref(), Some("No such folder."));
        checked(&shop, None).await;
        assert_eq!(problem().await, None);

        // A backup that works says more than an older check.
        checked(&shop, Some("No answer.")).await;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let backup = shop.backup().await;
        shop.state(&backup, BackupState::Failed).await;
        assert!(problem().await.is_some());
        shop.state(&backup, BackupState::Done).await;
        assert_eq!(problem().await, None);

        // Other settings may work.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        checked(&shop, Some("Wrong password.")).await;
        assert!(problem().await.is_some());
        let settings = Fields::from([("password".into(), Some(Secret::from("right")))]);
        shop.run(ChangeStore { id: shop.store.clone(), name: None, settings }).await;
        assert_eq!(problem().await, None);
    })
    .await;
}

#[tokio::test]
async fn a_folder_of_the_server_is_only_for_its_owner() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let other = Team::add(&shop.cx, "other").await;
        let refused = async |actor: &Actor, team: &str| {
            run(&shop.cx, actor, local(team)).await.unwrap_err().code()
        };
        assert_eq!(refused(&shop.team.admin, &shop.team.id).await, "forbidden");
        // Another team does not even see the server.
        assert_eq!(refused(&other.owner, &other.id).await, "not_found");
        done(run(&shop.cx, &shop.team.owner, local(&shop.team.id)).await);
    })
    .await;
}

#[tokio::test]
async fn another_team_sees_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let other = Team::add(&shop.cx, "other").await;
        let id = shop.backup().await;
        shop.state(&id, BackupState::Done).await;
        shop.finish_jobs().await;
        let plan = shop.plan().await;
        macro_rules! hidden {
            ($($action:expr),* $(,)?) => {$(
                let error = run(&shop.cx, &other.owner, $action).await.err().expect("an error");
                assert_eq!(error.code(), "not_found", "{error}");
            )*};
        }
        hidden!(
            CreateBackup::new(&shop.service, &shop.store),
            RestoreData::new(&id, false),
            DeleteBackup { id: id.clone() },
            shop.new_plan("0 3 * * *", None),
            ChangePlan { id: plan.clone(), edit: PlanEdit::default() },
            DeletePlan { id: plan.clone() },
            ChangeStore { id: shop.store.clone(), name: None, settings: Fields::new() },
            DeleteStore { id: shop.store.clone() },
        );

        // Nor can a team save its data in the place of another one.
        let settings = webdav("https://other.example.com/", None);
        let store =
            CreateStore::new(other.id.clone(), StoreKind::Webdav, "Theirs".into(), settings);
        let store = done(run(&shop.cx, &other.owner, store).await).0.id;
        let backup = CreateBackup::new(&shop.service, &store);
        assert_eq!(field(shop.fails(backup).await), "store_id");
        let edit = PlanEdit { store_id: Some(store), ..Default::default() };
        assert_eq!(field(shop.fails(ChangePlan { id: plan, edit }).await), "store_id");
    })
    .await;
}

#[tokio::test]
async fn backups_of_a_removed_service_get_an_end() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let plan = shop.plan().await;
        let by_hand = shop.backup().await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let new = NewBackup {
            service_id: shop.service.clone(),
            part: None,
            store_id: shop.store.clone(),
            plan_id: Some(plan),
            reason: BackupReason::Schedule,
            expires_at: None,
        };
        let planned = enqueue(&shop.cx, &tx, new).await.unwrap();
        service_removed(&shop.cx, &tx, std::slice::from_ref(&shop.service)).await.unwrap();
        services::Entity::delete_by_id(&shop.service).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.finish_jobs().await;
        for row in shop.rows().await {
            assert_eq!((&row.service_id, &row.plan_id), (&None, &None));
            let end = (row.id == planned).then(|| shop.cx.clock.now_ms() + 30 * DAY_MS);
            assert_eq!(row.expires_at, end);
        }
        // Only the team is left to say who may touch it.
        shop.state(&by_hand, BackupState::Done).await;
        assert_eq!(shop.fails(RestoreData::new(&by_hand, false)).await.code(), "conflict");
        shop.run(DeleteBackup { id: by_hand }).await;
    })
    .await;
}

#[tokio::test]
async fn a_check_waits_once_and_keeps_its_backup() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        let check = || VerifyBackup { id: id.clone() };
        assert_eq!(shop.fails(check()).await.code(), "conflict");
        shop.state(&id, BackupState::Done).await;
        shop.finish_jobs().await;
        shop.run(check()).await;
        let job = shop.job().await;
        assert_eq!((job.kind, &job.payload.0["backup_id"]), (JobKind::Verify, &json!(id)));
        // Nobody has to wait for it to restore the same service.
        assert_ne!(job.group_key.as_ref(), Some(&shop.service));
        assert_eq!(shop.fails(check()).await.code(), "conflict");
        assert_eq!(shop.fails(DeleteBackup { id: id.clone() }).await.code(), "conflict");
        let member = run(&shop.cx, &shop.team.member, check()).await;
        assert_eq!(member.expect_err("an error").code(), "forbidden");
    })
    .await;
}

#[tokio::test]
async fn only_the_first_team_reaches_a_private_network() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let other = Team::add(&shop.cx, "other").await;
        for (team, refused) in [(&shop.team, false), (&other, true)] {
            let settings = webdav("https://10.255.255.1/backups", Some(PASSWORD));
            let new = CreateStore::new(team.id.clone(), StoreKind::Webdav, "NAS".into(), settings);
            let id = done(run(&shop.cx, &team.owner, new).await).0.id;
            let db = shop.cx.db.read();
            let row = backup_stores::Entity::find_by_id(id).one(db).await.unwrap().unwrap();
            let store = open(db, &shop.cx.secrets, &row).await.unwrap();
            // Nobody answers at that address, so the first team may wait or get another error.
            let wait = std::time::Duration::from_secs(1);
            let answer = tokio::time::timeout(wait, store.list()).await;
            let said = answer.map_or(String::new(), |list| list.err().unwrap().public_message());
            assert_eq!(said.contains("private network"), refused, "{said}");
        }
    })
    .await;
}

/// Files that go into a project run beside its folders of the server.
#[tokio::test]
async fn files_from_elsewhere_need_the_folders_of_the_server_too() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let mut row = services::Entity::find_by_id(&shop.service).one(&*tx).await.unwrap().unwrap();
        row.kind = ServiceKind::App;
        row.clone().into_active_model().reset_all().update(&*tx).await.unwrap();
        row.id = "svc_films".into();
        row.slug = "films".into();
        row.kind = ServiceKind::Compose;
        row.settings = Json(json!({ "server_folders": ["/mnt/films"] }));
        services::Entity::insert(row.into_active_model())
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        let into = RestoreData::new(&id, false).into_service(Some("svc_films".into()));
        let needs = into.needs(&tx).await.unwrap();
        let names: Vec<_> = needs.iter().map(|(name, _)| &**name).collect();
        assert_eq!(
            names,
            ["backups.restore", "services.update", "services.update", "servers.mount"]
        );
    })
    .await;
}

/// The service can be gone for good. Its data must still be of use.
#[tokio::test]
async fn a_backup_can_go_into_another_database() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let id = shop.backup().await;
        shop.state(&id, BackupState::Done).await;
        let from = services::Entity::find_by_id(&shop.service).one(shop.cx.db.read()).await;
        let from = from.unwrap().unwrap();
        let new = async |project: Option<&str>, engine: &str| {
            let mut environment = from.environment_id.clone();
            if let Some(name) = project {
                let project = shop.run(CreateProject::new(&shop.team.id, name)).await.0.id;
                let rows = environments::Entity::find()
                    .filter(environments::Column::ProjectId.eq(project))
                    .one(shop.cx.db.read());
                environment = rows.await.unwrap().unwrap().id;
            }
            let database = NewDatabase {
                environment_id: environment,
                server_id: LOCAL_SERVER.into(),
                name: format!("New {engine}"),
                engine: engine.into(),
                ..Default::default()
            };
            shop.run(CreateDatabase::new(database).unwrap()).await.0.id
        };
        let into =
            |service: &str| RestoreData::new(&id, false).into_service(Some(service.to_owned()));
        let (other, redis) = (new(Some("Second"), "postgres").await, new(None, "redis").await);
        shop.finish_jobs().await;

        let error = shop.fails(into(&redis)).await.public_message();
        assert_eq!(error, "This backup holds postgres, and New redis needs redis.");

        // Both ends need the right: the data can be read where it goes.
        let two = RestoreData::new(&id, false).into_service(Some(other.clone()));
        let tx = shop.cx.db.begin_write().await.unwrap();
        let source = Place::find(&*tx, &from.environment_id).await.unwrap().project.id;
        assert_ne!(two.target(&tx).await.unwrap().project_id, Some(source.clone()));
        let needs = two.needs(&tx).await.unwrap();
        let target = shop.project(&other).await;
        let needs: Vec<_> = needs.into_iter().map(|(name, at)| (name, at.project_id)).collect();
        let need = |name: &str, project: &str| (name.to_owned(), Some(project.to_owned()));
        assert_eq!(
            needs,
            [
                need("backups.restore", &source),
                need("databases.update", &source),
                need("databases.update", &target)
            ]
        );
        assert!(into(&shop.service).needs(&tx).await.unwrap().is_empty());
        drop(tx);
        let member = &shop.team.member;
        let (some, all) = (&["backups.*"][..], &["backups.*", "databases.update"][..]);
        for (from, to) in [(some, some), (some, all), (all, some)] {
            shop.may(member, &[(&source, from), (&target, to)]).await;
            shop.refuses(member, into(&other), "databases.update").await;
        }
        shop.may(member, &[(&source, all), (&target, all)]).await;
        crate::preview(&shop.cx, member, into(&other)).await.unwrap();

        // Gone for good.
        let tx = shop.cx.db.begin_write().await.unwrap();
        backups::Entity::update_many()
            .col_expr(backups::Column::ServiceId, Expr::value(Option::<String>::None))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let error = shop.fails(RestoreData::new(&id, false)).await.public_message();
        assert!(error.contains("Choose another"), "{error}");
        // Only the team is left, and what it was is not known.
        shop.refuses(member, into(&other), "backups.restore").await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let needs = into(&other).needs(&tx).await.unwrap().into_iter();
        let needs: Vec<_> = needs.map(|(name, at)| (name, at.project_id)).collect();
        let of_team = |name: &str| (name.to_owned(), None);
        assert_eq!(
            needs,
            [
                of_team("backups.restore"),
                of_team("services.update"),
                of_team("databases.update"),
                need("databases.update", &target)
            ]
        );
        drop(tx);
        let (_, event) = shop.run(into(&other)).await;
        let job = shop.job().await;
        assert_eq!(job.group_key.as_ref(), Some(&other));
        assert_eq!(job.payload.0["into"], *other);
        let before = shop.rows().await.remove(1);
        assert_eq!(before.service_id.as_ref(), Some(&other));
        assert!(is_tried(&[job.payload.0], &trial_of(&id)));

        // Undo puts the data of that database back, and needs no trial.
        shop.finish_jobs().await;
        shop.state(&before.id, BackupState::Done).await;
        shop.undo(&event).await;
        let job = shop.job().await;
        assert_eq!(job.payload.0["backup_id"], *before.id);
        assert_eq!((job.payload.0.get("into"), job.group_key), (None, Some(other.clone())));

        // Another team can use neither the backup nor the database.
        shop.finish_jobs().await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let team = teams::Entity::find_by_id(&shop.team.id).one(&*tx).await.unwrap().unwrap();
        let mut far = team.into_active_model();
        far.id = Set("team_far".into());
        far.slug = Set("far".into());
        teams::Entity::insert(far).exec_without_returning(&*tx).await.unwrap();
        let project = Place::find(&*tx, &from.environment_id).await.unwrap().project;
        let mut project = project.into_active_model();
        project.team_id = Set("team_far".into());
        project.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(shop.fails(into(&shop.service)).await.code() != "conflict");
    })
    .await;
}

/// The dashboard offers every provider, so each needs a kind of store to be saved as.
#[test]
fn every_place_for_backups_has_a_kind() {
    let providers = podnest_integrations::all().into_iter();
    for one in providers.filter(|one| one.kind == podnest_integrations::Kind::BackupStores) {
        let kind: Result<StoreKind, _> = serde_json::from_value(serde_json::json!(one.id));
        assert!(kind.is_ok(), "{} has no StoreKind", one.id);
    }
}
