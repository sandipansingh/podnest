//! A team where everyone needs two-factor codes.

mod common;

use common::{Reply, Web, request};
use podnest_actions::{
    Actor, ActorKind, Outcome, ROLE_OWNER, areas::two_factor::team::RequireTwoFactor, run,
    testing::Team,
};
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{linked_accounts, members, sessions, settings, users},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use serde_json::{Value, json};

/// As if the person had set their codes up, or had switched them off again.
async fn codes(db: &Db, person: &Actor, on: bool) {
    let tx = db.begin_write().await.unwrap();
    users::Entity::update_many()
        .col_expr(users::Column::TotpSealed, Expr::value(on.then_some("sealed")))
        .filter(users::Column::Id.eq(&person.id))
        .exec(&*tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn join(db: &Db, team: &Team, person: &Actor, role: &str) {
    let tx = db.begin_write().await.unwrap();
    members::Entity::insert(members::ActiveModel {
        id: Set(new_id("mbr")),
        team_id: Set(team.id.clone()),
        user_id: Set(person.id.clone()),
        role_id: Set(role.to_owned()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn with_key(web: &Web, token: &str, line: &str) -> Reply {
    let mut request = request("", line, Value::Null);
    let header = format!("Bearer {token}").parse().unwrap();
    request.headers_mut().insert("authorization", header);
    web.send(request).await
}

async fn require(web: &Web, team: &Team, cookie: &str, on: bool) -> Reply {
    let line = format!("PUT /teams/{}/two-factor", team.id);
    web.call(cookie, &line, json!({ "required": on })).await
}

/// A team that requires codes, and whose Owner has them.
async fn strict(db: Db) -> (Web, Team, String) {
    let (web, team) = Web::with_team(db.clone()).await;
    codes(&db, &team.owner, true).await;
    let owner = web.session(&team.owner).await;
    require(&web, &team, &owner, true).await.is(200);
    (web, team, owner)
}

#[tokio::test]
async fn only_an_owner_with_codes_switches_it_on() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let message = require(&web, &team, &owner, true).await.fails(409, "conflict");
        assert!(message.contains("your own account"), "{message}");
        // Another Owner who has them does not help the one who would lose their access.
        let second = Team::add(&web.cx, "other").await.owner;
        join(&db, &team, &second, ROLE_OWNER).await;
        codes(&db, &second, true).await;
        require(&web, &team, &owner, true).await.fails(409, "conflict");

        codes(&db, &team.admin, true).await;
        let admin = web.session(&team.admin).await;
        require(&web, &team, &admin, true).await.fails(403, "forbidden");
        codes(&db, &team.owner, true).await;
        require(&web, &team, &owner, true).await.is(200);
        require(&web, &team, &admin, false).await.fails(403, "forbidden");
        require(&web, &team, &owner, false).await.is(200);
        assert_eq!(settings::Entity::find().all(db.read()).await.unwrap().len(), 1);
    })
    .await;
}

/// Also when no person asks, such as an API key or the undo of an older change.
#[tokio::test]
async fn it_needs_an_owner_who_has_codes() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let on = || RequireTwoFactor { team_id: team.id.clone(), required: true };
        codes(&db, &team.admin, true).await;
        let refused = run(&web.cx, &team.key, on()).await.unwrap_err();
        assert_eq!(refused.code(), "conflict", "{refused}");
        codes(&db, &team.owner, true).await;
        // An AI only proposes it, in both directions.
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        assert!(matches!(run(&web.cx, &ai, on()).await.unwrap(), Outcome::Waiting { .. }));
        run(&web.cx, &team.key, on()).await.unwrap();
        let off = RequireTwoFactor { required: false, ..on() };
        assert!(matches!(run(&web.cx, &ai, off).await.unwrap(), Outcome::Waiting { .. }));
    })
    .await;
}

#[tokio::test]
async fn whoever_has_no_codes_reaches_nothing_of_the_team() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        join(&db, &other, &team.admin, ROLE_OWNER).await;
        let owner = web.session(&team.owner).await;
        let admin = web.session(&team.admin).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let theirs = web.new_project(&admin, &other, "Blog").await;
        let mut keys = Vec::new();
        for id in [&team.id, &other.id] {
            let new = json!({ "team_id": id, "name": "CI", "permissions": ["projects.read"] });
            let made = web.call(&admin, "POST /api-keys", new).await.is(200);
            keys.push(made["token"].as_str().unwrap().to_owned());
        }
        codes(&db, &team.owner, true).await;
        require(&web, &team, &owner, true).await.is(200);

        // The sessions and keys from before count no longer.
        let line = format!("/projects/{project}");
        web.call(&admin, &format!("GET {line}"), Value::Null).await.fails(404, "not_found");
        let rename = json!({ "name": "Mine" });
        web.call(&admin, &format!("PATCH {line}"), rename).await.fails(404, "not_found");
        web.call(&admin, &format!("DELETE {line}"), Value::Null).await.fails(404, "not_found");
        let list = web.call(&admin, "GET /projects", Value::Null).await;
        assert!(!list.text.contains("Shop") && list.text.contains("Blog"), "{}", list.text);
        let teams = web.call(&admin, "GET /members", Value::Null).await.text;
        assert!(!teams.contains(&team.id), "{teams}");
        let new = json!({ "team_id": team.id, "name": "CI", "permissions": ["projects.read"] });
        web.call(&admin, "POST /api-keys", new).await.fails(404, "not_found");
        with_key(&web, &keys[0], "GET /projects").await.fails(401, "signed_out");
        // Their other team has nothing to do with it.
        let line = format!("GET /projects/{theirs}");
        web.call(&admin, &line, Value::Null).await.is(200);
        with_key(&web, &keys[1], &line).await.is(200);

        // Their own page says why.
        let me = web.call(&admin, "GET /me", Value::Null).await.is(200);
        let of = |id: &str| {
            let teams = me["teams"].as_array().unwrap();
            teams.iter().find(|found| found["id"] == id).unwrap().clone()
        };
        assert_eq!(of(&team.id)["needs_two_factor"], true);
        assert_eq!(of(&team.id)["permissions"], json!([]));
        assert_eq!(of(&other.id)["needs_two_factor"], false);
        assert_ne!(of(&other.id)["permissions"], json!([]));

        // The Owner goes on, and sees who is missing.
        let who = format!("GET /teams/{}/two-factor", team.id);
        let seen = web.call(&owner, &who, Value::Null).await.is(200);
        assert_eq!(seen["required"], true);
        assert_eq!(seen["without_codes"].as_array().unwrap().len(), 2, "{seen}");
        web.call(&admin, &who, Value::Null).await.fails(404, "not_found");

        codes(&db, &team.admin, true).await;
        web.call(&admin, &format!("GET /projects/{project}"), Value::Null).await.is(200);
        with_key(&web, &keys[0], "GET /projects").await.is(200);
        let seen = web.call(&admin, &who, Value::Null).await.is(200);
        assert_eq!(seen["required"], true);
        assert_eq!(seen["without_codes"], json!([]), "only an Owner sees the names");
    })
    .await;
}

#[tokio::test]
async fn undo_switches_it_off_again() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        codes(&db, &team.owner, true).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let done = require(&web, &team, &owner, true).await.is(200);
        let line = format!("GET /teams/{}", team.id);
        web.call(&member, &line, Value::Null).await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        web.call(&member, &line, Value::Null).await.is(200);
    })
    .await;
}

/// A company login did not ask for a code until now, so it has to be done again.
#[tokio::test]
async fn it_ends_the_sessions_of_company_accounts() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        for person in [&team.owner, &team.admin] {
            codes(&db, person, true).await;
        }
        let tx = db.begin_write().await.unwrap();
        for (person, provider) in [(&team.admin, "sso:sso_1"), (&team.member, "with:gitlab:x")] {
            linked_accounts::Entity::insert(linked_accounts::ActiveModel {
                id: Set(new_id("lnk")),
                user_id: Set(person.id.clone()),
                provider: Set(provider.to_owned()),
                subject: Set(person.id.clone()),
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        let owner = web.session(&team.owner).await;
        for person in [&team.admin, &team.member] {
            web.session(person).await;
        }
        require(&web, &team, &owner, true).await.is(200);
        let left = sessions::Entity::find().all(db.read()).await.unwrap();
        let left: Vec<_> = left.iter().map(|session| &session.user_id).collect();
        assert!(!left.contains(&&team.admin.id), "{left:?}");
        assert!(left.contains(&&team.owner.id) && left.contains(&&team.member.id), "{left:?}");
    })
    .await;
}

#[tokio::test]
async fn a_deleted_team_leaves_nothing_behind() {
    both(|db| async move {
        let (web, _, _) = strict(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        codes(&db, &other.owner, true).await;
        let on = RequireTwoFactor { team_id: other.id.clone(), required: true };
        run(&web.cx, &other.owner, on).await.unwrap();
        let count = async || settings::Entity::find().all(db.read()).await.unwrap().len();
        let before = count().await;
        web.call(
            &web.session(&other.owner).await,
            &format!("GET /teams/{}", other.id),
            Value::Null,
        )
        .await
        .is(200);
        let delete = podnest_actions::areas::teams::DeleteTeam { id: other.id.clone() };
        run(&web.cx, &other.owner, delete).await.unwrap();
        assert_eq!(count().await, before - 1);
    })
    .await;
}
