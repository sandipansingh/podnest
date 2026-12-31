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

const FILE: &str = "services:\n  web:\n    image: shop:1\n    ports: ['80:3000']\n    deploy: { replicas: 3 }\n";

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

        let mut folders = ChangeCompose::new(&shop.id);
        folders.open_ports = Some(false);
        folders.server_folders = Some(vec!["/mnt/films".into()]);
        id(run(&shop.cx, &shop.team.owner, folders).await);
        assert_eq!(shop.change(true).await.unwrap_err().code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn each_project_has_its_own_range() {
    both(|db| async move {
        let (cx, _) = Team::new(db).await;
        let tx = cx.db.begin_write().await.unwrap();
        let new = Placed { cluster: "one".into(), ..Default::default() };
        let mut numbers = Vec::new();
        for id in ["svc_1", "svc_2", "svc_1", "svc_3"] {
            numbers.push(place(&tx, id, &new).await.unwrap().number);
        }
        assert_eq!(numbers, [0, 1, 0, 2]);
        forget(&tx, "svc_2").await.unwrap();
        assert_eq!(placed(&*tx, "svc_2").await.unwrap(), None);
        assert_eq!(place(&tx, "svc_4", &new).await.unwrap().number, 1);
        assert_eq!(all(&*tx).await.unwrap().len(), 3);
    })
    .await;
}
