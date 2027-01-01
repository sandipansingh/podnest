//! What a waiting deploy says it waits for. All teams share the queue of a server, but nobody may
//! learn from it what another team has.

mod common;

use std::time::Duration;

use common::Web;
use podnest_actions::{LOCAL_SERVER, testing::Team};
use podnest_db::{
    entities::{deploys, members, servers},
    kinds::DeployState,
    queue::{self, Beside, JobKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use serde_json::{Value, json};

struct Apps {
    web: Web,
    /// The place for the apps of each team.
    owners: Vec<(String, String)>,
}

impl Apps {
    async fn add_team(&mut self, team: &Team) {
        let owner = self.web.session(&team.owner).await;
        let (_, environment) = self.project(&owner, team, "Secret plans").await;
        self.owners.push((owner, environment));
    }

    /// An admin of a new project of this team, who sees nothing else of it.
    async fn add_person_of_one_project(&mut self, team: &Team) {
        let owner = self.web.session(&team.owner).await;
        let (project, environment) = self.project(&owner, team, "Public").await;
        let tx = self.web.cx.db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::ProjectId, Expr::value(project))
            .filter(members::Column::UserId.eq(&team.admin.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        self.owners.push((self.web.session(&team.admin).await, environment));
    }

    async fn project(&self, owner: &str, team: &Team, name: &str) -> (String, String) {
        let project = self.web.new_project(owner, team, name).await;
        let line = format!("GET /environments?project_id={project}");
        let environments = self.web.call(owner, &line, Value::Null).await.is(200);
        (project, environments["items"][0]["id"].as_str().unwrap().to_owned())
    }

    /// A new app with its first deploy.
    async fn app(&self, team: usize, name: &str) -> (String, String) {
        let (owner, environment) = &self.owners[team];
        let new = json!({
            "environment_id": environment,
            "kind": "app",
            "name": name,
            "source": { "kind": "github", "repo": "someone/shop" },
        });
        let app = self.web.call(owner, "POST /services", new).await.is(200);
        let app = app["id"].as_str().unwrap().to_owned();
        let deploy = self.deploy(team, &app).await;
        (app, deploy)
    }

    async fn deploy(&self, team: usize, app: &str) -> String {
        let line = format!("POST /services/{app}/deploys");
        let made = self.web.call(&self.owners[team].0, &line, json!({})).await.is(200);
        made["id"].as_str().unwrap().to_owned()
    }

    /// Takes the next deploy like the engine does, however many run.
    async fn take(&self, state: DeployState) -> String {
        let (cx, beside) = (&self.web.cx, Beside::default());
        let kind = JobKind::Deploy;
        let job =
            queue::claim_beside(&cx.db, &*cx.clock, "engine", LOCAL_SERVER, kind, 100, &beside);
        let job = job.await.unwrap().unwrap();
        let id = job.payload["deploy_id"].as_str().unwrap().to_owned();
        self.set(&id, state).await;
        id
    }

    async fn set(&self, id: &str, state: DeployState) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let row = deploys::ActiveModel {
            id: Set(id.to_owned()),
            state: Set(state),
            ..Default::default()
        };
        deploys::Entity::update(row).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// The same text is in the list and at the deploy itself.
    async fn waits_for(&self, team: usize, id: &str) -> Value {
        let owner = &self.owners[team].0;
        let one = self.web.call(owner, &format!("GET /deploys/{id}"), Value::Null).await.is(200);
        let all = self.web.call(owner, "GET /deploys", Value::Null).await.is(200);
        let all = all["items"].as_array().unwrap();
        let listed = all.iter().find(|deploy| deploy["id"] == id).unwrap();
        assert_eq!(one, *listed);
        one["waits_for"].clone()
    }
}

async fn two_teams(db: podnest_db::Db) -> (Apps, Team) {
    let (web, team) = Web::with_team(db).await;
    let mut apps = Apps { web, owners: vec![] };
    apps.add_team(&team).await;
    let others = Team::add(&apps.web.cx, "others").await;
    apps.add_team(&others).await;
    (apps, team)
}

const ANOTHER: &str = "Waits for another deploy on this server";

#[tokio::test]
async fn a_waiting_deploy_names_only_what_its_reader_may_see() {
    both(|db| async move {
        let (mut apps, team) = two_teams(db).await;
        let (blog, first) = apps.app(0, "My Blog").await;
        // Its turn is a moment away, which is not worth a word.
        assert_eq!(apps.waits_for(0, &first).await, Value::Null);
        assert_eq!(apps.take(DeployState::Building).await, first);

        let second = apps.deploy(0, &blog).await;
        let (_, shop) = apps.app(0, "Shop").await;
        let (_, theirs) = apps.app(1, "Theirs").await;
        assert_eq!(apps.waits_for(0, &first).await, Value::Null);
        assert_eq!(apps.waits_for(0, &second).await, "Waits for deploy 1 of this app");
        assert_eq!(apps.waits_for(0, &shop).await, "Waits for My Blog, deploy 1");
        assert_eq!(apps.waits_for(1, &theirs).await, ANOTHER);
        // Somebody of the same team who may see only another project.
        apps.add_person_of_one_project(&team).await;
        let (_, public) = apps.app(2, "Page").await;
        assert_eq!(apps.waits_for(2, &public).await, ANOTHER);
        assert_eq!(apps.waits_for(0, &public).await, "Waits for My Blog, deploy 1");

        // It gives its place away while it waits for its app, but not to its own next version.
        apps.set(&first, DeployState::Checking).await;
        assert_eq!(apps.waits_for(0, &second).await, "Waits for deploy 1 of this app");
        assert_eq!(apps.waits_for(0, &shop).await, Value::Null);
        assert_eq!(apps.waits_for(1, &theirs).await, Value::Null);
        // If it needs the place again, for example to send the image to more servers.
        team.clock.advance(Duration::from_secs(11));
        assert_eq!(apps.waits_for(0, &shop).await, "Waits for My Blog, deploy 1");
        assert_eq!(apps.waits_for(1, &theirs).await, ANOTHER);

        assert_eq!(apps.take(DeployState::Starting).await, shop);
        assert_eq!(apps.waits_for(1, &theirs).await, ANOTHER);
        let stop = format!("POST /deploys/{theirs}/cancel");
        apps.web.call(&apps.owners[1].0, &stop, Value::Null).await.is(200);
        assert_eq!(apps.waits_for(1, &theirs).await, Value::Null);
    })
    .await;
}

#[tokio::test]
async fn a_team_with_many_apps_that_do_not_answer_waits_for_its_own() {
    both(|db| async move {
        let (apps, team) = two_teams(db).await;
        for number in 1..=3 {
            apps.app(0, &format!("App {number}")).await;
            apps.take(DeployState::Checking).await;
        }
        let (_, fourth) = apps.app(0, "App 4").await;
        let (_, theirs) = apps.app(1, "Theirs").await;
        assert_eq!(apps.waits_for(0, &fourth).await, "Waits for App 1, deploy 1");
        assert_eq!(apps.waits_for(1, &theirs).await, Value::Null);
        drop(team);

        // On a large server a team may have as many as it builds at once.
        let tx = apps.web.cx.db.begin_write().await.unwrap();
        let servers = servers::Entity::update_many();
        let servers = servers.col_expr(servers::Column::BuildsAtOnce, Expr::value(4));
        servers.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(apps.waits_for(0, &fourth).await, Value::Null);
    })
    .await;
}

#[tokio::test]
async fn nothing_runs_but_the_server_is_not_ready() {
    both(|db| async move {
        let (apps, team) = two_teams(db).await;
        let (_, first) = apps.app(0, "My Blog").await;
        team.clock.advance(Duration::from_secs(11));
        assert_eq!(apps.waits_for(0, &first).await, "Waits until this server is ready");
    })
    .await;
}
