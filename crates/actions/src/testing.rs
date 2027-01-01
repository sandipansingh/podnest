//! Helpers for the tests of every area.

use std::sync::Arc;

use podnest_core::{SecretBox, TestClock, new_id};
use podnest_db::{
    Db,
    entities::{api_keys, members, teams, users},
    sea_orm::{ActiveValue::Set, EntityTrait},
    values::Json,
};
use serde_json::json;

use crate::{Actor, ActorKind, Cx, Features, ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER, Registry, seed};

/// A team with one person of each built-in role, and a key of the owner that may do everything.
pub struct Team {
    pub id: String,
    pub owner: Actor,
    pub admin: Actor,
    pub member: Actor,
    pub key: Actor,
    /// The clock in `Cx`. It starts at the real time and stands still.
    pub clock: Arc<TestClock>,
}

impl Team {
    /// Makes a `Cx` for an empty database, with one team in it.
    pub async fn new(db: Db) -> (Cx, Team) {
        use podnest_core::{Clock, SystemClock};

        let folder = tempfile::tempdir().expect("temporary folder");
        let secrets = SecretBox::load_or_create(&folder.path().join("key")).expect("key");
        let clock = Arc::new(TestClock::new(SystemClock.now_ms()));
        seed(&db).await.expect("built-in roles");
        let cx = Cx {
            db,
            secrets: Arc::new(secrets),
            clock: clock.clone(),
            registry: Arc::new(Registry::collect()),
            features: Features::all_on(),
        };
        let team = Self::add_with_clock(&cx, "team", clock).await;
        let tx = cx.db.begin_write().await.expect("write");
        crate::set_instance_team(&tx, &team.id).await.expect("setting");
        tx.commit().await.expect("commit");
        (cx, team)
    }

    /// Adds another team with its own people. `name` must be new.
    pub async fn add(cx: &Cx, name: &str) -> Team {
        // Its clock is not the one in `cx`; use the first team's to move the time.
        Self::add_with_clock(cx, name, Arc::new(TestClock::new(cx.clock.now_ms()))).await
    }

    async fn add_with_clock(cx: &Cx, name: &str, clock: Arc<TestClock>) -> Team {
        let team_id = new_id("team");
        let tx = cx.db.begin_write().await.expect("write");
        teams::Entity::insert(teams::ActiveModel {
            id: Set(team_id.clone()),
            name: Set(name.to_owned()),
            slug: Set(name.to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .expect("team");

        let mut people = Vec::new();
        for role in [ROLE_OWNER, ROLE_ADMIN, ROLE_MEMBER] {
            let user_id = new_id("usr");
            users::Entity::insert(users::ActiveModel {
                id: Set(user_id.clone()),
                email: Set(format!("{role}@{name}.example")),
                name: Set(role.to_owned()),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .expect("user");
            members::Entity::insert(members::ActiveModel {
                id: Set(new_id("mbr")),
                team_id: Set(team_id.clone()),
                user_id: Set(user_id.clone()),
                role_id: Set(role.to_owned()),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .expect("member");
            people.push(Actor::person(user_id, None));
        }
        let [owner, admin, member] = people.try_into().expect("three people");

        let key_id = new_id("key");
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(key_id.clone()),
            team_id: Set(team_id.clone()),
            user_id: Set(Some(owner.id.clone())),
            name: Set("test".to_owned()),
            token_hash: Set(key_id.clone()),
            permissions: Set(Json(json!(["*"]))),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .expect("key");
        tx.commit().await.expect("commit");
        let key = Actor { kind: ActorKind::ApiKey, id: key_id, ip: None };
        Team { id: team_id, owner, admin, member, key, clock }
    }
}
