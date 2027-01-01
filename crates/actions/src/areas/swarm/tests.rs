use podnest_db::{entities::environments, testing::both};

use super::*;
use crate::{
    Outcome,
    areas::{
        compose::{ChangeCompose, CreateCompose, Stack},
        projects::CreateProject,
    },
    run,
    testing::Team,
};

const FILE: &str =
    "services:\n  web:\n    image: shop:1\n    ports: ['80:3000']\n    deploy: { replicas: 3 }\n";

struct Shop {
    cx: Cx,
    team: Team,
    id: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        id(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await);
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap().id;
        let create = CreateCompose::new(environment, "Shop", Stack::new(FILE));
        let id = id(run(&cx, &team.owner, create).await);
        Self { cx, team, id }
    }

    async fn change(&self, on: bool) -> Result<Change> {
        let tx = self.cx.db.begin_write().await?;
        SetSwarm { service_id: self.id.clone(), on }.change(&tx).await
    }
}

fn id(outcome: Result<Outcome<Ref>>) -> String {
    match outcome.unwrap() {
        Outcome::Done { value, .. } => value.id,
        _ => panic!("it waits for approval"),
    }
}

/// Take this out together with `READY`, once every part has passed its test.
#[tokio::test]
async fn it_cannot_be_switched_on_yet() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let set = |on| SetSwarm { service_id: shop.id.clone(), on };
        let on = run(&shop.cx, &shop.team.owner, set(true)).await;
        assert!(matches!(on, Err(Error::NotBuiltYet)));
        id(run(&shop.cx, &shop.team.owner, set(false)).await);
    })
    .await;
}

#[tokio::test]
async fn it_changes_only_its_own_setting() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        assert_eq!(shop.change(true).await.unwrap().after, json!({ "swarm": true }));
        let tx = shop.cx.db.begin_write().await.unwrap();
        let before = Found::find(&*tx, &shop.id).await.unwrap().service.settings.0;
        SetSwarm { service_id: shop.id.clone(), on: true }.save(&tx).await.unwrap();
        let mut after = Found::find(&*tx, &shop.id).await.unwrap().service.settings.0;
        assert_eq!(after["swarm"], true);
        after["swarm"] = json!(false);
        assert_eq!(after, before);
    })
    .await;
}

#[tokio::test]
async fn nothing_of_a_server_can_be_opened_or_used() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut open = ChangeCompose::new(&shop.id);
        open.open_ports = Some(true);
        id(run(&shop.cx, &shop.team.owner, open).await);
        assert_eq!(shop.change(true).await.unwrap_err().code(), "conflict");
        shop.change(false).await.unwrap();

        let folders = || {
            let mut folders = ChangeCompose::new(&shop.id);
            folders.open_ports = Some(false);
            folders.server_folders = Some(vec!["/mnt/films".into()]);
            folders
        };
        id(run(&shop.cx, &shop.team.owner, folders()).await);
        assert_eq!(shop.change(true).await.unwrap_err().code(), "conflict");

        // The other way around: it is on a Swarm already.
        let mut none = folders();
        none.server_folders = Some(Vec::new());
        id(run(&shop.cx, &shop.team.owner, none).await);
        let tx = shop.cx.db.begin_write().await.unwrap();
        SetSwarm { service_id: shop.id.clone(), on: true }.save(&tx).await.unwrap();
        tx.commit().await.unwrap();
        let mut open = ChangeCompose::new(&shop.id);
        open.open_ports = Some(true);
        for change in [open, folders()] {
            let refused = run(&shop.cx, &shop.team.owner, change).await;
            assert!(matches!(refused, Err(Error::Conflict { .. })));
        }
    })
    .await;
}

#[tokio::test]
async fn a_place_is_remembered_until_it_is_forgotten() {
    both(|db| async move {
        let (cx, _) = Team::new(db).await;
        let tx = cx.db.begin_write().await.unwrap();
        for cluster in ["one", "two"] {
            let new = Placed { cluster: cluster.into(), ..Default::default() };
            place(&tx, "svc_1", &new).await.unwrap();
            place(&tx, "svc_2", &new).await.unwrap();
            assert_eq!(placed(&*tx, "svc_1").await.unwrap(), Some(new));
        }
        forget(&tx, "svc_2").await.unwrap();
        assert_eq!(placed(&*tx, "svc_2").await.unwrap(), None);
        assert_eq!(all(&*tx).await.unwrap().len(), 1);
    })
    .await;
}

#[test]
fn a_service_works_as_soon_as_one_copy_works() {
    let part =
        |name: &str, state| PartNow { name: name.into(), state, exit_code: None, restarts: 0 };
    let on = |parts| OnServer { server_id: "srv_1".into(), parts };
    let (web, job) = (part("web", PartState::Running), part("job", PartState::Finished));
    let all = [
        on(Some(vec![part("web", PartState::Failed), job.clone()])),
        on(None),
        on(Some(vec![web.clone(), part("web", PartState::Starting)])),
    ];
    assert_eq!(together(&all), [job, web]);
    assert_eq!(together(&[on(None)]), []);
}

/// It changes the firewall of whole servers, also of the one Podnest runs on.
#[tokio::test]
async fn only_who_may_do_everything_switches_it_on() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        let first_team = crate::instance_team(&*tx).await.unwrap();
        let set = |on| SetSwarm { service_id: shop.id.clone(), on };
        let needs = set(true).needs(&tx).await.unwrap();
        let [(permission, target)] = &needs[..] else { panic!("one more permission") };
        assert_eq!((permission.as_str(), &target.team_id), ("*", &first_team));
        assert_eq!(target.project_id, None);
        assert!(set(false).needs(&tx).await.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn servers_that_were_told_are_apart_from_projects() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let db = &shop.cx.db;
        let mut told = Told { cluster: "one".into(), node: "n1".into(), ..Default::default() };
        told.addresses = ["10.0.0.1".parse().unwrap(), "2001:db8::1".parse().unwrap()].into();
        let tx = db.begin_write().await.unwrap();
        place(&tx, &shop.id, &Placed::default()).await.unwrap();
        tell(&tx, "srv_1", Some(&Told::default())).await.unwrap();
        tell(&tx, "srv_1", Some(&told)).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(all_told(db.read()).await.unwrap(), [("srv_1".to_owned(), told)]);
        assert_eq!(all(db.read()).await.unwrap(), [(shop.id.clone(), Placed::default())]);

        let tx = db.begin_write().await.unwrap();
        tell(&tx, "srv_1", None).await.unwrap();
        tx.commit().await.unwrap();
        assert!(all_told(db.read()).await.unwrap().is_empty());
        assert_eq!(all(db.read()).await.unwrap().len(), 1);
    })
    .await;
}
