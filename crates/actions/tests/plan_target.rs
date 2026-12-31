//! A plan says which item it changes and where that is.

use async_trait::async_trait;
use podnest_actions::{
    Action, Actor, ActorKind, Change, Cx, Outcome, Risk, Target, Undo, approve,
    areas::projects::CreateProject, register_action, run, testing::Team,
};
use podnest_core::Result;
use podnest_db::{
    Db, WriteTx,
    entities::{environments, plans},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// A risky change that shows nothing about the item. `new_name` is for an item that it creates.
#[derive(Serialize, Deserialize)]
struct Touch {
    team_id: String,
    id: String,
    new_name: Option<String>,
}

register_action!(Touch);

#[async_trait]
impl Action for Touch {
    const NAME: &'static str = "test.touch";
    const PERMISSION: &'static str = "environments.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let there = environments::Entity::find_by_id(&self.id).one(&**tx).await?;
        Ok(Target {
            team_id: self.team_id.clone(),
            project_id: there.map(|environment| environment.project_id),
            environment_id: Some(self.id.clone()),
            kind: "environment",
            id: Some(self.id.clone()),
        })
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        let after = self.new_name.as_ref().map(|name| json!({ "name": name }));
        Ok(Change { after: after.unwrap_or(json!({ "touched": true })), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, _tx: &WriteTx) -> Result<((), Undo)> {
        Ok(((), Undo::Impossible { reason: "It is a test.".to_owned() }))
    }
}

async fn ask(cx: &Cx, team: &Team, id: &str, new_name: Option<&str>) -> plans::Model {
    let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
    let new_name = new_name.map(str::to_owned);
    let touch = Touch { team_id: team.id.clone(), id: id.to_owned(), new_name };
    let Outcome::Waiting { plan_id, .. } = run(cx, &ai, touch).await.unwrap() else {
        panic!("it was done without approval")
    };
    plans::Entity::find_by_id(plan_id).one(cx.db.read()).await.unwrap().unwrap()
}

/// A new project and its environment "production".
async fn project(cx: &Cx, team: &Team, name: &str) -> (String, String) {
    let new = CreateProject::new(&team.id, name);
    let Outcome::Done { value, .. } = run(cx, &team.owner, new).await.unwrap() else {
        panic!("it waits for approval")
    };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(&value.id))
        .one(cx.db.read())
        .await
        .unwrap();
    (value.id, environment.unwrap().id)
}

async fn move_to(db: &Db, environment: &str, project: &str) {
    let tx = db.begin_write().await.unwrap();
    environments::Entity::update_many()
        .col_expr(environments::Column::ProjectId, Expr::value(project))
        .filter(environments::Column::Id.eq(environment))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn the_item_is_named_even_if_the_change_does_not_say_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (shop, production) = project(&cx, &team, "Shop").await;
        let plan = ask(&cx, &team, &production, None).await;
        assert_eq!(plan.target_type, "environment");
        assert_eq!(plan.target_id.as_ref(), Some(&production));
        assert_eq!(plan.target_name.as_deref(), Some("production"));
        assert_eq!(plan.project_id, Some(shop));
        assert_eq!(plan.project_name.as_deref(), Some("Shop"));
        assert_eq!(plan.environment_id, Some(production));
        assert_eq!(plan.environment_name.as_deref(), Some("production"));
    })
    .await;
}

#[tokio::test]
async fn an_item_that_does_not_exist_yet_has_the_name_it_will_get() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let plan = ask(&cx, &team, "env_new", Some("staging")).await;
        assert_eq!(plan.target_name.as_deref(), Some("staging"));
        assert_eq!(plan.project_name, None);
    })
    .await;
}

#[tokio::test]
async fn a_plan_is_refused_if_its_item_moved_since() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (_, production) = project(&cx, &team, "Shop").await;
        let (blog, _) = project(&cx, &team, "Blog").await;
        let stays = ask(&cx, &team, &production, None).await;
        approve(&cx, &team.owner, &stays.id).await.unwrap();

        let plan = ask(&cx, &team, &production, None).await;
        // Two environments of one project may not share a name.
        let tx = db.begin_write().await.unwrap();
        environments::Entity::delete_many()
            .filter(environments::Column::ProjectId.eq(&blog))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        move_to(&db, &production, &blog).await;
        let error = approve(&cx, &team.owner, &plan.id).await.err().unwrap();
        assert!(error.public_message().contains("changed since"), "{error}");
    })
    .await;
}
