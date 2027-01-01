use podnest_db::{
    Db,
    entities::environments,
    kinds::{ServiceKind, SourceKind},
    sea_orm::EntityTrait,
    testing::both,
};
use ssh_key::PrivateKey;

use super::*;
use crate::{
    Outcome,
    areas::{
        copies::DuplicateService,
        projects::CreateProject,
        services::{ChangeService, CreateService},
    },
    run,
    testing::Team,
    undo,
};

const REPO: &str = "git@git.example:acme/shop.git";
const HOST: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
const OTHER: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILM+rvN+ot98qgEN796jTiQfZfG1KaT0PtFDJ/XFSqti";

fn done<T>(outcome: Outcome<T>) -> (T, String) {
    match outcome {
        Outcome::Done { value, audit_event_id } => (value, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

fn git(repo: &str) -> SourceSpec {
    SourceSpec { repo: Some(repo.into()), ..SourceSpec::of(SourceKind::Git) }
}

async fn app(db: Db, source: SourceSpec) -> (Cx, Team, String) {
    let (cx, team) = Team::new(db).await;
    done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await.unwrap());
    let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
    let mut new = CreateService::new(&environment.id, ServiceKind::App, "Web");
    new.source = Some(source);
    let id = done(run(&cx, &team.owner, new).await.unwrap()).0.id;
    (cx, team, id)
}

fn make(id: &str) -> CreateDeployKey {
    CreateDeployKey { service_id: id.into() }
}

fn remove(id: &str) -> DeleteDeployKey {
    DeleteDeployKey { service_id: id.into() }
}

async fn source_to(cx: &Cx, team: &Team, id: &str, repo: &str) {
    let mut change = ChangeService::new(id);
    change.source = Some(git(repo));
    done(run(cx, &team.owner, change).await.unwrap());
}

#[tokio::test]
async fn a_key_is_made_and_only_its_public_half_is_readable() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone(), git(REPO)).await;
        assert!(run(&cx, &team.member, make(&id)).await.is_err());
        let (made, _) = done(run(&cx, &team.admin, make(&id)).await.unwrap());
        assert!(made.public_key.starts_with("ssh-ed25519 "), "{}", made.public_key);

        let key = of(db.read(), &id).await.unwrap().unwrap();
        assert_eq!((&key.public_key, &*key.repo), (&made.public_key, REPO));
        let private = key.private(&cx, &id).unwrap();
        let parsed = PrivateKey::from_openssh(private.expose()).unwrap();
        let public = parsed.public_key().to_openssh().unwrap();
        assert_eq!(public, key.public_key);
        // What is in the database, and what a log would show.
        let row = settings::Entity::find()
            .filter(settings::Column::Key.eq(format!("deploy_keys:{id}")))
            .one(db.read())
            .await
            .unwrap()
            .unwrap();
        for text in [format!("{row:?}"), format!("{key:?}"), serde_json::to_string(&made).unwrap()]
        {
            assert!(!text.contains("PRIVATE KEY"), "{text}");
        }
        // The sealed half is of no use for another app.
        assert!(key.private(&cx, "svc_other").is_err());

        // A second one would silently stop the first.
        let error = run(&cx, &team.admin, make(&id)).await.unwrap_err();
        assert!(error.public_message().contains("already"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_approval_for_it() {
    assert_eq!(make("a").risk(), Risk::Risky);
    assert_eq!(remove("a").risk(), Risk::Risky);
    assert_eq!(ForgetHostKey { service_id: "a".into() }.risk(), Risk::Risky);
    assert_eq!(RestoreDeployKey::RISK, Risk::Risky);
}

#[tokio::test]
async fn only_an_ssh_address_gets_one() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone(), git("https://git.example/acme/shop.git")).await;
        let error = run(&cx, &team.owner, make(&id)).await.unwrap_err();
        assert!(error.public_message().contains("git@"), "{error}");
        for repo in ["ssh://git@git.example:2222/acme/shop.git", REPO] {
            source_to(&cx, &team, &id, repo).await;
            done(run(&cx, &team.owner, make(&id)).await.unwrap());
            done(run(&cx, &team.owner, remove(&id)).await.unwrap());
        }
    })
    .await;
    // With a connection, an address has other rules.
    let connected = SourceSpec { connection_id: Some("con_1".into()), ..git("git@x:y") };
    assert!(!connected.is_over_ssh());
    assert!(
        !SourceSpec { repo: Some("a@b:c".into()), ..SourceSpec::of(SourceKind::Image) }
            .is_over_ssh()
    );
}

#[tokio::test]
async fn undo_takes_it_back_and_brings_it_back() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone(), git(REPO)).await;
        let (_, made) = done(run(&cx, &team.owner, make(&id)).await.unwrap());
        undo(&cx, &team.owner, &made).await.unwrap();
        assert!(of(db.read(), &id).await.unwrap().is_none());

        let (first, _) = done(run(&cx, &team.owner, make(&id)).await.unwrap());
        remember_host(&cx, &id, &first.public_key, HOST).await.unwrap();
        let before = of(db.read(), &id).await.unwrap();
        let (_, removed) = done(run(&cx, &team.owner, remove(&id)).await.unwrap());
        assert!(of(db.read(), &id).await.unwrap().is_none());
        undo(&cx, &team.owner, &removed).await.unwrap();
        let after = of(db.read(), &id).await.unwrap();
        assert_eq!(after, before);
        after.unwrap().private(&cx, &id).unwrap();

        // Not over a newer one.
        let (_, removed) = done(run(&cx, &team.owner, remove(&id)).await.unwrap());
        done(run(&cx, &team.owner, make(&id)).await.unwrap());
        undo(&cx, &team.owner, &removed).await.unwrap_err();
        done(run(&cx, &team.owner, remove(&id)).await.unwrap());
        run(&cx, &team.owner, remove(&id)).await.unwrap_err();
    })
    .await;
}

#[tokio::test]
async fn the_first_key_of_the_git_server_stays_until_a_person_forgets_it() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone(), git(REPO)).await;
        let (made, _) = done(run(&cx, &team.owner, make(&id)).await.unwrap());
        let forget = || ForgetHostKey { service_id: id.clone() };
        run(&cx, &team.owner, forget()).await.unwrap_err();

        let remember = async |public: &str, host: &str| remember_host(&cx, &id, public, host).await;
        assert_eq!(remember(&made.public_key, HOST).await.unwrap(), HOST);
        // Two deploys can meet the server at the same moment. The first one counts.
        assert_eq!(remember(&made.public_key, OTHER).await.unwrap(), HOST);
        // The key was replaced meanwhile.
        remember("ssh-ed25519 AAAA", OTHER).await.unwrap_err();

        assert!(run(&cx, &team.member, forget()).await.is_err());
        done(run(&cx, &team.admin, forget()).await.unwrap());
        assert_eq!(of(db.read(), &id).await.unwrap().unwrap().host_key, None);
        assert_eq!(remember(&made.public_key, OTHER).await.unwrap(), OTHER);
    })
    .await;
}

#[tokio::test]
async fn a_key_is_only_for_the_repository_it_was_made_for() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone(), git(REPO)).await;
        done(run(&cx, &team.owner, make(&id)).await.unwrap());
        let key = of(db.read(), &id).await.unwrap().unwrap();
        assert!(key.is_for(&git(REPO)));
        let main = SourceSpec { branch: Some("next".into()), ..git(REPO) };
        assert!(key.is_for(&main));
        for other in ["git@git.example:acme/secret.git", "git@evil.example:acme/shop.git"] {
            assert!(!key.is_for(&git(other)), "{other}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_copy_gets_the_key_sealed_for_itself() {
    both(|db| async move {
        let (cx, team, id) = app(db.clone(), git(REPO)).await;
        let (made, _) = done(run(&cx, &team.owner, make(&id)).await.unwrap());
        remember_host(&cx, &id, &made.public_key, HOST).await.unwrap();
        let copy = done(run(&cx, &team.owner, DuplicateService::new(&id, "Copy")).await.unwrap());
        let copy = copy.0.id;
        let (old, new) = (of(db.read(), &id).await.unwrap().unwrap(), of(db.read(), &copy).await);
        let new = new.unwrap().unwrap();
        assert_eq!(new.private(&cx, &copy).unwrap(), old.private(&cx, &id).unwrap());
        assert_eq!((new.host_key, new.repo), (old.host_key, old.repo));
    })
    .await;
}
