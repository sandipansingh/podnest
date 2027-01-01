use std::time::Duration;

use podnest_core::{Error, Secret, new_id};
use podnest_db::{
    Db,
    entities::*,
    kinds::SsoKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, sea_query::Expr,
    },
    testing::both,
};

use super::{
    CreateTeam,
    ends::{TOLD_BEFORE_MS, tidy},
    invites::{self, CreateInvite},
    members::{AddMember, ChangeMember, Membership, RemoveMember, join},
    roles::{ChangeRole, CreateRole},
};
use crate::{
    Access, Actor, Cx, Outcome, ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER,
    areas::{
        account::{HelpWithLostPhone, HelpWithPassword, SetAccountMail},
        keys::{CreateApiKey, CreateTeamKey},
        notifications::{CreateNotificationTarget, Fields},
        password::strict_teams,
        projects::CreateProject,
        scim::{CreateScimGroup, CreateScimToken, GroupEdit, SetScimGroupRole},
        sign_in_with::SetProvider,
        sso::CreateConnection,
        team_moves::PrepareMove,
    },
    run,
    testing::Team,
    undo,
};

const DAY: i64 = 24 * 60 * 60 * 1000;
const SECOND: Duration = Duration::from_secs(1);

#[track_caller]
fn event<T>(outcome: Result<Outcome<T>, Error>) -> String {
    match outcome.unwrap() {
        Outcome::Done { audit_event_id, .. } => audit_event_id,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

/// The words of a refusal.
#[track_caller]
fn refused<T>(outcome: Result<Outcome<T>, Error>) -> String {
    outcome.err().expect("it was not refused").public_message()
}

async fn rows(db: &Db, person: &Actor) -> Vec<members::Model> {
    let rows = members::Entity::find().filter(members::Column::UserId.eq(&*person.id));
    rows.all(db.read()).await.unwrap()
}

async fn row(db: &Db, person: &Actor) -> members::Model {
    rows(db, person).await.pop().unwrap()
}

/// Sets when the access of somebody ends.
async fn end(db: &Db, person: &Actor, ends_at: Option<i64>) -> ChangeMember {
    ChangeMember { ends_at: Some(ends_at), ..ChangeMember::new(row(db, person).await.id) }
}

async fn is_in(cx: &Cx, team: &Team, actor: &Actor) -> bool {
    let access = Access::load(cx.db.read(), actor, cx.clock.now_ms()).await.unwrap();
    access.sees_team(&team.id)
}

/// A place that gets all messages.
async fn listen(cx: &Cx, team: &Team) {
    let url = [("url".to_owned(), Some(Secret::from("https://example.com/hook".to_owned())))];
    let place = CreateNotificationTarget::new(
        team.id.clone(),
        "webhook".into(),
        "Hook".into(),
        Fields::from(url),
        vec!["*".into()],
    );
    run(cx, &team.owner, place).await.unwrap();
}

/// The titles of all messages that wait to be sent.
async fn told(db: &Db) -> Vec<String> {
    let all = jobs::Entity::find().all(db.read()).await.unwrap();
    let title = |job: jobs::Model| job.payload.0["notice"]["title"].as_str().map(str::to_owned);
    all.into_iter().filter_map(title).collect()
}

#[tokio::test]
async fn access_ends_at_its_moment_without_anything_else_running() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let now = cx.clock.now_ms();
        let key = CreateApiKey::new(
            &team.id,
            &team.member.id,
            "CI",
            vec!["projects.read".into()],
            "hash".into(),
        );
        let Outcome::Done { value, .. } = run(&cx, &team.member, key).await.unwrap() else {
            panic!("it waits")
        };
        let key = Actor { kind: crate::ActorKind::ApiKey, id: value.id, ip: None };
        let change = end(&db, &team.member, Some(now + 2000)).await;
        run(&cx, &team.owner, change).await.unwrap();

        team.clock.advance(SECOND);
        assert!(is_in(&cx, &team, &team.member).await && is_in(&cx, &team, &key).await);
        team.clock.advance(SECOND);
        for actor in [&team.member, &key] {
            let access = Access::load(db.read(), actor, cx.clock.now_ms()).await.unwrap();
            assert!(access.team_ids().is_empty());
        }
        let access = Access::load(db.read(), &key, cx.clock.now_ms()).await.unwrap();
        assert!(!access.is_active());
        // A new key would wait for the day when they come back.
        let new = CreateApiKey::new(
            &team.id,
            &team.member.id,
            "Later",
            vec!["projects.read".into()],
            "hash 2".into(),
        );
        assert_eq!(refused(run(&cx, &team.member, new).await), "This team was not found.");
        assert!(is_in(&cx, &team, &team.admin).await);
    })
    .await;
}

#[tokio::test]
async fn a_role_that_is_over_is_removed_and_undo_gives_it_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        listen(&cx, &team).await;
        let now = cx.clock.now_ms();
        run(&cx, &team.owner, end(&db, &team.member, Some(now + 4 * DAY)).await).await.unwrap();
        tidy(&cx).await.unwrap();
        assert!(told(&db).await.is_empty());

        team.clock.advance(Duration::from_millis((DAY + 1000) as u64));
        tidy(&cx).await.unwrap();
        tidy(&cx).await.unwrap();
        let soon = "The access of role_member to team ends in less than 3 days";
        assert_eq!(told(&db).await, [soon]);
        // Another end is news again.
        let later = Some(now + 5 * DAY);
        run(&cx, &team.owner, end(&db, &team.member, later).await).await.unwrap();
        assert_eq!(row(&db, &team.member).await.end_told_at, None);

        team.clock.advance(Duration::from_millis((4 * DAY) as u64));
        tidy(&cx).await.unwrap();
        assert!(rows(&db, &team.member).await.is_empty());
        let over = "The access of role_member to team has ended";
        assert_eq!(told(&db).await.last().unwrap(), over);

        let record = audit_events::Entity::find()
            .filter(audit_events::Column::Action.eq("members.end"))
            .one(db.read())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.actor_type, "system");
        undo(&cx, &team.owner, &record.id).await.unwrap();
        assert_eq!(row(&db, &team.member).await.ends_at, None);
        assert!(is_in(&cx, &team, &team.member).await);
        tidy(&cx).await.unwrap();
        assert!(is_in(&cx, &team, &team.member).await);
    })
    .await;
}

#[tokio::test]
async fn an_end_can_be_taken_back_and_undone() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let end_at = Some(cx.clock.now_ms() + DAY);
        let set = event(run(&cx, &team.owner, end(&db, &team.member, end_at).await).await);
        undo(&cx, &team.owner, &set).await.unwrap();
        assert_eq!(row(&db, &team.member).await.ends_at, None);

        run(&cx, &team.owner, end(&db, &team.member, end_at).await).await.unwrap();
        // Another role keeps the end.
        let id = row(&db, &team.member).await.id;
        let role = ChangeMember { role_id: Some(ROLE_ADMIN.into()), ..ChangeMember::new(&id) };
        run(&cx, &team.owner, role).await.unwrap();
        assert_eq!(row(&db, &team.member).await.ends_at, end_at);
        // A removal that is taken back too.
        let gone = event(run(&cx, &team.owner, RemoveMember::new(&id)).await);
        undo(&cx, &team.owner, &gone).await.unwrap();
        assert_eq!(row(&db, &team.member).await.ends_at, end_at);

        let gone = event(run(&cx, &team.owner, RemoveMember::new(&id)).await);
        team.clock.advance(Duration::from_millis(DAY as u64));
        let error = undo(&cx, &team.owner, &gone).await.err().unwrap();
        assert!(error.public_message().contains("This time is over"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_time_that_is_over_is_refused() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let now = Some(cx.clock.now_ms());
        let over = "This time is over. Choose a later one.";
        let change = end(&db, &team.member, now).await;
        assert_eq!(refused(run(&cx, &team.owner, change).await), over);
        let mut invite = CreateInvite::new(&team.id, "new@example.com", ROLE_MEMBER, "url", "hash");
        invite.ends_at = now;
        assert_eq!(refused(run(&cx, &team.owner, invite).await), over);

        // Nobody gives another role to somebody who is gone.
        let soon = Some(cx.clock.now_ms() + 1000);
        run(&cx, &team.owner, end(&db, &team.member, soon).await).await.unwrap();
        team.clock.advance(SECOND);
        let id = row(&db, &team.member).await.id;
        let role = ChangeMember { role_id: Some(ROLE_ADMIN.into()), ..ChangeMember::new(&id) };
        assert_eq!(refused(run(&cx, &team.owner, role).await), over);
        run(&cx, &team.owner, end(&db, &team.member, None).await).await.unwrap();
        assert!(is_in(&cx, &team, &team.member).await);
    })
    .await;
}

#[tokio::test]
async fn one_owner_always_stays() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let soon = Some(cx.clock.now_ms() + DAY);
        let message = refused(run(&cx, &team.owner, end(&db, &team.owner, soon).await).await);
        assert!(message.contains("at least one Owner"), "{message}");

        let second = row(&db, &team.admin).await.id;
        let role = ChangeMember { role_id: Some(ROLE_OWNER.into()), ..ChangeMember::new(&second) };
        run(&cx, &team.owner, role).await.unwrap();
        run(&cx, &team.owner, end(&db, &team.admin, soon).await).await.unwrap();
        // The other one is here only until tomorrow, so they do not count.
        let owner = row(&db, &team.owner).await.id;
        for person in [&team.owner, &team.admin] {
            assert!(run(&cx, person, RemoveMember::new(&owner)).await.is_err());
        }
        assert!(run(&cx, &team.owner, end(&db, &team.owner, soon).await).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn whoever_leaves_on_a_day_cannot_stay_or_bring_others() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let Outcome::Done { value: project, .. } =
            run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap()
        else {
            panic!("it waits")
        };
        let soon = Some(cx.clock.now_ms() + DAY);
        run(&cx, &team.owner, end(&db, &team.admin, soon).await).await.unwrap();
        let own = "Your own access here ends by itself, so you cannot give any to others.";

        let stay = end(&db, &team.admin, None).await;
        assert_eq!(refused(run(&cx, &team.admin, stay).await), own);
        let invite = CreateInvite::new(&team.id, "me@example.com", ROLE_ADMIN, "url", "hash");
        assert_eq!(refused(run(&cx, &team.admin, invite).await), own);
        let second = Membership {
            project_id: Some(project.id.clone()),
            ..Membership::new(&team.id, &team.admin.id, ROLE_ADMIN)
        };
        assert_eq!(refused(run(&cx, &team.admin, AddMember(second)).await), own);
        let id = row(&db, &team.member).await.id;
        let role = ChangeMember { role_id: Some(ROLE_ADMIN.into()), ..ChangeMember::new(id) };
        assert_eq!(refused(run(&cx, &team.admin, role).await), own);
        // Everything else works until then.
        run(&cx, &team.admin, CreateProject::new(&team.id, "Blog")).await.unwrap();

        // Not even an Owner, with a key that would stay.
        let role = Some(ROLE_OWNER.to_owned());
        let id = row(&db, &team.admin).await.id;
        run(&cx, &team.owner, ChangeMember { role_id: role, ..ChangeMember::new(id) })
            .await
            .unwrap();
        let key = CreateTeamKey {
            id: new_id("key"),
            token_hash: "team".into(),
            team_id: team.id.clone(),
            name: "CI".into(),
            permissions: vec!["projects.read".into()],
            project_id: None,
            expires_at: None,
            for_ai: false,
        };
        assert_eq!(refused(run(&cx, &team.admin, key).await), own);
    })
    .await;
}

/// The Owners who stay can repair a broken company login, so nobody else gets around it.
#[tokio::test]
async fn only_an_owner_who_stays_gets_around_the_company_login() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let id = row(&db, &team.admin).await.id;
        let owner =
            ChangeMember { role_id: Some(ROLE_OWNER.into()), ..ChangeMember::new(id.clone()) };
        run(&cx, &team.owner, owner).await.unwrap();
        let tx = db.begin_write().await.unwrap();
        let strict = teams::Column::RequireSso;
        let all = teams::Entity::update_many().col_expr(strict, Expr::value(true));
        all.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let strict = async || strict_teams(db.read(), &team.admin.id).await.unwrap();
        assert!(strict().await.is_empty());

        let soon = Some(cx.clock.now_ms() + DAY);
        let leaves = ChangeMember { ends_at: Some(soon), ..ChangeMember::new(id) };
        run(&cx, &team.owner, leaves).await.unwrap();
        assert_eq!(strict().await, std::slice::from_ref(&team.id));
        assert!(strict_teams(db.read(), &team.owner.id).await.unwrap().is_empty());
    })
    .await;
}

/// Each of these opens a way in that would still be there after the last day.
#[tokio::test]
async fn an_owner_who_leaves_on_a_day_opens_no_other_way_in() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let system = Actor::system("test");
        let Outcome::Done { value: project, .. } =
            run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap()
        else {
            panic!("it waits")
        };
        let id = row(&db, &team.admin).await.id;
        let soon = Some(cx.clock.now_ms() + DAY);
        let owner = ChangeMember {
            role_id: Some(ROLE_OWNER.into()),
            ends_at: Some(soon),
            ..ChangeMember::new(id)
        };
        run(&cx, &team.owner, owner).await.unwrap();
        let tx = db.begin_write().await.unwrap();
        let there = Membership::new(&other.id, &team.admin.id, ROLE_OWNER);
        join(&tx, &there).await.unwrap();
        tx.commit().await.unwrap();
        let role = CreateRole::new(&team.id, "Look", vec!["projects.read".into()]);
        let Outcome::Done { value: role, .. } = run(&cx, &team.owner, role).await.unwrap() else {
            panic!("it waits")
        };
        let group = GroupEdit { name: Some("Staff".into()), ..Default::default() };
        let group = CreateScimGroup::new(&team.id, group);
        let group_id = group.id.clone();
        run(&cx, &system, group).await.unwrap();

        let own = "Your own access here ends by itself, so you cannot give any to others.";
        let (who, member) = (&team.admin, team.member.id.clone());
        let password = HelpWithPassword { user_id: member.clone() };
        assert_eq!(refused(run(&cx, who, password).await), own);
        let phone = HelpWithLostPhone { user_id: member };
        assert_eq!(refused(run(&cx, who, phone).await), own);
        let token = CreateScimToken::new(&team.id, "token".to_owned().into(), "hash".into());
        assert_eq!(refused(run(&cx, who, token).await), own);
        let login = CreateConnection {
            id: new_id("sso"),
            team_id: team.id.clone(),
            kind: SsoKind::Oidc,
            name: "Login".into(),
            domains: vec!["example.com".into()],
            enabled: true,
            settings: "{}".to_owned().into(),
        };
        assert_eq!(refused(run(&cx, who, login).await), own);
        let mail = SetAccountMail::new(None, None);
        assert_eq!(refused(run(&cx, who, mail).await), own);
        let provider = SetProvider::new("github", &Default::default());
        assert_eq!(refused(run(&cx, who, provider).await), own);
        let group = SetScimGroupRole { id: group_id, role_id: Some(ROLE_ADMIN.into()) };
        assert_eq!(refused(run(&cx, who, group).await), own);
        let more = ChangeRole { permissions: Some(vec!["*".into()]), ..ChangeRole::new(role.id) };
        assert_eq!(refused(run(&cx, who, more).await), own);
        assert_eq!(refused(run(&cx, who, CreateTeam::new("Mine", &who.id)).await), own);
        assert_eq!(
            refused(run(&cx, who, PrepareMove { project_id: project.id, team_id: other.id }).await),
            own
        );
    })
    .await;
}

#[tokio::test]
async fn an_invite_passes_its_end_on_and_ends_with_it() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let other = Team::add(&cx, "other").await;
        let soon = cx.clock.now_ms() + DAY;
        let invite = |hash: &str| {
            let mut new = CreateInvite::new(&team.id, "a@example.com", ROLE_MEMBER, "url", hash);
            new.ends_at = Some(soon);
            new
        };
        run(&cx, &team.owner, invite("first")).await.unwrap();
        let tx = db.begin_write().await.unwrap();
        let id = invites::accept(&tx, &other.owner, "first", soon - 1).await.unwrap();
        tx.commit().await.unwrap();
        let joined = members::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap();
        assert_eq!(joined.ends_at, Some(soon));

        run(&cx, &team.owner, invite("second")).await.unwrap();
        assert!(invites::find_open(db.read(), "second", soon - 1).await.unwrap().is_some());
        assert!(invites::find_open(db.read(), "second", soon).await.unwrap().is_none());
    })
    .await;
}

#[tokio::test]
async fn the_companys_user_sync_brings_nobody_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let soon = Some(cx.clock.now_ms() + TOLD_BEFORE_MS);
        run(&cx, &team.owner, end(&db, &team.member, soon).await).await.unwrap();
        let tx = db.begin_write().await.unwrap();
        scim_users::Entity::insert_many([&team.member, &team.admin].map(|person| {
            scim_users::ActiveModel {
                id: Set(new_id("scu")),
                team_id: Set(team.id.clone()),
                user_id: Set(person.id.clone()),
                user_name: Set(person.id.clone()),
                email: Set(format!("{}@example.com", person.id)),
                ..Default::default()
            }
        }))
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let message = refused(run(&cx, &team.owner, end(&db, &team.admin, soon).await).await);
        assert!(message.contains("user sync"), "{message}");

        team.clock.advance(Duration::from_millis(TOLD_BEFORE_MS as u64));
        tidy(&cx).await.unwrap();
        // The row stays, or the sync would make a new one without an end.
        assert_eq!(rows(&db, &team.member).await.len(), 1);
        assert!(!is_in(&cx, &team, &team.member).await);
        assert_eq!(members::Entity::find().count(db.read()).await.unwrap(), 3);
    })
    .await;
}
