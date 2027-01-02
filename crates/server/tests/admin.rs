//! The commands for the server's terminal, run as a real program on a real database.

use std::{
    io::Write,
    process::{Command, Stdio},
    sync::Arc,
};

use podnest_actions::{
    Actor, Cx, LOCAL_SERVER,
    areas::{
        dashboard_addresses::{SetDashboardAddresses, read},
        projects::CreateProject,
        services::CreateService,
        system::ChangeEmail,
        tunnel::{Login, SwitchTunnelOn, wanted},
    },
    first_broken_record, run,
    testing::Team,
    undo,
};
use podnest_api::routes::auth::password::check_password;
use podnest_core::{SecretBox, new_id};
use podnest_db::{
    Db,
    entities::{audit_events, domains, environments, passkeys, services, sessions, users},
    kinds::ServiceKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, PaginatorTrait,
        QueryOrder,
    },
    testing::both_urls,
    values::Json,
};
use serde_json::json;

const OWNER: &str = "role_owner@team.example";
const MEMBER: &str = "role_member@team.example";
const PASSWORD: &str = "a brand new password";

struct Install {
    url: String,
    folder: tempfile::TempDir,
    cx: Cx,
    team: Team,
}

struct Done {
    ok: bool,
    text: String,
}

impl Install {
    async fn new(url: String) -> Self {
        let (cx, team) = Team::new(Db::connect(&url).await.unwrap()).await;
        Self { url, folder: tempfile::tempdir().unwrap(), cx, team }
    }

    /// Runs `podnest-server admin …` with `input` typed in.
    fn admin(&self, args: &[&str], input: &str) -> Done {
        let mut program = Command::new(env!("CARGO_BIN_EXE_podnest-server"))
            .arg("admin")
            .args(args)
            .env("PODNEST_DATA_DIR", self.folder.path())
            .env("PODNEST_DATABASE_URL", &self.url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The program may end without reading it.
        program.stdin.take().unwrap().write_all(input.as_bytes()).ok();
        let done = program.wait_with_output().unwrap();
        let text = [done.stdout, done.stderr].concat();
        Done { ok: done.status.success(), text: String::from_utf8(text).unwrap() }
    }

    async fn user(&self, id: &str) -> users::Model {
        users::Entity::find_by_id(id).one(self.cx.db.read()).await.unwrap().unwrap()
    }

    async fn is_password(&self, id: &str, password: &str) -> bool {
        let hash = self.user(id).await.password_hash.map(|hash| hash.as_str().to_owned());
        check_password(password.into(), hash).await.unwrap()
    }

    /// Signs both people in, and gives the owner a passkey and two-factor codes.
    async fn sign_in_everyone(&self) {
        let tx = self.cx.db.begin_write().await.unwrap();
        for person in [&self.team.owner, &self.team.member] {
            sessions::Entity::insert(sessions::ActiveModel {
                id: Set(new_id("ses")),
                user_id: Set(person.id.clone()),
                token_hash: Set(new_id("hash")),
                last_seen_at: Set(0),
                expires_at: Set(i64::MAX),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        }
        passkeys::Entity::insert(passkeys::ActiveModel {
            id: Set(new_id("pky")),
            user_id: Set(self.team.owner.id.clone()),
            credential_id: Set("lost".to_owned()),
            public_key: Set("{}".to_owned()),
            name: Set("Lost phone".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        let mut owner = self.user(&self.team.owner.id).await.into_active_model();
        owner.totp_sealed = Set(Some("sealed".to_owned().into()));
        owner.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Whose sessions are left.
    async fn signed_in(&self) -> Vec<String> {
        let rows = sessions::Entity::find().all(self.cx.db.read()).await.unwrap();
        rows.into_iter().map(|session| session.user_id).collect()
    }

    async fn last_record(&self) -> audit_events::Model {
        let newest = audit_events::Entity::find().order_by_desc(audit_events::Column::Sequence);
        newest.one(self.cx.db.read()).await.unwrap().expect("a record")
    }
}

#[tokio::test]
async fn a_password_is_reset_and_everyone_who_used_the_old_one_is_out() {
    both_urls(async |url| {
        let install = Install::new(url).await;
        let owner = install.team.owner.id.clone();
        install.sign_in_everyone().await;

        // Written as a person might type it.
        let done = install.admin(&["reset-password", " Role_Owner@Team.example"], PASSWORD);
        assert!(done.ok, "{}", done.text);
        assert!(done.text.contains(OWNER) && !done.text.contains(PASSWORD), "{}", done.text);
        assert!(install.is_password(&owner, PASSWORD).await);
        assert_eq!(install.signed_in().await, std::slice::from_ref(&install.team.member.id));

        let record = install.last_record().await;
        assert_eq!(record.action, "system.reset_password");
        assert_eq!(record.actor_id.as_deref(), Some("terminal"));
        assert_eq!(record.target_id, Some(owner));
        assert_eq!(record.team_id, Some(install.team.id.clone()));
        assert!(!format!("{record:?}").contains("argon2"), "{record:?}");
        assert_eq!(first_broken_record(&install.cx.db).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn a_short_password_or_an_unknown_email_changes_nothing() {
    both_urls(async |url| {
        let install = Install::new(url).await;
        let owner = install.team.owner.id.clone();
        for (args, input, says) in [
            (&["reset-password", OWNER][..], "short", "at least 10"),
            (&["reset-password", OWNER], "", "at least 10"),
            (&["reset-password", "who@example.com"], PASSWORD, "No account has the email"),
            (&["reset-two-factor", "who@example.com"], "", "No account has the email"),
            (&["change-email", OWNER, "not an email"], "", "not an email address"),
            (&["change-email", OWNER, MEMBER], "", "already"),
        ] {
            let done = install.admin(args, input);
            assert!(!done.ok && done.text.contains(says), "{args:?}: {}", done.text);
        }
        assert!(!install.is_password(&owner, "short").await);
        assert_eq!(install.user(&owner).await.email, OWNER);
        let records = audit_events::Entity::find().count(install.cx.db.read()).await.unwrap();
        assert_eq!(records, 0);
    })
    .await;
}

#[tokio::test]
async fn without_an_email_it_takes_the_only_account_or_names_the_owners() {
    both_urls(async |url| {
        let install = Install::new(url.clone()).await;
        let done = install.admin(&["reset-password"], PASSWORD);
        assert!(!done.ok && done.text.contains(OWNER), "{}", done.text);
        assert!(!done.text.contains(MEMBER), "{}", done.text);

        let tx = install.cx.db.begin_write().await.unwrap();
        for person in [&install.team.admin, &install.team.member] {
            users::Entity::delete_by_id(&person.id).exec(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        let done = install.admin(&["reset-password"], PASSWORD);
        assert!(done.ok && done.text.contains(OWNER), "{}", done.text);
        assert!(install.is_password(&install.team.owner.id, PASSWORD).await);
    })
    .await;
}

#[tokio::test]
async fn a_lost_phone_no_longer_locks_anyone_out() {
    both_urls(async |url| {
        let install = Install::new(url).await;
        install.sign_in_everyone().await;
        let done = install.admin(&["reset-two-factor", OWNER], "");
        assert!(done.ok, "{}", done.text);
        let owner = install.user(&install.team.owner.id).await;
        assert!(owner.totp_sealed.is_none());
        assert_eq!(passkeys::Entity::find().count(install.cx.db.read()).await.unwrap(), 0);
        assert_eq!(install.signed_in().await, std::slice::from_ref(&install.team.member.id));
        assert_eq!(install.last_record().await.action, "system.reset_two_factor");
    })
    .await;
}

#[tokio::test]
async fn an_email_is_changed() {
    both_urls(async |url| {
        let install = Install::new(url).await;
        let done = install.admin(&["change-email", OWNER, "Ada@Example.com"], "");
        assert!(done.ok && done.text.contains("ada@example.com"), "{}", done.text);
        assert_eq!(install.user(&install.team.owner.id).await.email, "ada@example.com");
        assert_eq!(install.last_record().await.action, "system.change_email");
    })
    .await;
}

#[tokio::test]
async fn an_owner_cannot_undo_what_the_terminal_changed() {
    both_urls(async |url| {
        let install = Install::new(url).await;
        let (cx, member) = (&install.cx, &install.team.member.id);
        // Not through the program, because that has a key of its own here.
        let action = ChangeEmail { user_id: member.clone(), email: "new@example.com".to_owned() };
        run(cx, &Actor::system("terminal"), action).await.unwrap();
        let record = install.last_record().await;
        let error = undo(cx, &install.team.owner, &record.id).await.unwrap_err();
        assert!(error.public_message().contains("podnest-admin change-email"), "{error}");
        assert_eq!(install.user(member).await.email, "new@example.com");
    })
    .await;
}

#[tokio::test]
async fn it_switches_a_lost_tunnel_off() {
    both_urls(|url| async move {
        let mut install = Install::new(url).await;
        let key = install.folder.path().join("secret.key");
        install.cx.secrets = Arc::new(SecretBox::load_or_create(&key).unwrap());
        let none = install.admin(&["tunnel-off"], "");
        assert!(!none.ok && none.text.contains("already off"), "{}", none.text);

        let token = "a-token-of-cloudflare";
        let login = Login::Account { api_token: token.into() };
        let on = SwitchTunnelOn::new(LOCAL_SERVER, login);
        run(&install.cx, &install.team.owner, on).await.unwrap();
        let done = install.admin(&["tunnel-off"], "");
        assert!(done.ok, "{}", done.text);
        assert!(!done.text.contains(token));
        assert!(wanted(&install.cx).await.unwrap().is_none());
        assert_eq!(first_broken_record(&install.cx.db).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn it_opens_a_dashboard_that_only_lost_addresses_could_open() {
    both_urls(async |url| {
        let install = Install::new(url).await;
        let owner = &install.team.owner;
        let lost = "203.0.113.7".to_owned();
        let only =
            SetDashboardAddresses { allow: vec![lost.clone()], from: Some(lost.parse().unwrap()) };
        run(&install.cx, owner, only).await.unwrap();
        assert_eq!(read(install.cx.db.read()).await.unwrap(), [lost]);

        let done = install.admin(&["open-dashboard"], "");
        assert!(done.ok, "{}", done.text);
        assert!(read(install.cx.db.read()).await.unwrap().is_empty());
        // Nobody brings the list back by accident.
        let record = install.last_record().await;
        undo(&install.cx, owner, &record.id).await.unwrap_err();
    })
    .await;
}

#[tokio::test]
async fn it_finds_apps_whose_domain_podnest_wants_for_itself() {
    both_urls(|url| async move {
        let install = Install::new(url).await;
        let (cx, owner) = (&install.cx, &install.team.owner);
        run(cx, owner, CreateProject::new(&install.team.id, "Shop")).await.unwrap();
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        let app = CreateService::new(environment.id, ServiceKind::App, "Shop");
        run(cx, owner, app).await.unwrap();
        let app = services::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        let tx = cx.db.begin_write().await.unwrap();
        domains::Entity::insert(domains::ActiveModel {
            id: Set(new_id("dom")),
            service_id: Set(app.id),
            host: Set("shop.example.com".to_owned()),
            path: Set("/".to_owned()),
            headers: Set(Json(json!({}))),
            access_rules: Set(Json(json!({}))),
            status: Set("live".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        for (dashboard, apps, free) in [
            ("deploy.example.com", "apps.example.com", true),
            ("shop.example.com", "apps.example.com", false),
            ("deploy.example.net", "example.com", false),
            ("deploy.example.net", "shop.example.com", false),
            ("deploy.example.net", "hop.example.com", true),
        ] {
            let done = install.admin(&["check-domains", dashboard, apps], "");
            assert_eq!(done.ok, free, "{dashboard} {apps}: {}", done.text);
            assert_eq!(done.text.contains("shop.example.com"), !free, "{}", done.text);
        }
    })
    .await;
}
