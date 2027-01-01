use std::fmt::Debug;

use crate::{
    Actor, ActorKind, Cx, Outcome, ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER, Ref,
    areas::{
        deploys::ENDING,
        environments::{CreateEnvironment, DeleteEnvironment},
        projects::{CreateProject, DeleteProject},
        services::{ChangeService, CreateService, DeleteService},
        teams::{
            ChangeTeam, CreateTeam, DeleteTeam,
            invites::{self, CreateInvite, DeleteInvite},
            keeps_an_owner,
            limits::{self, Amounts, ChangeLimit, CreateLimit, DeleteLimit, NewAmounts},
            members::{AddMember, ChangeMember, Membership, RemoveMember},
            roles::{ChangeRole, CreateRole, DeleteRole},
        },
    },
    run,
    testing::Team,
    undo,
};
use podnest_core::{Error, new_id};
use podnest_db::{
    Db,
    entities::*,
    kinds::{DeployState, DeployTrigger, EnvironmentKind, ScopeType, ServiceKind},
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter,
    },
    testing::both,
};
use serde_json::{Value, json};

/// Makes a change and returns the ID of its record.
#[track_caller]
fn event<T>(outcome: Result<Outcome<T>, Error>) -> String {
    match outcome.unwrap() {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

#[track_caller]
fn id(outcome: Result<Outcome<Ref>, Error>) -> String {
    match outcome.unwrap() {
        Outcome::Done { value, .. } => value.id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

#[track_caller]
fn refused<T: Debug>(result: Result<Outcome<T>, Error>, code: &str) {
    match result {
        Err(error) => assert_eq!(error.code(), code, "{error}"),
        Ok(done) => panic!("it was not refused: {done:?}"),
    }
}

async fn member_of(db: &Db, team_id: &str, person: &Actor) -> members::Model {
    let row = members::Entity::find()
        .filter(members::Column::TeamId.eq(team_id))
        .filter(members::Column::UserId.eq(&*person.id));
    row.one(db.read()).await.unwrap().unwrap()
}

async fn sql(db: &Db, text: &str) {
    let tx = db.begin_write().await.unwrap();
    tx.execute_unprepared(text).await.unwrap();
    tx.commit().await.unwrap();
}

async fn project(cx: &Cx, team: &Team, name: &str) -> (String, String) {
    let project = CreateProject::new(&team.id, name);
    let Outcome::Done { value, .. } = run(cx, &team.owner, project).await.unwrap() else {
        panic!("it waits")
    };
    let environment = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(&*value.id))
        .filter(environments::Column::Kind.eq(EnvironmentKind::Production))
        .one(cx.db.read())
        .await
        .unwrap();
    (value.id, environment.unwrap().id)
}

fn role(team: &Team, name: &str, permissions: &[&str]) -> CreateRole {
    let permissions = permissions.iter().map(|permission| permission.to_string()).collect();
    CreateRole::new(&team.id, name, permissions)
}

fn change_role(member: &members::Model, role_id: &str) -> ChangeMember {
    ChangeMember { role_id: Some(role_id.to_owned()), ..ChangeMember::new(&member.id) }
}

// Teams

#[tokio::test]
async fn only_the_owner_of_the_install_makes_teams() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let new = |owner: &Actor| CreateTeam::new("Client", &owner.id);
        refused(run(&cx, &team.member, new(&team.member)).await, "forbidden");
        refused(run(&cx, &team.admin, new(&team.admin)).await, "forbidden");
        refused(run(&cx, &other.owner, new(&other.owner)).await, "not_found");

        let made = run(&cx, &team.owner, new(&team.owner)).await;
        let Outcome::Done { value, audit_event_id } = made.unwrap() else { panic!("it waits") };
        assert_eq!(member_of(&db, &value.id, &team.owner).await.role_id, ROLE_OWNER);
        let second = id(run(&cx, &team.owner, new(&team.owner)).await);
        let second = teams::Entity::find_by_id(second).one(db.read()).await.unwrap().unwrap();
        assert_eq!(second.slug, "client-2");

        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert!(teams::Entity::find_by_id(&value.id).one(db.read()).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn the_first_team_cannot_be_deleted() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        refused(run(&cx, &team.owner, DeleteTeam { id: team.id.clone() }).await, "conflict");
        refused(run(&cx, &team.admin, DeleteTeam { id: team.id.clone() }).await, "forbidden");
        let system = Actor::system("test");
        refused(run(&cx, &system, DeleteTeam { id: team.id.clone() }).await, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_team_is_deleted_only_without_projects_and_servers() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let delete = || DeleteTeam { id: other.id.clone() };
        let (project_id, _) = project(&cx, &other, "Shop").await;
        refused(run(&cx, &other.owner, delete()).await, "conflict");
        // Also not while they are in the bin, because they can still come back.
        run(&cx, &other.owner, DeleteProject { id: project_id }).await.unwrap();
        refused(run(&cx, &other.owner, delete()).await, "conflict");
        sql(&db, "DELETE FROM environments").await;
        sql(&db, "DELETE FROM projects").await;
        sql(
            &db,
            &format!(
                "INSERT INTO servers (id, team_id, name, kind, status) \
                 VALUES ('srv_x', '{}', 'x', 'ssh', 'ok')",
                other.id
            ),
        )
        .await;
        refused(run(&cx, &other.owner, delete()).await, "conflict");
        sql(&db, "DELETE FROM servers WHERE id = 'srv_x'").await;

        refused(run(&cx, &team.owner, delete()).await, "not_found");
        refused(run(&cx, &other.admin, delete()).await, "forbidden");
        let limit = CreateLimit::new(ScopeType::Team, &other.id, Amounts::memory(1024));
        run(&cx, &team.owner, limit).await.unwrap();
        run(&cx, &other.owner, delete()).await.unwrap();
        assert_eq!(podnest_db::entities::limits::Entity::find().count(db.read()).await.unwrap(), 0);
        assert_eq!(members::Entity::find().count(db.read()).await.unwrap(), 3);
    })
    .await;
}

#[tokio::test]
async fn a_team_is_changed_by_its_owner_and_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let logo = "data:image/png;base64,iVBORw0KGgo=";
        let edit = || ChangeTeam {
            name: Some("New name".to_owned()),
            logo: Some(Some(logo.to_owned())),
            colors: Some(Some(json!({ "accent": "#0a0B0c" }))),
            ..ChangeTeam::new(&team.id)
        };
        refused(run(&cx, &team.admin, edit()).await, "forbidden");
        let changed = event(run(&cx, &team.owner, edit()).await);
        let row =
            || async { teams::Entity::find_by_id(&team.id).one(db.read()).await.unwrap().unwrap() };
        let now = row().await;
        assert_eq!((&*now.name, now.logo.as_deref()), ("New name", Some(logo)));
        assert_eq!(now.colors.unwrap().0, json!({ "accent": "#0a0B0c" }));
        // The picture itself would only fill the audit log.
        let record = audit_events::Entity::find_by_id(&changed).one(db.read()).await.unwrap();
        assert!(!record.unwrap().after.unwrap().0.to_string().contains("iVBORw0KGgo"));

        undo(&cx, &team.owner, &changed).await.unwrap();
        let now = row().await;
        assert_eq!((&*now.name, now.logo, now.colors), ("team", None, None));

        for wrong in [
            "https://example.com/a.png",
            "data:text/html;base64,aGk=",
            "data:image/png;base64,<",
            // Says that it is a picture, but is not.
            "data:image/png;base64,aGVsbG8=",
            "data:image/jpeg;base64,iVBORw0KGgo=",
            "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=",
        ] {
            let logo = Some(Some(wrong.to_owned()));
            let edit = ChangeTeam { logo, ..ChangeTeam::new(&team.id) };
            refused(run(&cx, &team.owner, edit).await, "invalid");
        }
        for wrong in [json!("red"), json!({ "accent": "red" }), json!({ "accent": "#fff;}" })] {
            let edit = ChangeTeam { colors: Some(Some(wrong)), ..ChangeTeam::new(&team.id) };
            refused(run(&cx, &team.owner, edit).await, "invalid");
        }
    })
    .await;
}

#[tokio::test]
async fn company_login_is_required_only_when_there_is_one() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let edit = || ChangeTeam { require_sso: Some(true), ..ChangeTeam::new(&team.id) };
        refused(run(&cx, &team.owner, edit()).await, "conflict");
        sql(
            &db,
            &format!(
                "INSERT INTO sso_connections (id, team_id, kind, name, settings_sealed) \
                 VALUES ('sso_1', '{}', 'oidc', 'x', 'x')",
                team.id
            ),
        )
        .await;
        run(&cx, &team.owner, edit()).await.unwrap();
    })
    .await;
}

// Members

#[tokio::test]
async fn an_admin_changes_people_but_not_owners() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let member = member_of(&db, &team.id, &team.member).await;
        let owner = member_of(&db, &team.id, &team.owner).await;
        refused(run(&cx, &team.member, change_role(&member, ROLE_ADMIN)).await, "forbidden");
        refused(run(&cx, &team.member, RemoveMember::new(&member.id)).await, "forbidden");
        refused(run(&cx, &team.admin, change_role(&member, ROLE_OWNER)).await, "forbidden");
        run(&cx, &team.owner, change_role(&member, ROLE_OWNER)).await.unwrap();
        refused(run(&cx, &team.admin, change_role(&owner, ROLE_MEMBER)).await, "forbidden");
        refused(run(&cx, &team.admin, RemoveMember::new(&owner.id)).await, "forbidden");
        run(&cx, &team.owner, change_role(&member, ROLE_MEMBER)).await.unwrap();

        let changed = event(run(&cx, &team.admin, change_role(&member, ROLE_ADMIN)).await);
        assert_eq!(member_of(&db, &team.id, &team.member).await.role_id, ROLE_ADMIN);
        undo(&cx, &team.admin, &changed).await.unwrap();
        assert_eq!(member_of(&db, &team.id, &team.member).await.role_id, ROLE_MEMBER);
    })
    .await;
}

#[tokio::test]
async fn a_team_keeps_an_owner() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (project_id, _) = project(&cx, &team, "Shop").await;
        let owner = member_of(&db, &team.id, &team.owner).await;
        let for_project =
            ChangeMember { project_id: Some(Some(project_id)), ..ChangeMember::new(&owner.id) };
        refused(run(&cx, &team.owner, change_role(&owner, ROLE_ADMIN)).await, "conflict");
        refused(run(&cx, &team.owner, for_project).await, "conflict");
        refused(run(&cx, &team.owner, RemoveMember::new(&owner.id)).await, "conflict");

        // Someone who is switched off cannot look after the team.
        let member = member_of(&db, &team.id, &team.member).await;
        run(&cx, &team.owner, change_role(&member, ROLE_OWNER)).await.unwrap();
        sql(&db, &format!("UPDATE users SET disabled_at = 1 WHERE id = '{}'", team.member.id))
            .await;
        refused(run(&cx, &team.owner, RemoveMember::new(&owner.id)).await, "conflict");
        sql(&db, "UPDATE users SET disabled_at = NULL").await;
        run(&cx, &team.owner, RemoveMember::new(&owner.id)).await.unwrap();

        let tx = db.begin_write().await.unwrap();
        keeps_an_owner(&tx, &team.id).await.unwrap();
        members::Entity::delete_many().exec(&*tx).await.unwrap();
        assert_eq!(keeps_an_owner(&tx, &team.id).await.unwrap_err().code(), "conflict");
    })
    .await;
}

#[tokio::test]
async fn removing_someone_ends_their_keys_for_good() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        for (id, team_id) in [("key_a", &team.id), ("key_b", &other.id)] {
            sql(
                &db,
                &format!(
                    "INSERT INTO api_keys (id, team_id, user_id, name, token_hash, permissions) \
                     VALUES ('{id}', '{team_id}', '{}', 'x', '{id}', '[]')",
                    team.member.id
                ),
            )
            .await;
        }
        let member = member_of(&db, &team.id, &team.member).await;
        let removed = event(run(&cx, &team.admin, RemoveMember::new(&member.id)).await);
        let keys = || async {
            let keys = api_keys::Entity::find()
                .filter(api_keys::Column::UserId.eq(&*team.member.id))
                .all(db.read());
            keys.await.unwrap().into_iter().map(|key| key.id).collect::<Vec<_>>()
        };
        assert_eq!(keys().await, ["key_b"]);
        undo(&cx, &team.admin, &removed).await.unwrap();
        assert_eq!(member_of(&db, &team.id, &team.member).await, member);
        assert_eq!(keys().await, ["key_b"]);
    })
    .await;
}

#[tokio::test]
async fn an_admin_of_one_project_stays_in_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (shop, shop_env) = project(&cx, &team, "Shop").await;
        let (blog, blog_env) = project(&cx, &team, "Blog").await;
        let admin = member_of(&db, &team.id, &team.admin).await;
        let narrow =
            ChangeMember { project_id: Some(Some(shop.clone())), ..ChangeMember::new(&admin.id) };
        run(&cx, &team.owner, narrow).await.unwrap();

        let add = |project_id: Option<&str>, environment_id: Option<&str>| {
            AddMember(Membership {
                project_id: project_id.map(str::to_owned),
                environment_id: environment_id.map(str::to_owned),
                ..Membership::new(&team.id, &team.member.id, ROLE_ADMIN)
            })
        };
        refused(run(&cx, &team.admin, add(None, None)).await, "forbidden");
        refused(run(&cx, &team.admin, add(Some(&blog), None)).await, "forbidden");
        refused(run(&cx, &team.admin, add(Some(&shop), Some(&blog_env))).await, "not_found");
        refused(run(&cx, &team.admin, add(None, Some(&shop_env))).await, "forbidden");
        refused(run(&cx, &team.owner, add(None, Some(&shop_env))).await, "invalid");
        let added = id(run(&cx, &team.admin, add(Some(&shop), Some(&shop_env))).await);
        refused(run(&cx, &team.admin, add(Some(&shop), Some(&shop_env))).await, "conflict");

        // Making a role wider needs the rights there as well.
        let widen =
            |to: Option<String>| ChangeMember { project_id: Some(to), ..ChangeMember::new(&added) };
        refused(run(&cx, &team.admin, widen(None)).await, "forbidden");
        refused(run(&cx, &team.admin, widen(Some(blog.clone()))).await, "forbidden");
        run(&cx, &team.admin, widen(Some(shop.clone()))).await.unwrap();
        let row = members::Entity::find_by_id(&added).one(db.read()).await.unwrap().unwrap();
        assert_eq!((row.project_id, row.environment_id), (Some(shop), None));
    })
    .await;
}

#[tokio::test]
async fn only_people_of_the_team_get_another_role_in_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let (project_id, _) = project(&cx, &team, "Shop").await;
        for user_id in [&*other.member.id, "usr_none"] {
            let project_id = Some(project_id.clone());
            let new = Membership { project_id, ..Membership::new(&team.id, user_id, ROLE_MEMBER) };
            refused(run(&cx, &team.owner, AddMember(new)).await, "conflict");
        }
        let foreign = member_of(&db, &other.id, &other.member).await;
        refused(run(&cx, &team.owner, RemoveMember::new(&foreign.id)).await, "not_found");
        refused(run(&cx, &team.owner, change_role(&foreign, ROLE_ADMIN)).await, "not_found");
    })
    .await;
}

// Roles

#[tokio::test]
async fn a_role_holds_only_what_its_maker_has() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        refused(run(&cx, &team.admin, role(&team, "Mine", &["projects.read"])).await, "forbidden");
        // Someone who may make roles, but not much else.
        let maker = id(run(
            &cx,
            &team.owner,
            role(&team, "Maker", &["roles.*", "members.*", "projects.*", "*.read"]),
        )
        .await);
        let member = member_of(&db, &team.id, &team.member).await;
        run(&cx, &team.owner, change_role(&member, &maker)).await.unwrap();

        for more in ["*", "*.*", "settings.update", "deploys.*", "*.delete", "logs.*"] {
            refused(run(&cx, &team.member, role(&team, "More", &[more])).await, "forbidden");
        }
        let fine = role(&team, "Fine", &["projects.delete", "logs.read"]);
        let fine = id(run(&cx, &team.member, fine).await);
        let edit = |permissions: &[&str]| ChangeRole {
            permissions: Some(permissions.iter().map(|text| text.to_string()).collect()),
            ..ChangeRole::new(&fine)
        };
        refused(
            run(&cx, &team.member, edit(&["env_vars.read", "domains.delete"])).await,
            "forbidden",
        );
        run(&cx, &team.owner, edit(&["domains.delete"])).await.unwrap();
        // Nor may they change a role that can do more than they can.
        refused(run(&cx, &team.member, edit(&["projects.read"])).await, "forbidden");
        refused(run(&cx, &team.member, change_role(&member, ROLE_OWNER)).await, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn built_in_roles_and_wrong_ones_are_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let owner = &team.owner;
        let edit = ChangeRole { name: Some("Boss".to_owned()), ..ChangeRole::new(ROLE_MEMBER) };
        refused(run(&cx, owner, edit).await, "conflict");
        refused(run(&cx, owner, DeleteRole { id: ROLE_MEMBER.to_owned() }).await, "conflict");
        for wrong in
            ["", "projects", "projects.", "Projects.read", "a.b.c", "me.update", "a b.read"]
        {
            refused(run(&cx, owner, role(&team, "Wrong", &[wrong])).await, "invalid");
        }
        refused(run(&cx, owner, role(&team, "owner", &["projects.read"])).await, "conflict");
        run(&cx, owner, role(&team, "Tester", &["projects.read"])).await.unwrap();
        refused(run(&cx, owner, role(&team, "Tester", &["projects.read"])).await, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_role_in_use_stays_and_an_unused_one_comes_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let made = id(run(&cx, &team.owner, role(&team, "Tester", &["projects.read"])).await);
        let member = member_of(&db, &team.id, &team.member).await;
        let foreign = member_of(&db, &other.id, &other.member).await;
        refused(run(&cx, &other.owner, change_role(&foreign, &made)).await, "not_found");
        run(&cx, &team.owner, change_role(&member, &made)).await.unwrap();
        let delete = || DeleteRole { id: made.clone() };
        refused(run(&cx, &team.owner, delete()).await, "conflict");
        refused(run(&cx, &other.owner, delete()).await, "not_found");
        run(&cx, &team.owner, change_role(&member, ROLE_MEMBER)).await.unwrap();
        run(&cx, &team.owner, invite(&team, "a@b.example", &made)).await.unwrap();
        refused(run(&cx, &team.owner, delete()).await, "conflict");
        sql(&db, "DELETE FROM invites").await;

        let deleted = event(run(&cx, &team.owner, delete()).await);
        undo(&cx, &team.owner, &deleted).await.unwrap();
        let back = roles::Entity::find_by_id(&made).one(db.read()).await.unwrap().unwrap();
        assert_eq!((&*back.name, back.permissions.0), ("Tester", json!(["projects.read"])));
    })
    .await;
}

// Invites

fn invite(team: &Team, email: &str, role_id: &str) -> CreateInvite {
    let hash = format!("hash of {email} {role_id}");
    CreateInvite::new(&team.id, email, role_id, "https://x.example/invite?token=abc", hash)
}

#[tokio::test]
async fn an_invite_gives_no_more_than_the_inviter_has() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let email = "new@b.example";
        refused(run(&cx, &team.member, invite(&team, email, ROLE_MEMBER)).await, "forbidden");
        refused(run(&cx, &team.admin, invite(&team, email, ROLE_OWNER)).await, "forbidden");
        let Outcome::Done { value, audit_event_id } =
            run(&cx, &team.admin, invite(&team, email, ROLE_ADMIN)).await.unwrap()
        else {
            panic!("it waits")
        };
        assert_eq!(value.url, "https://x.example/invite?token=abc");
        let record = audit_events::Entity::find_by_id(&audit_event_id).one(db.read());
        let record = format!("{:?}", record.await.unwrap());
        assert!(record.contains(email) && !record.contains("token=abc"), "{record}");
        undo(&cx, &team.admin, &audit_event_id).await.unwrap();
        assert_eq!(
            podnest_db::entities::invites::Entity::find().count(db.read()).await.unwrap(),
            0
        );

        let someone = "role_member@team.example";
        refused(run(&cx, &team.admin, invite(&team, someone, ROLE_ADMIN)).await, "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_ai_cannot_invite_by_itself() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let mcp = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let outcome = run(&cx, &mcp, invite(&team, "a@b.example", ROLE_MEMBER)).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }));
        let member = member_of(&db, &team.id, &team.member).await;
        let outcome = run(&cx, &mcp, change_role(&member, ROLE_OWNER)).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }));
    })
    .await;
}

#[tokio::test]
async fn an_invite_works_once_and_for_a_week() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (project_id, _) = project(&cx, &team, "Shop").await;
        let email = "new@b.example";
        run(&cx, &team.owner, invite(&team, email, ROLE_OWNER)).await.unwrap();
        // A second one takes the place of the first.
        let mut second = invite(&team, email, ROLE_MEMBER);
        second.project_id = Some(project_id.clone());
        let mut third = invite(&team, email, ROLE_ADMIN);
        third.project_id = Some(project_id.clone());
        run(&cx, &team.owner, second).await.unwrap();
        run(&cx, &team.owner, third).await.unwrap();
        let hash = format!("hash of {email} {ROLE_ADMIN}");
        let now = cx.clock.now_ms();
        let find = |hash: String, now: i64| {
            let db = db.clone();
            async move { invites::find_open(db.read(), &hash, now).await.unwrap() }
        };
        assert!(find(format!("hash of {email} {ROLE_MEMBER}"), now).await.is_none());
        assert!(find(format!("hash of {email} {ROLE_OWNER}"), now).await.is_some());
        assert!(find(hash.clone(), now + 7 * 24 * 3600 * 1000).await.is_none());

        let user_id = new_id("usr");
        let tx = db.begin_write().await.unwrap();
        users::Entity::insert(users::ActiveModel {
            id: Set(user_id.clone()),
            email: Set(email.to_owned()),
            name: Set("New".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let actor = Actor::person(&user_id, None);
        let member_id = invites::accept(&tx, &actor, &hash, now).await.unwrap();
        assert_eq!(invites::accept(&tx, &actor, &hash, now).await.unwrap_err().code(), "not_found");
        tx.commit().await.unwrap();
        let row = members::Entity::find_by_id(&member_id).one(db.read()).await.unwrap().unwrap();
        assert_eq!((&*row.role_id, row.project_id), (ROLE_ADMIN, Some(project_id)));
        let used = podnest_db::entities::invites::Entity::find()
            .filter(podnest_db::entities::invites::Column::TokenHash.eq(&*hash));
        let used = used.one(db.read()).await.unwrap().unwrap();
        assert_eq!(used.used_at, Some(now));
        refused(run(&cx, &team.owner, DeleteInvite { id: used.id }).await, "not_found");
        let record = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("invites.accept"))
            .count(db.read())
            .await
            .unwrap();
        assert_eq!(record, 1);
    })
    .await;
}

// Limits

#[tokio::test]
async fn nobody_raises_the_limit_of_their_own_team() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let (project_id, _) = project(&cx, &other, "Shop").await;
        let limit = |scope, id: &str, memory| CreateLimit::new(scope, id, Amounts::memory(memory));
        let of_team = || limit(ScopeType::Team, &other.id, 1024);
        refused(run(&cx, &other.owner, of_team()).await, "not_found");
        refused(run(&cx, &team.admin, of_team()).await, "forbidden");
        let made = id(run(&cx, &team.owner, of_team()).await);
        refused(run(&cx, &team.owner, of_team()).await, "conflict");
        let raise = || ChangeLimit {
            id: made.clone(),
            amounts: NewAmounts { memory_mb: Some(Some(4096)), ..Default::default() },
        };
        refused(run(&cx, &other.owner, raise()).await, "not_found");
        refused(run(&cx, &other.owner, DeleteLimit { id: made.clone() }).await, "not_found");
        let raised = event(run(&cx, &team.owner, raise()).await);
        undo(&cx, &team.owner, &raised).await.unwrap();
        let row = podnest_db::entities::limits::Entity::find_by_id(&made)
            .one(db.read())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.memory_mb, Some(1024));

        // Inside a team its Owner decides, and an Admin does not.
        let of_project = || limit(ScopeType::Project, &project_id, 512);
        refused(run(&cx, &other.admin, of_project()).await, "forbidden");
        refused(run(&cx, &team.owner, of_project()).await, "not_found");
        run(&cx, &other.owner, of_project()).await.unwrap();

        let deleted = event(run(&cx, &team.owner, DeleteLimit { id: made.clone() }).await);
        undo(&cx, &team.owner, &deleted).await.unwrap();
        assert_eq!(podnest_db::entities::limits::Entity::find().count(db.read()).await.unwrap(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_limit_without_sense_is_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        for amounts in [
            Amounts::default(),
            Amounts::memory(0),
            Amounts::memory(-5),
            Amounts { cpu_milli: Some(0), ..Amounts::default() },
            Amounts { services_max: Some(-1), ..Amounts::default() },
            // Nothing measures it yet, so it would only look like a limit.
            Amounts { disk_mb: Some(10), ..Amounts::default() },
        ] {
            let limit = CreateLimit::new(ScopeType::Team, &team.id, amounts);
            refused(run(&cx, &team.owner, limit).await, "invalid");
        }
        let nowhere = CreateLimit::new(ScopeType::Team, "team_none", Amounts::memory(5));
        refused(run(&cx, &team.owner, nowhere).await, "not_found");
    })
    .await;
}

#[tokio::test]
async fn limits_count_everything_below_them() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (project_id, environment_id) = project(&cx, &team, "Shop").await;
        let (_, blog) = project(&cx, &team, "Blog").await;
        let add = async |environment_id: &str, settings: Value| {
            let mut new = CreateService::new(environment_id, ServiceKind::App, "app");
            new.settings = serde_json::from_value(settings).unwrap();
            id(run(&cx, &team.owner, new).await)
        };
        // 512 MB, the default of an app, and 256 MB.
        add(&environment_id, json!({})).await;
        add(&blog, json!({ "memory_mb": 256, "cpu_milli": 500 })).await;
        let holds = async || {
            let tx = cx.db.begin_write().await.unwrap();
            limits::hold(&tx, &environment_id, None).await
        };
        holds().await.unwrap();
        let set = async |scope, scope_id: &str, amounts| {
            sql(&db, "DELETE FROM limits").await;
            run(&cx, &team.owner, CreateLimit::new(scope, scope_id, amounts)).await.unwrap();
        };
        set(ScopeType::Team, &team.id, Amounts::memory(768)).await;
        holds().await.unwrap();
        set(ScopeType::Team, &team.id, Amounts::memory(767)).await;
        let error = holds().await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        assert!(error.to_string().contains("767 MB"), "{error}");
        set(ScopeType::Project, &project_id, Amounts::memory(512)).await;
        holds().await.unwrap();
        set(ScopeType::Environment, &environment_id, Amounts::memory(511)).await;
        assert!(holds().await.is_err());

        let services = |most| Amounts { services_max: Some(most), ..Amounts::default() };
        set(ScopeType::Team, &team.id, services(2)).await;
        holds().await.unwrap();
        set(ScopeType::Team, &team.id, services(1)).await;
        assert!(holds().await.is_err());

        // An app without a processor limit may take everything, so it does not fit in one.
        let cpu = Amounts { cpu_milli: Some(8000), ..Amounts::default() };
        set(ScopeType::Environment, &environment_id, cpu).await;
        assert!(holds().await.is_err());
        set(ScopeType::Environment, &blog, cpu).await;
        holds().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_old_version_that_finishes_its_work_counts_too() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (_, environment_id) = project(&cx, &team, "Shop").await;
        let app = async |name: &str| {
            let mut new = CreateService::new(&environment_id, ServiceKind::App, name);
            new.settings = serde_json::from_value(json!({ "memory_mb": 300 })).unwrap();
            let id = id(run(&cx, &team.owner, new).await);
            services::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap()
        };
        let old = async |service: &services::Model, number: i64| {
            let id = format!("dep_{}_{number}", service.id);
            let tx = db.begin_write().await.unwrap();
            let row = deploys::ActiveModel {
                id: Set(id.clone()),
                service_id: Set(service.id.clone()),
                number: Set(number),
                state: Set(DeployState::Ready),
                url_id: Set(id.clone()),
                settings: Set(podnest_db::values::Json(json!({ "memory_mb": 200 }))),
                trigger: Set(DeployTrigger::Manual),
                ..Default::default()
            };
            deploys::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            deploys::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap()
        };
        let (shop, blog) = (app("Shop").await, app("Blog").await);
        let fits = async |service: &services::Model, old: &deploys::Model| {
            let tx = db.begin_write().await.unwrap();
            limits::fits_beside(&tx, service, old).await.unwrap()
        };
        let (one, two) = (old(&shop, 1).await, old(&blog, 1).await);
        assert!(fits(&shop, &one).await, "there is no limit");
        // The limit of an app is for the app itself.
        let own = CreateLimit::new(ScopeType::Service, &shop.id, Amounts::memory(300));
        run(&cx, &team.owner, own).await.unwrap();
        assert!(fits(&shop, &one).await);
        let limit = CreateLimit::new(ScopeType::Team, &team.id, Amounts::memory(800));
        run(&cx, &team.owner, limit).await.unwrap();
        assert!(fits(&shop, &one).await);

        // One of another app finishes its work already.
        let tx = db.begin_write().await.unwrap();
        let job = NewJob {
            kind: JobKind::Check,
            payload: json!({ "handler": ENDING, "deploy_id": two.id }),
            server_id: shop.server_id.clone(),
            group_key: Some(format!("{ENDING}:{}:{}", blog.id, two.id)),
            run_at_ms: 0,
        };
        enqueue(&tx, job).await.unwrap();
        tx.commit().await.unwrap();
        assert!(!fits(&shop, &one).await);
        sql(&db, "UPDATE limits SET memory_mb = 1000 WHERE scope_type = 'team'").await;
        assert!(fits(&shop, &one).await);
        // Nothing else is refused because of it.
        sql(&db, "UPDATE limits SET memory_mb = 600 WHERE scope_type = 'team'").await;
        let tx = db.begin_write().await.unwrap();
        limits::hold(&tx, &environment_id, None).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_role_that_something_still_gives_is_not_deleted() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let owner = &team.owner;
        let made = id(run(&cx, owner, role(&team, "QA", &["logs.read"])).await);
        let delete = || DeleteRole { id: made.clone() };
        run(&cx, owner, CreateInvite::new(&team.id, "a@b.example", &made, "url", "hash"))
            .await
            .unwrap();
        refused(run(&cx, owner, delete()).await, "conflict");
        // Nobody sees an expired invite, so nobody could take it back.
        sql(&db, "UPDATE invites SET expires_at = 1").await;

        let group = format!(
            "INSERT INTO scim_groups (id, team_id, name, role_id) VALUES ('grp', '{}', 'QA', '{made}')",
            team.id
        );
        sql(&db, &group).await;
        refused(run(&cx, owner, delete()).await, "conflict");
        sql(&db, "UPDATE scim_groups SET role_id = NULL").await;
        run(&cx, owner, delete()).await.unwrap();
        assert_eq!(podnest_db::entities::invites::Entity::find().count(db.read()).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_team_without_an_active_owner_can_still_be_tidied_up() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        sql(&db, &format!("UPDATE users SET disabled_at = 1 WHERE id = '{}'", team.owner.id)).await;
        let member = member_of(&db, &team.id, &team.member).await;
        run(&cx, &team.admin, change_role(&member, ROLE_ADMIN)).await.unwrap();
        run(&cx, &team.admin, RemoveMember::new(&member.id)).await.unwrap();
    })
    .await;
}

fn change(id: &str, setting: &str, value: Value) -> ChangeService {
    let mut change = ChangeService::new(id);
    change.settings.insert(setting.to_owned(), value);
    change
}

#[tokio::test]
async fn services_stay_within_the_limits() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let owner = &team.owner;
        let project = id(run(&cx, owner, CreateProject::new(&team.id, "Shop")).await);
        let environment = id(run(&cx, owner, CreateEnvironment::new(&project, "Test")).await);
        let app = |memory: i64| {
            let mut new = CreateService::new(&environment, ServiceKind::App, "Web");
            new.settings.insert("memory_mb".to_owned(), json!(memory));
            new
        };
        let amounts = Amounts { services_max: Some(2), ..Amounts::memory(1000) };
        let limit = id(run(&cx, owner, CreateLimit::new(ScopeType::Team, &team.id, amounts)).await);

        // New ones, also when a refused change must leave nothing behind.
        let first = id(run(&cx, owner, app(600)).await);
        refused(run(&cx, owner, app(401)).await, "conflict");
        assert_eq!(services::Entity::find().count(db.read()).await.unwrap(), 1);
        let second = id(run(&cx, owner, app(400)).await);
        refused(run(&cx, owner, app(64)).await, "conflict");

        // Growing, also by going back to the default of 512 MB or by undo.
        refused(run(&cx, owner, change(&second, "memory_mb", json!(401))).await, "conflict");
        refused(run(&cx, owner, change(&second, "memory_mb", Value::Null)).await, "conflict");
        let smaller = event(run(&cx, owner, change(&first, "memory_mb", json!(500))).await);
        run(&cx, owner, change(&second, "memory_mb", json!(500))).await.unwrap();
        refused(undo(&cx, owner, &smaller).await, "conflict");

        // Coming back from the bin: a service, an environment and a project.
        for back in ["service", "environment", "project"] {
            let deleted = event(match back {
                "service" => run(&cx, owner, DeleteService { id: second.clone() }).await,
                "environment" => {
                    run(&cx, owner, DeleteEnvironment { id: environment.clone() }).await
                }
                _ => run(&cx, owner, DeleteProject { id: project.clone() }).await,
            });
            let less = NewAmounts { memory_mb: Some(Some(999)), ..NewAmounts::default() };
            let less = ChangeLimit { id: limit.clone(), amounts: less };
            let less = event(run(&cx, owner, less).await);
            refused(undo(&cx, owner, &deleted).await, "conflict");
            undo(&cx, owner, &less).await.unwrap();
            undo(&cx, owner, &deleted).await.unwrap();
        }

        // Above a limit that was lowered, everything that does not use more still works.
        let less = NewAmounts { memory_mb: Some(Some(100)), ..NewAmounts::default() };
        run(&cx, owner, ChangeLimit { id: limit, amounts: less }).await.unwrap();
        run(&cx, owner, change(&first, "memory_mb", json!(499))).await.unwrap();
        run(&cx, owner, change(&first, "port", json!(4000))).await.unwrap();
        let mut rename = ChangeService::new(&first);
        rename.name = Some("Shop".to_owned());
        run(&cx, owner, rename).await.unwrap();
        refused(run(&cx, owner, change(&first, "memory_mb", json!(500))).await, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_processor_limit_asks_each_service_for_its_own() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let owner = &team.owner;
        let project = id(run(&cx, owner, CreateProject::new(&team.id, "Shop")).await);
        let environment = id(run(&cx, owner, CreateEnvironment::new(&project, "Test")).await);
        let cpu = |most| Amounts { cpu_milli: Some(most), ..Amounts::default() };
        run(&cx, owner, CreateLimit::new(ScopeType::Project, &project, cpu(2000))).await.unwrap();
        let mut app = CreateService::new(&environment, ServiceKind::App, "Web");
        refused(run(&cx, owner, app).await, "conflict");
        app = CreateService::new(&environment, ServiceKind::App, "Web");
        app.settings.insert("cpu_milli".to_owned(), json!(1500));
        let app = id(run(&cx, owner, app).await);

        // A limit of one service counts too.
        run(&cx, owner, CreateLimit::new(ScopeType::Service, &app, cpu(1800))).await.unwrap();
        for (value, fits) in
            [(json!(1800), true), (json!(1900), false), (Value::Null, false), (json!(100), true)]
        {
            let done = run(&cx, owner, change(&app, "cpu_milli", value)).await;
            if fits {
                done.unwrap();
            } else {
                refused(done, "conflict");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_compose_project_counts_with_all_its_services() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let (_, environment_id) = project(&cx, &team, "Shop").await;
        let new = CreateService::new(&environment_id, ServiceKind::App, "stack");
        let stack = id(run(&cx, &team.owner, new).await);
        let most = Amounts { memory_mb: Some(1000), cpu_milli: Some(2000), ..Amounts::default() };
        // `memory_mb` is what each of its services gets, and the total is for the whole file.
        let fits = async |settings: Value| {
            sql(&db, "DELETE FROM limits").await;
            sql(&db, &format!("UPDATE services SET settings = '{settings}' WHERE id = '{stack}'"))
                .await;
            let limit = CreateLimit::new(ScopeType::Team, &team.id, most);
            run(&cx, &team.owner, limit).await.unwrap();
            let tx = cx.db.begin_write().await.unwrap();
            limits::hold(&tx, &environment_id, None).await.is_ok()
        };
        let total = |memory: i64, cpu: Value| {
            json!({ "memory_mb": 512, "cpu_milli": 100,
                    "total_memory_mb": memory, "total_cpu_milli": cpu })
        };
        assert!(fits(total(1000, json!(2000))).await);
        assert!(!fits(total(1001, json!(2000))).await);
        assert!(!fits(total(1000, json!(2001))).await);
        // One of its services has no processor limit, so the project has none.
        assert!(!fits(total(1000, Value::Null)).await);
    })
    .await;
}

#[test]
fn a_compose_project_grows_with_its_total() {
    let total = |memory: i64, cpu: Value| {
        json!({ "memory_mb": 512, "cpu_milli": 100,
                "total_memory_mb": memory, "total_cpu_milli": cpu })
    };
    let old = total(1000, json!(2000));
    assert!(!limits::grows(&old, &old));
    assert!(!limits::grows(&old, &total(900, json!(1000))));
    assert!(limits::grows(&old, &total(1001, json!(2000))));
    assert!(limits::grows(&old, &total(1000, Value::Null)));
    // An app that only has scheduled jobs needs nothing in between, and a program of its own again.
    let app = json!({ "memory_mb": 512 });
    let jobs = json!({ "memory_mb": 512, "only_jobs": true });
    assert!(limits::grows(&jobs, &app) && !limits::grows(&app, &jobs));
}
