//! Changes that hand out permissions, and the team that the install belongs to.

use async_trait::async_trait;
use podnest_actions::{
    Action, Actor, ActorKind, Change, Cx, Outcome, ROLE_ADMIN, ROLE_OWNER, Risk, Target, Undo,
    approve, instance_team, register_action, run, seed, testing::Team, undo,
};
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    Db, WriteTx,
    entities::*,
    kinds::PlanState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, PaginatorTrait, QueryFilter,
    },
    testing::both,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Gives someone another role, the way an area would do it.
#[derive(Serialize, Deserialize)]
struct Give {
    user_id: String,
    role_id: String,
}

register_action!(Give);

impl Give {
    async fn member(&self, tx: &WriteTx) -> Result<members::Model> {
        let member =
            members::Entity::find().filter(members::Column::UserId.eq(&*self.user_id)).one(&**tx);
        member.await?.ok_or_else(|| Error::not_found("member"))
    }
}

#[async_trait]
impl Action for Give {
    const NAME: &'static str = "test.give";
    const PERMISSION: &'static str = "members.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let member = self.member(tx).await?;
        Ok(whole_team(member.team_id, "member"))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = self.target(tx).await?;
        let role = roles::Entity::find_by_id(&*self.role_id).one(&**tx).await?.unwrap();
        let permissions: Vec<String> = serde_json::from_value(role.permissions.0).unwrap();
        Ok(permissions.into_iter().map(|permission| (permission, target.clone())).collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = json!({ "role_id": self.member(tx).await?.role_id });
        Ok(Change { before, after: json!({ "role_id": self.role_id }), warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let member = self.member(tx).await?;
        let args = json!({ "user_id": self.user_id, "role_id": member.role_id });
        let mut member = member.into_active_model();
        member.role_id = Set(self.role_id.clone());
        member.update(&**tx).await?;
        let expects = json!({ "role_id": self.role_id });
        Ok(((), Undo::Run { action: Self::NAME, args, expects }))
    }
}

#[derive(Serialize, Deserialize)]
struct DropTeam {
    id: String,
}

register_action!(DropTeam);

#[async_trait]
impl Action for DropTeam {
    const NAME: &'static str = "test.drop_team";
    const PERMISSION: &'static str = "teams.delete";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(whole_team(self.id.clone(), "team"))
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        Ok(Change::default())
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        teams::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        Ok(((), Undo::Impossible { reason: "It is gone.".to_owned() }))
    }
}

fn whole_team(team_id: String, kind: &'static str) -> Target {
    Target { team_id, project_id: None, environment_id: None, kind, id: None }
}

fn give(to: &Actor, role_id: &str) -> Give {
    Give { user_id: to.id.clone(), role_id: role_id.to_owned() }
}

fn event<T>(outcome: Outcome<T>) -> String {
    match outcome {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn plan<T>(outcome: Outcome<T>) -> String {
    match outcome {
        Outcome::Waiting { plan_id, .. } => plan_id,
        Outcome::Done { .. } => panic!("it was done without approval"),
    }
}

async fn role_of(db: &Db, person: &Actor) -> String {
    let member = members::Entity::find().filter(members::Column::UserId.eq(&*person.id));
    member.one(db.read()).await.unwrap().unwrap().role_id
}

async fn sql(db: &Db, text: &str) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(text).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn nobody_gives_more_than_they_have() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        run(&cx, &team.admin, give(&team.member, ROLE_ADMIN)).await.unwrap();
        let error = run(&cx, &team.admin, give(&team.member, ROLE_OWNER)).await.err().unwrap();
        assert_eq!(error.code(), "forbidden");
        assert_eq!(role_of(&db, &team.member).await, ROLE_ADMIN);
        let refused = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("test.give.refused"))
            .count(db.read())
            .await
            .unwrap();
        assert_eq!(refused, 1);
        run(&cx, &team.owner, give(&team.member, ROLE_OWNER)).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_demoted_owner_cannot_undo_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        run(&cx, &team.owner, give(&team.member, ROLE_OWNER)).await.unwrap();
        let demoted = event(run(&cx, &team.owner, give(&team.member, ROLE_ADMIN)).await.unwrap());
        let error = undo(&cx, &team.member, &demoted).await.err().unwrap();
        assert_eq!(error.code(), "forbidden");
        assert_eq!(role_of(&db, &team.member).await, ROLE_ADMIN);
        undo(&cx, &team.owner, &demoted).await.unwrap();
        assert_eq!(role_of(&db, &team.member).await, ROLE_OWNER);
    })
    .await;
}

#[tokio::test]
async fn whoever_approves_a_plan_needs_them_too() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mcp = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let id = plan(run(&cx, &mcp, give(&team.member, ROLE_OWNER)).await.unwrap());
        let error = approve(&cx, &team.admin, &id).await.err().unwrap();
        assert_eq!(error.code(), "forbidden");
        // The plan is still there for someone who may.
        let row = plans::Entity::find_by_id(&id).one(db.read()).await.unwrap().unwrap();
        assert_eq!(row.state, PlanState::Waiting);

        // Whoever asked must still have them when it is approved.
        sql(&db, r#"UPDATE api_keys SET permissions = '["members.*"]'"#).await;
        let error = approve(&cx, &team.owner, &id).await.err().unwrap();
        assert_eq!(error.code(), "conflict");
        assert_eq!(role_of(&db, &team.member).await, "role_member");

        let error = run(&cx, &mcp, give(&team.member, ROLE_OWNER)).await.err().unwrap();
        assert_eq!(error.code(), "forbidden", "a key cannot even ask for it");
    })
    .await;
}

#[tokio::test]
async fn a_plan_may_delete_its_own_team() {
    both(|db| async move {
        let (cx, _) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let mcp = Actor { kind: ActorKind::Mcp, ..other.key.clone() };
        let id = plan(run(&cx, &mcp, DropTeam { id: other.id.clone() }).await.unwrap());
        approve(&cx, &other.owner, &id).await.unwrap();
        assert!(teams::Entity::find_by_id(&other.id).one(db.read()).await.unwrap().is_none());
        let approved = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("plans.approve"))
            .count(db.read())
            .await
            .unwrap();
        assert_eq!(approved, 1);
    })
    .await;
}

#[tokio::test]
async fn an_install_from_before_gets_its_first_team_saved_once() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        sql(&db, "DELETE FROM settings").await;
        assert!(instance_team(db.read()).await.is_err());
        seed(&db).await.unwrap();
        assert_eq!(instance_team(db.read()).await.unwrap(), team.id);

        // A team with a lower ID, as after a clock that was wrong, takes nothing over.
        let tx = cx.db.begin_write().await.unwrap();
        teams::Entity::insert(teams::ActiveModel {
            id: Set("team_0".to_owned()),
            name: Set("low".to_owned()),
            slug: Set("low".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        seed(&db).await.unwrap();
        assert_eq!(instance_team(db.read()).await.unwrap(), team.id);
    })
    .await;
}

#[tokio::test]
async fn an_install_without_a_team_is_not_set_up() {
    both(|db| async move {
        seed(&db).await.unwrap();
        assert!(instance_team(db.read()).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn an_invite_can_be_for_one_project_and_goes_with_it() {
    both(|db| async move {
        let (_, team) = Team::new(db.clone()).await;
        let tx = db.begin_write().await.unwrap();
        projects::Entity::insert(projects::ActiveModel {
            id: Set("prj_1".to_owned()),
            team_id: Set(team.id.clone()),
            name: Set("Shop".to_owned()),
            slug: Set("shop".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        invites::Entity::insert(invites::ActiveModel {
            id: Set(new_id("inv")),
            team_id: Set(team.id.clone()),
            email: Set("a@b.example".to_owned()),
            role_id: Set(ROLE_ADMIN.to_owned()),
            project_id: Set(Some("prj_1".to_owned())),
            token_hash: Set("hash".to_owned()),
            expires_at: Set(1),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        projects::Entity::delete_by_id("prj_1").exec(&*tx).await.unwrap();
        assert_eq!(invites::Entity::find().count(&*tx).await.unwrap(), 0);
        tx.commit().await.unwrap();
    })
    .await;
}
