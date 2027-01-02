use podnest_core::Secret;
use podnest_db::sea_orm::ActiveValue::Set;
use podnest_db::{
    entities::{deploys, env_vars, environments, jobs, previews, services, settings},
    kinds::{ConnectionKind, DeployState, JobState, ScopeType, ServiceKind, SourceKind},
    queue::JobKind,
    testing::both,
};
use serde_json::json;

use super::*;
use crate::{
    Action, Actor, ActorKind, Outcome,
    areas::{
        compose::{CreateCompose, Stack, StackSettings, Web},
        connections::CreateConnection,
        databases::{CreateDatabase, NewDatabase},
        deploy_keys::{self, CreateDeployKey, DeleteDeployKey},
        deploys::{CreateDeploy, open_env},
        env_vars::{ConnectDatabase, CreateEnvVar, DatabasePart, FromStore},
        gate,
        git::Pushed,
        projects::CreateProject,
        services::{ChangeService, CreateService, DeleteService, Reach, SourceSpec},
        site_rules::{self, ChangeSiteRules},
    },
    preview, run,
    testing::Team,
};

mod compose;
mod data;
mod files;
mod pulls;
mod vars;

const ONE: &str = "1111111111111111111111111111111111111111";
const TWO: &str = "2222222222222222222222222222222222222222";

struct Shop {
    cx: Cx,
    team: Team,
    connection: connections::Model,
    project: String,
    app: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        Self::at(db, "gitea").await
    }

    /// An app with previews switched on, from a host of this kind.
    async fn at(db: podnest_db::Db, provider: &str) -> Self {
        Self::of(db, provider, None).await
    }

    async fn of(db: podnest_db::Db, provider: &str, stack: Option<Stack>) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = done(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap();
        let connection = connections::Model {
            id: "con_1".into(),
            team_id: team.id.clone(),
            kind: ConnectionKind::Git,
            provider: provider.into(),
            name: "Git".into(),
            settings_sealed: "x".to_owned().into(),
            status: "ok".into(),
        };
        let tx = cx.db.begin_write().await.unwrap();
        connections::Entity::insert(connections::ActiveModel::from(connection.clone()))
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let kind = if provider == "github" { SourceKind::Github } else { SourceKind::Git };
        let source = Some(SourceSpec {
            connection_id: Some(connection.id.clone()),
            repo: Some("acme/shop".into()),
            branch: Some("main".into()),
            root_dir: "web".into(),
            ..SourceSpec::of(kind)
        });
        let app = if let Some(stack) = stack {
            let mut new = CreateCompose::new(&environment.id, "Web", stack);
            new.source = source;
            done(&cx, &team.owner, new).await.id
        } else {
            let mut new = CreateService::new(&environment.id, ServiceKind::App, "Web");
            new.source = source;
            done(&cx, &team.owner, new).await.id
        };
        done(&cx, &team.owner, SetPreviews::of_pulls(app.clone(), true)).await;
        Self { cx, team, connection, project, app }
    }

    async fn act<A: Action>(&self, action: A) -> A::Output {
        done(&self.cx, &self.team.owner, action).await
    }

    async fn hear(&self, pull: &Pull) -> usize {
        received(&self.cx, &Actor::system("git"), &self.connection, pull).await.unwrap()
    }

    async fn env(&self, scope: ScopeType, id: &str, name: &str, value: &str) {
        self.act(CreateEnvVar::new(scope, id, name, Secret::from(value))).await;
    }

    async fn all(&self) -> Vec<previews::Model> {
        previews::Entity::find().all(self.cx.db.read()).await.unwrap()
    }

    /// The only preview.
    async fn one(&self) -> (previews::Model, Details, services::Model) {
        let [row] = self.all().await.try_into().unwrap();
        let details = Details::find(self.cx.db.read(), &row.id).await.unwrap();
        let copy = services::Entity::find_by_id(&details.copy_id);
        (row, details, copy.one(self.cx.db.read()).await.unwrap().unwrap())
    }

    async fn waiting(&self, handler: &str) -> Vec<serde_json::Value> {
        let rows = jobs::Entity::find().filter(jobs::Column::State.eq(JobState::Waiting));
        let rows = rows.all(self.cx.db.read()).await.unwrap();
        let payloads = rows.into_iter().map(|job| job.payload.0);
        payloads.filter(|payload| payload["handler"] == handler).collect()
    }

    async fn deploys(&self) -> Vec<deploys::Model> {
        deploys::Entity::find().all(self.cx.db.read()).await.unwrap()
    }

    /// The env vars a deploy of this service gets.
    async fn env_of(&self, id: &str) -> Vec<(String, String)> {
        let deploy = deploys::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap();
        let env = open_env(&self.cx, &deploy.unwrap()).unwrap();
        env.into_iter().map(|(name, var)| (name, var.value.expose().to_owned())).collect()
    }
}

async fn done<A: Action>(cx: &Cx, actor: &Actor, action: A) -> A::Output {
    match run(cx, actor, action).await.unwrap() {
        Outcome::Done { value, .. } => value,
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn pull(commit: &str) -> Pull {
    Pull {
        repo: "Acme/Shop".into(),
        number: 12,
        title: "Add search".into(),
        branch: "search".into(),
        commit: commit.into(),
        into: "main".into(),
        from_fork: false,
        open: true,
        author: None,
        from_repo: None,
        changed_at: None,
        labels: None,
        relabeled: false,
        main: None,
    }
}

fn fork(commit: &str) -> Pull {
    let (author, from_repo) = (Some("eve".into()), Some("eve/shop".into()));
    Pull { from_fork: true, author, from_repo, ..pull(commit) }
}

fn approve(id: &str, commit: &str) -> ApprovePreview {
    ApprovePreview { id: id.into(), commit_sha: commit.into(), actor_id: None }
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
}

#[tokio::test]
async fn a_pull_request_gets_a_copy_that_follows_the_app() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let original = Found::find(shop.cx.db.read(), &shop.app).await.unwrap();
        shop.env(ScopeType::Environment, &original.place.environment.id, "A", "environment").await;
        shop.env(ScopeType::Environment, &original.place.environment.id, "B", "environment").await;
        shop.env(ScopeType::Service, &shop.app, "B", "service").await;
        shop.env(ScopeType::Project, &shop.project, "C", "project").await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        gate::save(&tx, &shop.app, true).await.unwrap();
        tx.commit().await.unwrap();
        let mut rules = ChangeSiteRules::new(&shop.app);
        rules.allow_ips = Some(vec!["203.0.113.7".into()]);
        shop.act(rules).await;

        assert_eq!(shop.hear(&pull(ONE)).await, 1);
        let (row, details, copy) = shop.one().await;
        assert_eq!((row.pull_request, &*row.branch, row.closed_at), (12, "search", None));
        assert_eq!(copy.slug, "web-pr-12");
        assert_eq!(copy.environment_id, row.environment_id);
        assert!(gate::is_on(shop.cx.db.read(), &copy.id).await.unwrap(), "everyone could open it");
        let rules = site_rules::read(shop.cx.db.read(), &copy.id).await.unwrap();
        assert_eq!(rules.allow_ips, ["203.0.113.7"], "everyone could open it");
        let place = Found::find_active(shop.cx.db.read(), &copy.id).await.unwrap().place;
        assert_eq!(place.environment.kind, EnvironmentKind::Preview);
        assert_eq!(place.project.id, shop.project);
        let source = SourceSpec::find(shop.cx.db.read(), &copy.id).await.unwrap().unwrap();
        assert_eq!((source.branch.as_deref(), &*source.root_dir), (Some("search"), "web"));
        let jobs = shop.waiting("git.push").await;
        assert_eq!(jobs.len(), 1);
        assert_eq!((&jobs[0]["service_id"], &jobs[0]["commit"]), (&json!(copy.id), &json!(ONE)));
        assert!(!details.needs_approval());

        // The next push takes over what has changed in the app, and keeps what is only here.
        shop.env(ScopeType::Service, &copy.id, "A", "preview").await;
        let mut change = ChangeService::new(&shop.app);
        change.settings.insert("memory_mb".into(), json!(256));
        change.settings.insert("copies".into(), json!(3));
        change.settings.insert("most_copies".into(), json!(6));
        shop.act(change).await;
        assert_eq!(shop.hear(&pull(TWO)).await, 1);
        let (again, _, copy) = shop.one().await;
        assert_eq!(again.id, row.id);
        assert_eq!(copy.settings.0["memory_mb"], 256);
        // One is enough to look at.
        assert_eq!(copy.settings.0["copies"], 1);
        assert!(copy.settings.0.get("most_copies").is_none());
        assert_eq!(shop.waiting("git.push").await[0]["commit"], TWO);
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        let expected = pairs(&[
            ("A", "preview"),
            ("B", "service"),
            ("C", "project"),
            ("PODNEST_PULL_REQUEST", "12"),
        ]);
        assert_eq!(shop.env_of(&deploy).await, expected);
    })
    .await;
}

#[tokio::test]
async fn a_copy_reads_from_the_same_secret_store() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let settings = [("url", "https://vault.example.com"), ("token", "hunter2")];
        let settings = settings.map(|(name, value)| (name.to_owned(), Some(value.into())));
        let vault = shop.act(CreateConnection::new(
            shop.team.id.clone(),
            ConnectionKind::Secrets,
            "vault".into(),
            "Safe".into(),
            settings.into(),
        ));
        let store = FromStore { connection_id: vault.await.id, path: "shop#KEY".into() };
        let var = CreateEnvVar::from_store(ScopeType::Service, &shop.app, "KEY", store.clone());
        shop.act(var).await;
        shop.hear(&pull(ONE)).await;
        let copy = shop.one().await.2;
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        let deploy = deploys::Entity::find_by_id(deploy).one(shop.cx.db.read()).await.unwrap();
        let env = open_env(&shop.cx, &deploy.unwrap()).unwrap();
        assert_eq!(env["KEY"].store, Some(store));
    })
    .await;
}

#[tokio::test]
async fn a_preview_does_not_get_the_database_of_its_app() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let original = Found::find(shop.cx.db.read(), &shop.app).await.unwrap();
        let database = CreateDatabase::new(NewDatabase {
            environment_id: original.place.environment.id,
            server_id: crate::LOCAL_SERVER.into(),
            name: "db".into(),
            engine: "postgres".into(),
            ..Default::default()
        });
        let database = shop.act(database.unwrap()).await.id;
        let url = [("DATABASE_URL", DatabasePart::Url)];
        shop.act(ConnectDatabase::new(&shop.app, database, url)).await;
        shop.env(ScopeType::Service, &shop.app, "OWN", "value").await;
        shop.hear(&pull(ONE)).await;
        let copy = shop.one().await.2;
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        assert_eq!(shop.env_of(&deploy).await, pairs(&[("OWN", "value"), (NUMBER, "12")]));

        // Nor does one of the project come out from behind it, which the app never sees.
        shop.env(ScopeType::Project, &shop.project, "DATABASE_URL", "hunter2").await;
        shop.hear(&pull(TWO)).await;
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        let all = pairs(&[("DATABASE_URL", ""), ("OWN", "value"), (NUMBER, "12")]);
        assert_eq!(shop.env_of(&deploy).await, all);
    })
    .await;
}

#[tokio::test]
async fn nothing_from_a_fork_runs_without_a_yes() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.env(ScopeType::Team, &shop.team.id, "TEAM", "secret").await;
        shop.env(ScopeType::Project, &shop.project, "PROJECT", "secret").await;
        shop.env(ScopeType::Service, &shop.app, "APP", "secret").await;
        shop.hear(&fork(ONE)).await;
        let (row, details, copy) = shop.one().await;
        assert!(details.needs_approval());
        assert_eq!((shop.waiting("git.push").await.len(), shop.deploys().await.len()), (0, 0));
        let copied = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeId.is_in([&copy.id, &row.environment_id]));
        assert!(copied.all(shop.cx.db.read()).await.unwrap().is_empty());

        // Neither a button nor Podnest itself gets around it.
        for actor in [&shop.team.owner, &Actor::system("git")] {
            for commit in [None, Some(ONE.to_owned())] {
                let error = run(&shop.cx, actor, CreateDeploy::new(&copy.id, commit)).await;
                assert_eq!(error.unwrap_err().code(), "conflict");
            }
        }
        let refused = run(&shop.cx, &shop.team.member, approve(&row.id, ONE)).await;
        assert_eq!(refused.unwrap_err().code(), "forbidden");
        assert!(shop.deploys().await.is_empty());

        shop.act(approve(&row.id, ONE)).await;
        let [deploy] = shop.deploys().await.try_into().unwrap();
        assert_eq!((&deploy.service_id, deploy.commit_sha.as_deref()), (&copy.id, Some(ONE)));
        assert_eq!(shop.env_of(&deploy.id).await, pairs(&[("PODNEST_PULL_REQUEST", "12")]));

        // The yes was for one commit. A message that arrives twice does not take it back.
        shop.hear(&fork(ONE)).await;
        assert!(!shop.one().await.1.needs_approval());
        shop.hear(&fork(TWO)).await;
        assert!(shop.one().await.1.needs_approval());
        assert_eq!(shop.deploys().await.len(), 1);
        let old = run(&shop.cx, &shop.team.owner, approve(&row.id, ONE)).await;
        assert_eq!(old.unwrap_err().code(), "conflict");
        let unseen = CreateDeploy::new(&copy.id, Some(TWO.into()));
        assert!(run(&shop.cx, &shop.team.owner, unseen).await.is_err());

        // What a person gives this copy on purpose arrives.
        shop.env(ScopeType::Service, &copy.id, "OWN", "value").await;
        shop.act(approve(&row.id, TWO)).await;
        let deploy = shop.deploys().await.into_iter().max_by_key(|row| row.number).unwrap();
        let expected = pairs(&[("OWN", "value"), ("PODNEST_PULL_REQUEST", "12")]);
        assert_eq!(shop.env_of(&deploy.id).await, expected);

        // It cannot become a trusted one.
        shop.hear(&pull(ONE)).await;
        assert!(shop.one().await.1.needs_approval());
        assert!(shop.waiting("git.push").await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_a_person_for_all_of_it() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&fork(ONE)).await;
        let (row, ..) = shop.one().await;
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        let waits = |outcome| matches!(outcome, Outcome::Waiting { .. });
        assert!(waits(run(&shop.cx, &ai, approve(&row.id, ONE)).await.unwrap()));
        let close = ClosePreview { id: row.id, changed_at: None };
        let set = SetPreviews::of_pulls(shop.app.clone(), false);
        assert!(matches!(run(&shop.cx, &ai, close).await.unwrap(), Outcome::Waiting { .. }));
        assert!(matches!(run(&shop.cx, &ai, set).await.unwrap(), Outcome::Waiting { .. }));
        assert!(shop.deploys().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn each_host_has_its_own_place_for_forks() {
    for (provider, branch) in [
        ("github", Some("refs/pull/12/head")),
        ("gitea", Some("refs/pull/12/head")),
        ("forgejo", Some("refs/pull/12/head")),
        ("gitlab", Some("refs/merge-requests/12/head")),
        ("bitbucket", None),
        ("azure_devops", None),
    ] {
        both(|db| async move {
            let shop = Shop::at(db, provider).await;
            assert_eq!(shop.hear(&fork(ONE)).await, 1, "{provider}");
            let (row, _, copy) = shop.one().await;
            let source = SourceSpec::find(shop.cx.db.read(), &copy.id).await.unwrap().unwrap();
            assert_eq!(source.branch.as_deref(), Some(branch.unwrap_or_default()), "{provider}");
            let answer = preview(&shop.cx, &shop.team.owner, approve(&row.id, ONE)).await;
            assert_eq!(answer.is_ok(), branch.is_some(), "{provider}: {answer:?}");
        })
        .await;
    }
}

#[tokio::test]
async fn a_closed_preview_goes_and_comes_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&pull(ONE)).await;
        let (row, _, copy) = shop.one().await;
        let build = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        assert_eq!(shop.hear(&Pull { open: false, ..pull(ONE) }).await, 1);
        let (closed, _, gone) = shop.one().await;
        assert!(closed.closed_at.is_some() && gone.deleted_at.is_some());
        assert_eq!(gone.live_deploy_id, None);
        let deploy = deploys::Entity::find_by_id(&build).one(shop.cx.db.read()).await.unwrap();
        assert_eq!(deploy.unwrap().state, DeployState::Canceled);
        assert!(shop.waiting("deploy").await.is_empty());
        assert_eq!(shop.waiting(CLEAN).await.len(), 1);
        // Twice is fine.
        assert_eq!(shop.hear(&Pull { open: false, ..pull(ONE) }).await, 0);

        // The same commit is built again, because nothing of it is left.
        assert_eq!(shop.hear(&pull(ONE)).await, 1);
        let (again, _, back) = shop.one().await;
        assert_eq!((again.id, again.closed_at), (row.id, None));
        assert_eq!((back.slug, back.deleted_at), (copy.slug, None));
        assert_eq!(shop.waiting("deploy").await.len(), 1);
        assert!(shop.waiting(CLEAN).await.is_empty(), "it would remove the new version");
    })
    .await;
}

#[tokio::test]
async fn an_old_message_changes_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let at = |changed_at, pull: Pull| Pull { changed_at: Some(changed_at), ..pull };
        shop.hear(&at(20, pull(TWO))).await;
        assert_eq!(shop.hear(&at(10, pull(ONE))).await, 0);
        assert_eq!(shop.one().await.1.commit, TWO);
        assert_eq!(shop.hear(&at(10, Pull { open: false, ..pull(ONE) })).await, 0);
        assert_eq!(shop.one().await.0.closed_at, None);
        assert_eq!(shop.hear(&at(30, Pull { open: false, ..pull(TWO) })).await, 1);
        assert_eq!(shop.hear(&at(30, pull(TWO))).await, 0);
        assert!(shop.one().await.0.closed_at.is_some());
        assert_eq!(shop.hear(&at(40, pull(TWO))).await, 1);
    })
    .await;
}

#[tokio::test]
async fn only_what_is_wanted_gets_a_preview() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let other = |change: fn(&mut Pull)| {
            let mut pull = pull(ONE);
            change(&mut pull);
            pull
        };
        assert_eq!(shop.hear(&other(|pull| pull.into = "next".into())).await, 0);
        assert_eq!(shop.hear(&other(|pull| pull.repo = "acme/other".into())).await, 0);
        assert_eq!(shop.hear(&other(|pull| pull.open = false)).await, 0);
        // A connection of another team says nothing about this app.
        let stranger = Team::add(&shop.cx, "other").await;
        let foreign = connections::Model { team_id: stranger.id, ..shop.connection.clone() };
        let actor = Actor::system("git");
        assert_eq!(received(&shop.cx, &actor, &foreign, &pull(ONE)).await.unwrap(), 0);
        assert!(shop.all().await.is_empty());

        // Too many would fill the server.
        for number in 1..=MOST_OPEN as u64 + 1 {
            let count = shop.hear(&Pull { number, ..pull(ONE) }).await;
            assert_eq!(count, usize::from(number <= MOST_OPEN as u64));
        }
        // Off closes all of them, and nothing new comes.
        shop.act(SetPreviews::of_pulls(shop.app.clone(), false)).await;
        assert!(shop.all().await.iter().all(|row| row.closed_at.is_some()));
        assert_eq!(shop.hear(&pull(ONE)).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_preview_can_be_closed_after_its_app_was_deleted() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&pull(ONE)).await;
        let (row, ..) = shop.one().await;
        shop.act(DeleteService { id: shop.app.clone() }).await;
        let close = ClosePreview { id: row.id, changed_at: None };
        done(&shop.cx, &Actor::system("previews"), close).await;
        assert!(shop.one().await.0.closed_at.is_some());
    })
    .await;
}

#[tokio::test]
async fn what_belongs_to_nothing_is_forgotten() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&fork(ONE)).await;
        forget_lost(&shop.cx).await.unwrap();
        let count = async || {
            let rows =
                settings::Entity::find().filter(settings::Column::Key.starts_with("preview"));
            rows.all(shop.cx.db.read()).await.unwrap().len()
        };
        assert_eq!(count().await, 4);
        let tx = shop.cx.db.begin_write().await.unwrap();
        environments::Entity::delete_many().exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        forget_lost(&shop.cx).await.unwrap();
        assert_eq!(count().await, 0);
        assert!(
            jobs::Entity::find()
                .filter(jobs::Column::Kind.eq(JobKind::Deploy))
                .one(shop.cx.db.read())
                .await
                .unwrap()
                .is_none()
        );
    })
    .await;
}

#[tokio::test]
async fn an_older_plan_is_no_way_around_the_yes() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&fork(ONE)).await;
        let (row, _, copy) = shop.one().await;
        shop.act(approve(&row.id, ONE)).await;
        let ai = Actor { kind: ActorKind::Mcp, ..shop.team.key.clone() };
        // Fine now, but no longer when a person gets to it.
        let build = CreateDeploy::new(&copy.id, Some(ONE.into()));
        let Outcome::Waiting { plan_id, .. } = run(&shop.cx, &ai, build).await.unwrap() else {
            panic!("it did not wait")
        };
        shop.hear(&fork(TWO)).await;
        shop.act(approve(&row.id, TWO)).await;
        let late = crate::approve(&shop.cx, &shop.team.owner, &plan_id).await;
        assert_eq!(late.unwrap_err().code(), "conflict");
        let commits = shop.deploys().await.into_iter().map(|row| row.commit_sha.unwrap());
        assert_eq!(commits.collect::<Vec<_>>(), [ONE, TWO]);
    })
    .await;
}

#[tokio::test]
async fn previews_count_for_the_limits_of_a_team() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let most = podnest_db::entities::limits::ActiveModel {
            id: Set("lim_1".into()),
            scope_type: Set(ScopeType::Team),
            scope_id: Set(shop.team.id.clone()),
            services_max: Set(Some(1)),
            ..Default::default()
        };
        let set = async |services_max| {
            let mut most = most.clone();
            most.services_max = Set(Some(services_max));
            let tx = shop.cx.db.begin_write().await.unwrap();
            let all = podnest_db::entities::limits::Entity::delete_many();
            all.exec(&*tx).await.unwrap();
            let new = podnest_db::entities::limits::Entity::insert(most);
            new.exec_without_returning(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        set(1).await;
        assert_eq!(shop.hear(&pull(ONE)).await, 0);
        assert!(shop.all().await.is_empty());
        set(2).await;
        assert_eq!(shop.hear(&pull(ONE)).await, 1);
        // Below a limit that was lowered, an open one still gets its pushes.
        set(1).await;
        assert_eq!(shop.hear(&pull(TWO)).await, 1);
        let (row, ..) = shop.one().await;
        shop.act(ClosePreview { id: row.id, changed_at: None }).await;
        assert_eq!(shop.hear(&pull(TWO)).await, 0);
    })
    .await;
}

fn fork_at(number: u64) -> Pull {
    Pull { number, ..fork(ONE) }
}

#[tokio::test]
async fn a_stranger_cannot_bring_back_what_a_person_closed() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&fork(ONE)).await;
        let (row, ..) = shop.one().await;
        shop.act(approve(&row.id, ONE)).await;
        shop.act(ClosePreview { id: row.id, changed_at: None }).await;
        shop.hear(&Pull { open: false, ..fork(ONE) }).await;
        shop.hear(&fork(ONE)).await;
        assert!(shop.one().await.1.needs_approval());
        assert_eq!(shop.deploys().await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn strangers_cannot_take_the_places_of_the_team() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for number in 100..115 {
            shop.hear(&fork_at(number)).await;
        }
        assert_eq!(shop.all().await.len(), MOST_OPEN);
        for number in 1..=MOST_OPEN as u64 {
            assert_eq!(shop.hear(&Pull { number, ..pull(ONE) }).await, 1);
        }
        assert_eq!(shop.hear(&Pull { number: 11, ..pull(ONE) }).await, 0);
        // A yes needs one of the team's places.
        let waiting = shop.all().await.into_iter().find(|row| row.pull_request >= 100).unwrap();
        let full = run(&shop.cx, &shop.team.owner, approve(&waiting.id, ONE)).await;
        assert_eq!(full.unwrap_err().code(), "conflict");
        let own = shop.all().await.into_iter().find(|row| row.pull_request == 1).unwrap();
        shop.act(ClosePreview { id: own.id, changed_at: None }).await;
        shop.act(approve(&waiting.id, ONE)).await;
    })
    .await;
}

#[tokio::test]
async fn switching_on_the_login_gate_covers_open_previews() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&fork(ONE)).await;
        let copy = shop.one().await.1.copy_id;
        for on in [true, false] {
            shop.act(gate::SetLoginGate { service_id: shop.app.clone(), on }).await;
            assert!(gate::is_on(shop.cx.db.read(), &copy).await.unwrap());
        }
    })
    .await;
}

#[tokio::test]
async fn an_app_that_closes_takes_its_open_previews_along() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&pull(ONE)).await;
        let copy = async || Reach::of(&shop.one().await.2);
        assert_eq!(copy().await, Reach::Public);
        let memory = shop.one().await.2.settings.0["memory_mb"].clone();
        let reach = async |value: &str| {
            let mut change = ChangeService::new(&shop.app);
            change.settings = [("reach".into(), json!(value))].into();
            shop.act(change).await;
        };
        reach("private").await;
        assert_eq!(copy().await, Reach::Private);
        assert_eq!(shop.one().await.2.settings.0["memory_mb"], memory);
        // It opens again with its next commit.
        reach("public").await;
        assert_eq!(copy().await, Reach::Private);
        shop.hear(&pull(TWO)).await;
        assert_eq!(copy().await, Reach::Public);
        reach("nobody").await;
        assert_eq!(copy().await, Reach::Nobody);
    })
    .await;
}

fn branches(names: &[&str], most: usize) -> Branches {
    Branches { on: true, names: names.iter().map(|name| (*name).to_owned()).collect(), most }
}

fn branch(shop: &Shop, name: &str, commit: &str) -> UpdatePreview {
    UpdatePreview::of_branch(&shop.app, "acme/shop", name, commit, "Add search")
}

impl Shop {
    /// What `engine` does after a push. Says whether there is a preview.
    async fn push(&self, name: &str, commit: &str) -> bool {
        match run(&self.cx, &Actor::system("git"), branch(self, name, commit)).await {
            Ok(_) => true,
            Err(error) => {
                assert_eq!(error.code(), "conflict", "{error}");
                false
            }
        }
    }

    async fn open(&self) -> Vec<(i64, String)> {
        let mut rows = self.all().await;
        rows.retain(|row| row.closed_at.is_none());
        rows.into_iter().map(|row| (row.pull_request, row.branch)).collect()
    }
}

#[tokio::test]
async fn a_branch_gets_a_copy_that_follows_the_app() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.env(ScopeType::Service, &shop.app, "A", "one").await;
        assert!(!shop.push("fix/login", ONE).await, "it is not switched on");
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 3))).await;
        assert!(shop.push("fix/login", ONE).await);
        let (row, details, copy) = shop.one().await;
        assert_eq!((row.pull_request, &*row.branch), (OF_BRANCH, "fix/login"));
        assert_eq!((&*details.commit, details.from_fork), (ONE, false));
        assert_eq!(copy.slug, "web-git-fix-login");
        let place = Found::find_active(shop.cx.db.read(), &copy.id).await.unwrap().place;
        assert_eq!(place.environment.name, "Web fix/login");
        let source = SourceSpec::find(shop.cx.db.read(), &copy.id).await.unwrap().unwrap();
        assert_eq!(source.branch.as_deref(), Some("fix/login"));
        assert_eq!(shop.waiting("git.push").await[0]["commit"], ONE);

        shop.env(ScopeType::Service, &shop.app, "B", "two").await;
        assert!(shop.push("fix/login", TWO).await);
        assert_eq!(shop.one().await.0.id, row.id);
        assert_eq!(shop.waiting("git.push").await[0]["commit"], TWO);
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        assert_eq!(shop.env_of(&deploy).await, pairs(&[("A", "one"), ("B", "two")]));

        // Closed by a person, it comes back with the next push, at the same address.
        shop.act(ClosePreview { id: row.id.clone(), changed_at: None }).await;
        assert!(shop.open().await.is_empty());
        assert!(shop.push("fix/login", ONE).await);
        let (again, _, copy) = shop.one().await;
        assert_eq!((again.id, again.closed_at, &*copy.slug), (row.id, None, "web-git-fix-login"));
    })
    .await;
}

#[tokio::test]
async fn a_branch_of_an_app_with_a_deploy_key_uses_that_key() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut source = ChangeService::new(&shop.app);
        let repo = Some("git@git.example:acme/shop.git".to_owned());
        source.source = Some(SourceSpec { repo, ..SourceSpec::of(SourceKind::Git) });
        shop.act(source).await;
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 3))).await;
        let service_id = || shop.app.clone();
        let made = shop.act(CreateDeployKey { service_id: service_id() }).await;
        assert!(shop.push("fix/login", ONE).await);
        let (_, _, copy) = shop.one().await;
        let key = async |id: &str| deploy_keys::of(shop.cx.db.read(), id).await.unwrap();
        let copied = key(&copy.id).await.unwrap();
        assert_eq!(copied.public_key, made.public_key);
        copied.private(&shop.cx, &copy.id).unwrap();
        let own = CreateDeployKey { service_id: copy.id.clone() };
        run(&shop.cx, &shop.team.owner, own).await.unwrap_err();

        // Without it in the app, the next push takes it away here too.
        shop.act(DeleteDeployKey { service_id: service_id() }).await;
        assert!(shop.push("fix/login", TWO).await);
        assert!(key(&copy.id).await.is_none());
    })
    .await;
}

#[tokio::test]
async fn only_wanted_branches_get_a_preview() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(SetPreviews::of_branches(&shop.app, branches(&["fix/*", " v? "], 2))).await;
        for (name, wanted) in [("next", false), ("fix/a", true), ("v10", false), ("v1", true)] {
            assert_eq!(shop.push(name, ONE).await, wanted, "{name}");
        }
        // The limit is for branches only, and an open one still gets its pushes.
        assert!(!shop.push("fix/b", ONE).await);
        assert!(shop.push("fix/a", TWO).await);
        assert_eq!(shop.hear(&pull(ONE)).await, 1);
        // A name that means the code of a fork or a tag elsewhere.
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 10))).await;
        assert!(!shop.push("refs/pull/7/head", ONE).await);

        // Those that no longer fit go, and nothing else.
        shop.act(SetPreviews::of_branches(&shop.app, branches(&["v*"], 2))).await;
        assert_eq!(shop.open().await, [(OF_BRANCH, "v1".into()), (12, "search".into())]);
        shop.act(SetPreviews::of_pulls(&shop.app, false)).await;
        assert_eq!(shop.open().await, [(OF_BRANCH, "v1".into())]);
        shop.act(SetPreviews::of_branches(&shop.app, Branches::default())).await;
        assert!(shop.open().await.is_empty());

        for wrong in [branches(&[""], 2), branches(&[], 0), branches(&[], MOST_OPEN + 1)] {
            let wrong = SetPreviews::of_branches(&shop.app, wrong);
            let error = run(&shop.cx, &shop.team.owner, wrong).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{error}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_github_of_their_own_says_nothing_about_a_public_repository() {
    both(|db| async {
        let mut shop = Shop::at(db, "github").await;
        let mut public = ChangeService::new(&shop.app);
        public.source = Some(SourceSpec {
            repo: Some("acme/shop".into()),
            branch: Some("main".into()),
            ..SourceSpec::of(SourceKind::Github)
        });
        shop.act(public).await;
        let own = json!({ "url": "https://github.example.com" });
        for (settings, previews) in [(own, 0), (json!({}), 1), (json!({ "url": "" }), 1)] {
            let place = format!("connections:{}", shop.connection.id);
            let sealed = shop.cx.secrets.seal(settings.to_string().as_bytes(), &place).unwrap();
            shop.connection.settings_sealed = sealed.into();
            assert_eq!(shop.hear(&pull(ONE)).await, previews);
        }
    })
    .await;
}

#[tokio::test]
async fn branches_and_pull_requests_share_the_places() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], MOST_OPEN))).await;
        for number in 1..MOST_OPEN {
            assert!(shop.push(&format!("fix/{number}"), ONE).await);
        }
        assert!(shop.push("search", ONE).await);
        assert_eq!(shop.hear(&Pull { branch: "other".into(), ..pull(ONE) }).await, 0);
        // This one takes the place of its branch.
        assert_eq!(shop.hear(&pull(ONE)).await, 1);
        assert!(shop.open().await.contains(&(12, "search".into())));
        assert!(!shop.open().await.contains(&(OF_BRANCH, "search".into())));
        // Until the pull request is closed, the branch gets none of its own.
        assert!(!shop.push("search", TWO).await);
        shop.hear(&Pull { open: false, ..pull(ONE) }).await;
        assert!(shop.push("search", TWO).await);
    })
    .await;
}

/// The branch of a fork can have the name of one here.
#[tokio::test]
async fn a_fork_does_not_take_the_place_of_a_branch() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 2))).await;
        assert!(shop.push("search", ONE).await);
        assert_eq!(shop.hear(&fork(ONE)).await, 1);
        let mut open = shop.open().await;
        open.sort();
        assert_eq!(open, [(OF_BRANCH, "search".into()), (12, "search".into())]);
        assert!(shop.push("search", TWO).await);
    })
    .await;
}

#[tokio::test]
async fn a_push_is_for_every_app_that_wants_the_branch() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let push = |branch: &str| Pushed {
            repo: "Acme/Shop".into(),
            branch: branch.into(),
            commit: ONE.into(),
            message: Some("Add search\n\nMore".into()),
        };
        let hear =
            async |branch: &str| pushed(&shop.cx, &shop.connection, &push(branch)).await.unwrap();
        assert_eq!(hear("search").await, 0);
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 2))).await;
        // The app itself follows this one.
        assert_eq!(hear("main").await, 0);
        assert_eq!(hear("refs/tags/v1").await, 0);
        assert_eq!((hear("search").await, hear("search").await), (1, 1));
        let [job] = shop.waiting(BRANCHES).await.try_into().unwrap();
        assert_eq!(job["pushes"].as_array().unwrap().len(), 1);
        let first = &job["pushes"][0];
        assert_eq!((&first["branch"], &first["commit"]), (&json!("search"), &json!(ONE)));
        assert_eq!(first["message"], "Add search");
        // Nothing to look at yet.
        assert_eq!(look_later(&shop.cx, &shop.connection).await.unwrap(), 0);

        shop.push("search", ONE).await;
        assert_eq!(look_later(&shop.cx, &shop.connection).await.unwrap(), 1);
        let stranger = Team::add(&shop.cx, "other").await;
        let foreign = connections::Model { team_id: stranger.id, ..shop.connection.clone() };
        assert_eq!(look_later(&shop.cx, &foreign).await.unwrap(), 0);
        assert_eq!(pushed(&shop.cx, &foreign, &push("search")).await.unwrap(), 0);
        // The copy first takes over the settings of its app, so it does not hear of the push itself.
        let actor = Actor::system("git");
        let push = push("search");
        let direct = crate::areas::git::received(&shop.cx, &actor, &shop.connection, &push);
        assert_eq!(direct.await.unwrap(), 0);
    })
    .await;
}

/// Whoever knows the hook secret of a connection can make up names, and all teams share the queue.
#[tokio::test]
async fn made_up_branches_do_not_fill_the_queue() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 10))).await;
        let hear = async |branch: String, commit: &str| {
            let (repo, commit) = ("acme/shop".to_owned(), commit.to_owned());
            let push = Pushed { repo, branch, commit, message: None };
            pushed(&shop.cx, &shop.connection, &push).await.unwrap()
        };
        for number in 0..100 {
            hear(format!("made-up-{number}"), ONE).await;
        }
        assert_eq!(hear("long".repeat(100), ONE).await, 0);
        hear("made-up-3".into(), TWO).await;
        let [job] = shop.waiting(BRANCHES).await.try_into().unwrap();
        let mut job: BranchJob = serde_json::from_value(job).unwrap();
        assert_eq!(job.pushes.len(), 20);
        assert_eq!((&*job.pushes[3].branch, &*job.pushes[3].commit), ("made-up-3", TWO));

        // What `engine` looks for again gives way to a newer push, and keeps what is missing.
        job.pushes.truncate(4);
        job.pushes[3] = BranchPush { commit: ONE.into(), tries: 2, ..job.pushes[3].clone() };
        job.missing.insert("gone".into(), 5);
        let tx = shop.cx.db.begin_write().await.unwrap();
        let app = Found::find(&*tx, &shop.app).await.unwrap().service;
        save_job(&tx, &app.server_id, job, i64::MAX).await.unwrap();
        tx.commit().await.unwrap();
        let [job] = shop.waiting(BRANCHES).await.try_into().unwrap();
        assert_eq!(
            (&job["pushes"][3]["commit"], &job["missing"]["gone"]),
            (&json!(TWO), &json!(5))
        );
    })
    .await;
}

/// Such as another database than the real one, which nobody may lose without noticing.
#[tokio::test]
async fn what_a_person_set_on_a_preview_stays_when_it_gets_a_pull_request() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.env(ScopeType::Service, &shop.app, "DATABASE_URL", "real").await;
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 2))).await;
        assert!(shop.push("search", ONE).await);
        let (row, _, copy) = shop.one().await;
        shop.env(ScopeType::Service, &copy.id, "DATABASE_URL", "for-tests").await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        gate::save(&tx, &copy.id, true).await.unwrap();
        tx.commit().await.unwrap();
        let same = async |number: i64, open: bool| {
            let (now, details, service) = shop.one().await;
            assert_eq!(
                (&now.id, now.pull_request, now.closed_at.is_none()),
                (&row.id, number, open)
            );
            assert_eq!((&details.copy_id, &service.slug), (&copy.id, &copy.slug));
            assert!(!open || gate::is_on(shop.cx.db.read(), &copy.id).await.unwrap());
        };

        assert_eq!(shop.hear(&pull(TWO)).await, 1);
        same(12, true).await;
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        let expected = pairs(&[("DATABASE_URL", "for-tests"), ("PODNEST_PULL_REQUEST", "12")]);
        assert_eq!(shop.env_of(&deploy).await, expected);
        assert_eq!(shop.hear(&Pull { open: false, ..pull(TWO) }).await, 1);
        same(12, false).await;
        // The branch goes on without its pull request, and a new one takes it over again.
        assert!(shop.push("search", ONE).await);
        same(OF_BRANCH, true).await;
        assert_eq!(shop.hear(&Pull { number: 13, ..pull(TWO) }).await, 1);
        same(13, true).await;
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        let expected = pairs(&[("DATABASE_URL", "for-tests"), ("PODNEST_PULL_REQUEST", "13")]);
        assert_eq!(shop.env_of(&deploy).await, expected);
    })
    .await;
}

#[tokio::test]
async fn a_pull_request_has_one_preview() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        assert_eq!(shop.hear(&pull(ONE)).await, 1);
        let first = shop.one().await.0.id;
        // Its branch has another name now, and one with that name has a preview already.
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 5))).await;
        assert!(shop.push("renamed", ONE).await);
        shop.hear(&Pull { open: false, ..pull(ONE) }).await;
        assert_eq!(shop.hear(&Pull { branch: "renamed".into(), ..pull(TWO) }).await, 1);
        let all = shop.all().await;
        let of_pull: Vec<_> = all.iter().filter(|row| row.pull_request == 12).collect();
        let [row] = of_pull.try_into().unwrap();
        assert!(row.closed_at.is_none() && row.id != first && row.branch == "renamed");
        assert_eq!(all.len(), 2);

        // The code of a fork never gets a copy that had the env vars, nor the other way round.
        assert_eq!(shop.hear(&Pull { number: 14, ..fork(ONE) }).await, 1);
        let strange = shop.all().await.into_iter().find(|row| row.pull_request == 14).unwrap();
        shop.hear(&Pull { number: 14, open: false, ..fork(ONE) }).await;
        assert!(shop.push("search", TWO).await);
        let all = shop.all().await;
        let kept = all.iter().find(|row| row.id == strange.id).unwrap();
        assert!(kept.pull_request == 14 && kept.closed_at.is_some());
        assert_eq!(all.iter().find(|row| row.id == first).unwrap().closed_at, None);
    })
    .await;
}

#[tokio::test]
async fn undo_brings_back_what_was_wanted() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(SetPreviews::of_branches(&shop.app, branches(&["fix/*"], 2))).await;
        let before = Wanted::read(shop.cx.db.read(), &shop.app).await.unwrap();
        let change = SetPreviews {
            service_id: shop.app.clone(),
            on: Some(false),
            branches: Some(Branches::default()),
            comments: Some(false),
            only_touched: Some(true),
            label: None,
            any_base: Some(true),
        };
        let outcome = run(&shop.cx, &shop.team.owner, change).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = outcome else { panic!("it waits") };
        let quiet =
            Wanted { comments: false, only_touched: true, any_base: true, ..Wanted::default() };
        assert_eq!(Wanted::read(shop.cx.db.read(), &shop.app).await.unwrap(), quiet);
        crate::undo(&shop.cx, &shop.team.owner, &audit_event_id).await.unwrap();
        assert_eq!(Wanted::read(shop.cx.db.read(), &shop.app).await.unwrap(), before);
    })
    .await;
}

#[tokio::test]
async fn a_comment_belongs_to_one_pull_request_of_one_repository() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.hear(&pull(ONE)).await;
        let (mut row, ..) = shop.one().await;
        let db = shop.cx.db.read();
        assert_eq!(comment_on(db, &row, "acme/shop").await.unwrap(), None);
        save_comment(&shop.cx, &row, "acme/shop", "11").await.unwrap();
        assert_eq!(comment_on(db, &row, "acme/shop").await.unwrap().as_deref(), Some("11"));
        // Elsewhere, 11 can be somebody else's comment.
        assert_eq!(comment_on(db, &row, "acme/other").await.unwrap(), None);
        row.pull_request += 1;
        assert_eq!(comment_on(db, &row, "acme/shop").await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn a_preview_knows_the_number_of_its_pull_request() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.act(SetPreviews::of_branches(&shop.app, branches(&[], 5))).await;
        shop.hear(&pull(ONE)).await;
        shop.hear(&Pull { number: 8, ..fork(TWO) }).await;
        shop.push("blue-sky", ONE).await;
        let name = "PODNEST_PULL_REQUEST";
        for row in shop.all().await {
            let details = Details::find(shop.cx.db.read(), &row.id).await.unwrap();
            if details.from_fork {
                let (id, commit_sha) = (row.id.clone(), TWO.to_owned());
                shop.act(ApprovePreview { id, commit_sha, actor_id: None }).await;
            } else {
                shop.act(CreateDeploy::new(&details.copy_id, None)).await;
            }
            let last = || async {
                let deploys = shop.deploys().await;
                let of_copy = deploys.into_iter().filter(|it| it.service_id == details.copy_id);
                let last = of_copy.max_by_key(|it| it.number).unwrap();
                let env = shop.env_of(&last.id).await;
                env.into_iter().find(|(key, _)| key == name).map(|(_, value)| value)
            };
            let number = (row.pull_request != OF_BRANCH).then(|| row.pull_request.to_string());
            assert_eq!(last().await, number, "{}", row.branch);

            // What a person sets wins.
            if row.pull_request == 12 {
                shop.env(ScopeType::Service, &details.copy_id, name, "mine").await;
                shop.act(CreateDeploy::new(&details.copy_id, None)).await;
                assert_eq!(last().await.as_deref(), Some("mine"));
            }
        }
        let live = shop.act(CreateDeploy::new(&shop.app, None)).await.id;
        assert!(shop.env_of(&live).await.iter().all(|(key, _)| key != name));
    })
    .await;
}

/// A preview runs code that nobody of the first team agreed to.
#[tokio::test]
async fn a_preview_of_an_app_in_the_servers_network_is_not_there() {
    use crate::areas::host_network::{self, ChangeHostNetwork};
    both(|db| async move {
        let shop = Shop::new(db.clone()).await;
        let mut fits = ChangeService::new(&shop.app);
        fits.settings =
            [("reach".to_owned(), json!("nobody")), ("stop_first".to_owned(), json!(true))].into();
        shop.act(fits).await;
        shop.act(ChangeHostNetwork { service_id: shop.app.clone(), on: true }).await;
        shop.hear(&pull(ONE)).await;
        let (_, _, copy) = shop.one().await;
        assert!(host_network::is_on(db.read(), &shop.app).await.unwrap());
        assert!(!host_network::may_be_there(db.read(), &copy.id).await.unwrap());
        let on = ChangeHostNetwork { service_id: copy.id.clone(), on: true };
        let refused = run(&shop.cx, &shop.team.owner, on).await.map(drop).unwrap_err();
        assert!(refused.public_message().contains("preview"), "{refused}");
    })
    .await;
}
