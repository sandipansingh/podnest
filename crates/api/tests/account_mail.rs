//! Changing one's own name and email, and "Forgot password", with a mail server of our own.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use common::{Reply, Web};
use podnest_actions::{Actor, ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER, testing::Team};
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{audit_events, jobs, members, roles, scim_users, undo_steps, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        sea_query::Expr,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{sleep, timeout},
};

const OWNER: &str = "role_owner@team.example";
const MEMBER: &str = "role_member@team.example";
const PASSWORD: &str = "correct horse battery";
const NEW: &str = "a new long password";

#[derive(Clone, Debug)]
struct Mail {
    to: String,
    text: String,
}

/// Takes every email, and keeps it.
#[derive(Clone)]
struct MailServer {
    port: u16,
    all: Arc<Mutex<Vec<Mail>>>,
}

impl MailServer {
    async fn start() -> Self {
        podnest_integrations::network::allow_this_machine();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self { port: listener.local_addr().unwrap().port(), all: Arc::default() };
        let all = server.all.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let all = all.clone();
                tokio::spawn(async move {
                    let (read, mut write) = socket.split();
                    let mut read = BufReader::new(read).lines();
                    write.write_all(b"220 stand-in\r\n").await.unwrap();
                    let (mut to, mut text) = (Vec::new(), None::<String>);
                    while let Ok(Some(line)) = read.next_line().await {
                        let answer = if let Some(whole) = &mut text {
                            if line != "." {
                                whole.push_str(&line);
                                whole.push('\n');
                                continue;
                            }
                            let text = readable(&text.take().unwrap());
                            all.lock().unwrap().push(Mail { to: to.join(","), text });
                            "250 kept"
                        } else if let Some(one) = line.strip_prefix("RCPT TO:") {
                            to.push(one.trim_matches(['<', '>']).to_owned());
                            "250 ok"
                        } else {
                            match line.split(' ').next().unwrap_or_default() {
                                "DATA" => {
                                    text = Some(String::new());
                                    "354 go on"
                                }
                                "QUIT" => "221 bye",
                                _ => "250 ok",
                            }
                        };
                        write.write_all(format!("{answer}\r\n").as_bytes()).await.unwrap();
                    }
                });
            }
        });
        server
    }

    fn count(&self) -> usize {
        self.all.lock().unwrap().len()
    }

    /// Waits for the email with this number, from 0.
    async fn get(&self, number: usize) -> Mail {
        let wait = async {
            loop {
                if let Some(mail) = self.all.lock().unwrap().get(number).cloned() {
                    return mail;
                }
                sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(Duration::from_secs(10), wait).await.expect("an email")
    }

    /// Nothing more comes, however long one waits.
    async fn stays_at(&self, count: usize) {
        sleep(Duration::from_millis(300)).await;
        assert_eq!(self.count(), count, "{:?}", self.all.lock().unwrap());
    }
}

/// Long lines are broken with `=` at the end, and `=` itself is written `=3D`.
fn readable(text: &str) -> String {
    text.replace("=\n", "").replace("=3D", "=")
}

fn after<'a>(text: &'a str, start: &str) -> &'a str {
    let rest = text.split_once(start).unwrap_or_else(|| panic!("no {start} in {text}")).1;
    rest.split_whitespace().next().unwrap()
}

async fn join(web: &Web, team: &str, user: &str, role: &str) {
    let tx = web.cx.db.begin_write().await.unwrap();
    members::Entity::insert(members::ActiveModel {
        id: Set(new_id("mbr")),
        team_id: Set(team.to_owned()),
        user_id: Set(user.to_owned()),
        role_id: Set(role.to_owned()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

struct Install {
    web: Web,
    team: Team,
    mail: MailServer,
    target: String,
}

impl Install {
    /// The Owner has chosen an email connection, and all people have a password.
    async fn new(db: Db) -> Self {
        let install = Self::without_mail(db).await;
        install.choose(&install.team.owner, json!(install.target)).await.is(200);
        install
    }

    async fn without_mail(db: Db) -> Self {
        let (web, team) = Web::with_team(db.clone()).await;
        let mail = MailServer::start().await;
        let hash = podnest_api::routes::auth::password::hash_password(PASSWORD.into());
        let hash = hash.await.unwrap();
        let tx = db.begin_write().await.unwrap();
        for user in users::Entity::find().all(&*tx).await.unwrap() {
            let mut user = user.into_active_model();
            user.password_hash = Set(Some(hash.clone().into()));
            user.update(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        let target = Self::connection(&web, &team, &mail).await;
        Self { web, team, mail, target }
    }

    async fn connection(web: &Web, team: &Team, mail: &MailServer) -> String {
        let owner = web.session(&team.owner).await;
        let new = json!({
            "team_id": team.id, "provider": "email", "name": "Mail", "events": ["deploy.failed"],
            "settings": {
                "host": "127.0.0.1", "port": mail.port.to_string(), "security": "none",
                "from": "Podnest <podnest@example.com>", "to": "ops@example.com",
            },
        });
        let done = web.call(&owner, "POST /notification-targets", new).await.is(200);
        done["id"].as_str().unwrap().to_owned()
    }

    /// Chooses a connection as it is now.
    async fn choose(&self, person: &Actor, target: Value) -> Reply {
        let seen = self.look().await["choices"].as_array().unwrap().clone();
        let seen = seen.iter().find(|one| one["id"] == target).map(|one| one["mark"].clone());
        self.choose_seen(person, target, seen.unwrap_or_else(|| json!("not seen"))).await
    }

    async fn choose_seen(&self, person: &Actor, target: Value, mark: Value) -> Reply {
        let session = self.web.session(person).await;
        let body = json!({ "target_id": target, "mark": mark });
        self.web.call(&session, "PUT /account-mail", body).await
    }

    async fn look(&self) -> Value {
        let owner = self.web.session(&self.team.owner).await;
        self.web.call(&owner, "GET /account-mail", Value::Null).await.is(200)
    }

    async fn post(&self, cookie: &str, path: &str, body: Value) -> Reply {
        self.web.call(cookie, &format!("POST {path}"), body).await
    }

    async fn forgot(&self, email: &str) -> Reply {
        self.post("", "/sign-in/forgot-password", json!({ "email": email })).await
    }

    /// Asks for a link and takes the ticket out of the email with this number.
    async fn ticket(&self, email: &str, number: usize) -> String {
        self.forgot(email).await.is(202);
        let mail = self.mail.get(number).await;
        assert_eq!(mail.to, email);
        let link = after(&mail.text, "https://deploy.example.com/sign-in/new-password#");
        // As a browser reads it, where a + is a space.
        let (name, ticket) = form_urlencoded::parse(link.as_bytes()).next().unwrap();
        assert_eq!(name, "ticket");
        ticket.into_owned()
    }

    async fn new_password(&self, ticket: &str, password: &str) -> Reply {
        let body = json!({ "ticket": ticket, "password": password });
        self.post("", "/sign-in/new-password", body).await
    }

    async fn sign_in(&self, email: &str, password: &str) -> Reply {
        self.post("", "/sign-in", json!({ "email": email, "password": password })).await
    }

    async fn available(&self) -> bool {
        let answer = self.web.call("", "GET /sign-in/forgot-password", Value::Null).await;
        answer.is(200)["available"].as_bool().unwrap()
    }

    async fn change_user(&self, id: &str, change: impl FnOnce(&mut users::ActiveModel)) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        let user = users::Entity::find_by_id(id).one(&*tx).await.unwrap().unwrap();
        let mut user = user.into_active_model();
        change(&mut user);
        user.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn made_by_scim(&self, user_id: &str) {
        let tx = self.web.cx.db.begin_write().await.unwrap();
        scim_users::Entity::insert(scim_users::ActiveModel {
            id: Set(new_id("scu")),
            team_id: Set(self.team.id.clone()),
            user_id: Set(user_id.to_owned()),
            user_name: Set(user_id.to_owned()),
            email: Set("somebody@example.com".to_owned()),
            created_account: Set(true),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn a_forgotten_password_is_replaced_once() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        assert!(install.available().await);
        let session = install.web.session(&install.team.member).await;
        let ticket = install.ticket(MEMBER, 0).await;
        // Two links at once: the second one ends with the first.
        let other = install.ticket(MEMBER, 1).await;

        let short = install.new_password(&ticket, "short").await.is(400);
        assert_eq!(short["error"]["field"], "password");
        let done = install.new_password(&ticket, NEW).await;
        assert_eq!((done.status, done.cookie), (204, None), "{}", done.text);
        for old in [&ticket, &other] {
            install.new_password(old, "yet another password").await.fails(403, "forbidden");
        }
        install.web.call(&session, "GET /me", Value::Null).await.fails(401, "signed_out");
        install.sign_in(MEMBER, PASSWORD).await.fails(401, "signed_out");
        install.sign_in(MEMBER, NEW).await.is(200);

        let told = install.mail.get(2).await;
        assert!(told.text.contains("Subject: Your password was changed"), "{}", told.text);
        // Neither the link nor the password is kept anywhere.
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let steps = undo_steps::Entity::find().all(db.read()).await.unwrap();
        let jobs = jobs::Entity::find().all(db.read()).await.unwrap();
        let kept = format!("{events:?}{steps:?}{jobs:?}");
        for secret in [ticket.as_str(), NEW, "$argon2"] {
            assert!(!kept.contains(secret), "{kept}");
        }
        for name in ["sign_in.forgot_password", "me.reset_forgotten_password"] {
            assert!(events.iter().any(|event| event.action == name), "{name}");
        }
    })
    .await;
}

#[tokio::test]
async fn nobody_learns_whether_an_account_exists() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.change_user(&install.team.admin.id, |user| user.disabled_at = Set(Some(1))).await;
        let known = install.forgot(MEMBER).await;
        let unknown = install.forgot("nobody@example.com").await;
        let disabled = install.forgot("role_admin@team.example").await;
        for other in [&unknown, &disabled] {
            assert_eq!((known.status, &known.text), (other.status, &other.text));
        }
        install.mail.get(0).await;
        install.mail.stays_at(1).await;
    })
    .await;
}

#[tokio::test]
async fn a_link_ends_after_half_an_hour_and_with_a_new_email() {
    both(|db| async move {
        let install = Install::new(db).await;
        let ticket = install.ticket(MEMBER, 0).await;
        let member = &install.team.member.id;
        install.change_user(member, |user| user.email = Set("new@example.com".into())).await;
        install.new_password(&ticket, NEW).await.fails(403, "forbidden");
        install.change_user(member, |user| user.email = Set(MEMBER.into())).await;
        install.team.clock.advance(Duration::from_secs(30 * 60));
        install.new_password(&ticket, NEW).await.fails(403, "forbidden");
        install.sign_in(MEMBER, PASSWORD).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_new_password_does_not_get_around_a_code() {
    both(|db| async move {
        let install = Install::new(db).await;
        let session = install.web.fresh_session(&install.team.member).await;
        let new = install.post(&session, "/me/two-factor", Value::Null).await.is(200);
        let secret = totp_rs::Secret::try_from_base32(new["secret"].as_str().unwrap()).unwrap();
        let totp = totp_rs::Builder::new().with_secret(secret).build_noncompliant();
        let now = install.web.cx.clock.now_ms() as u64 / 1000;
        let confirm = json!({ "id": new["id"], "code": totp.generate(now).to_string() });
        install.post(&session, "/me/two-factor/confirm", confirm).await.is(200);

        let ticket = install.ticket(MEMBER, 0).await;
        assert_eq!(install.new_password(&ticket, NEW).await.status, 204);
        let first = install.sign_in(MEMBER, NEW).await;
        assert!(first.cookie.is_none());
        assert!(first.is(202)["ticket"].is_string());
    })
    .await;
}

/// People of a strict team, and accounts that SCIM made, whose email a stolen SCIM token can change.
#[tokio::test]
async fn an_account_of_a_company_gets_no_link() {
    both(|db| async move {
        let install = Install::new(db).await;
        // A link from before the person joined.
        let ticket = install.ticket(MEMBER, 0).await;
        let session = install.web.fresh_session(&install.team.member).await;
        install.web.join_strict_team(&install.team.member.id, ROLE_MEMBER).await;
        install.new_password(&ticket, NEW).await.fails(409, "conflict");
        install.made_by_scim(&install.team.admin.id).await;
        for (number, email) in [(1, MEMBER), (2, "role_admin@team.example")] {
            install.forgot(email).await.is(202);
            let mail = install.mail.get(number).await;
            assert!(mail.text.contains("Your company manages"), "{}", mail.text);
            assert!(!mail.text.contains("ticket"), "{}", mail.text);
        }
        let new = json!({ "email": "new@example.com" });
        install.post(&session, "/me/email", new).await.fails(409, "conflict");

        // SCIM cannot change the email of an Owner.
        install.made_by_scim(&install.team.owner.id).await;
        install.ticket(OWNER, 3).await;
    })
    .await;
}

#[tokio::test]
async fn an_account_without_a_password_gets_none() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.change_user(&install.team.member.id, |user| user.password_hash = Set(None)).await;
        install.forgot(MEMBER).await.is(202);
        let mail = install.mail.get(0).await;
        assert!(mail.text.contains("It has no password"), "{}", mail.text);
        assert!(!mail.text.contains("ticket"), "{}", mail.text);
    })
    .await;
}

#[tokio::test]
async fn a_mailbox_cannot_be_filled() {
    both(|db| async move {
        let install = Install::new(db).await;
        for _ in 0..3 {
            install.forgot(MEMBER).await.is(202);
        }
        install.forgot(MEMBER).await.fails(429, "too_many");
        // Also for an address without an account, or it would say that there is none.
        for _ in 0..3 {
            install.forgot("nobody@example.com").await.is(202);
        }
        install.forgot("nobody@example.com").await.fails(429, "too_many");
        // It does not keep the person from signing in.
        install.sign_in(MEMBER, PASSWORD).await.is(200);
        install.mail.get(2).await;
        install.mail.stays_at(3).await;
    })
    .await;
}

#[tokio::test]
async fn an_address_gets_only_so_many_tries() {
    both(|db| async move {
        let install = Install::new(db).await;
        let from = |path: &str, body: Value| {
            let mut request = common::request("", &format!("POST {path}"), body);
            request.headers_mut().insert("x-forwarded-for", "203.0.113.7".parse().unwrap());
            request
        };
        for number in 0..10 {
            let body = json!({ "email": format!("{number}@example.com") });
            install.web.send(from("/sign-in/forgot-password", body)).await.is(202);
        }
        let more = from("/sign-in/forgot-password", json!({ "email": MEMBER }));
        install.web.send(more).await.fails(429, "too_many");
        let guess = || json!({ "ticket": "made-up", "password": NEW });
        for _ in 0..10 {
            let guess = from("/sign-in/new-password", guess());
            install.web.send(guess).await.fails(403, "forbidden");
        }
        install.web.send(from("/sign-in/new-password", guess())).await.fails(429, "too_many");
    })
    .await;
}

#[tokio::test]
async fn an_email_changes_with_a_code_from_the_new_address() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let session = install.web.fresh_session(&install.team.member).await;
        let new = json!({ "email": " New@Example.com" });
        let plan = install.post(&session, "/me/email?plan=true", new.clone()).await.is(200);
        assert_eq!(plan["change"]["after"]["code_sent_to"], "new@example.com");
        assert_eq!(install.mail.count(), 0);
        let asked = install.post(&session, "/me/email", new).await.is(200);
        let mail = install.mail.get(0).await;
        assert_eq!(mail.to, "new@example.com");
        let code = after(&mail.text, "Code: ").to_owned();
        assert!(!asked.to_string().contains(&code.replace('-', "")));

        let confirm = |code: &str| json!({ "ticket": asked["ticket"], "code": code });
        let wrong = install.post(&session, "/me/email/confirm", confirm("AAAA-AAAA")).await;
        assert_eq!(wrong.is(400)["error"]["field"], "code");
        // The ticket is of no use to anybody else.
        let other = install.web.fresh_session(&install.team.admin).await;
        install.post(&other, "/me/email/confirm", confirm(&code)).await.fails(400, "invalid");
        let me = install.web.call(&session, "GET /me", Value::Null).await.is(200);
        assert_eq!(me["email"], MEMBER);

        let typed = code.to_lowercase().replace('-', " ");
        let done = install.post(&session, "/me/email/confirm", confirm(&typed)).await.is(200);
        install.sign_in("new@example.com", PASSWORD).await.is(200);
        install.sign_in(MEMBER, PASSWORD).await.fails(401, "signed_out");
        let told = install.mail.get(1).await;
        assert_eq!(told.to, MEMBER);
        assert!(told.text.contains("Your email was changed"), "{}", told.text);

        // Neither a second time nor back without a new check.
        install.post(&session, "/me/email/confirm", confirm(&code)).await.fails(409, "conflict");
        let undo = format!("/audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        let owner = install.web.session(&install.team.owner).await;
        install.post(&owner, &undo, Value::Null).await.fails(409, "conflict");
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let ticket = asked["ticket"].as_str().unwrap();
        assert!(!format!("{events:?}").contains(ticket));
    })
    .await;
}

#[tokio::test]
async fn an_address_of_another_account_is_refused_without_saying_so() {
    both(|db| async move {
        let install = Install::new(db).await;
        let session = install.web.fresh_session(&install.team.member).await;
        let taken = json!({ "email": OWNER });
        install.post(&session, "/me/email", taken).await.is(200);
        let mail = install.mail.get(0).await;
        assert_eq!(mail.to, OWNER);
        assert!(mail.text.contains("has it already"), "{}", mail.text);
        assert!(!mail.text.contains("Code"), "{}", mail.text);

        // Somebody else was faster.
        let asked = json!({ "email": "new@example.com" });
        let asked = install.post(&session, "/me/email", asked).await.is(200);
        let code = after(&install.mail.get(1).await.text, "Code: ").to_owned();
        let admin = &install.team.admin.id;
        install.change_user(admin, |user| user.email = Set("new@example.com".into())).await;
        let confirm = json!({ "ticket": asked["ticket"], "code": code });
        install.post(&session, "/me/email/confirm", confirm).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_new_email_needs_a_fresh_sign_in_and_the_code_cannot_be_guessed() {
    both(|db| async move {
        let install = Install::new(db).await;
        let new = json!({ "email": "new@example.com" });
        let old = install.web.session(&install.team.member).await;
        install.post(&old, "/me/email", new.clone()).await.fails(403, "sign_in_again");
        let session = install.web.fresh_session(&install.team.member).await;
        for wrong in ["a@b.c, d@e.f", "nothing", "\"a\"@b.c"] {
            let body = json!({ "email": wrong });
            install.post(&session, "/me/email", body).await;
        }
        install.mail.stays_at(0).await;

        let asked = install.post(&session, "/me/email", new).await.is(200);
        let code = after(&install.mail.get(0).await.text, "Code: ").to_owned();
        let confirm = |code: &str| json!({ "ticket": asked["ticket"], "code": code });
        for _ in 0..10 {
            let wrong = install.post(&session, "/me/email/confirm", confirm("AAAA-AAAA")).await;
            wrong.fails(400, "invalid");
        }
        install.post(&session, "/me/email/confirm", confirm(&code)).await.fails(429, "too_many");
        install.team.clock.advance(Duration::from_secs(16 * 60));
        let late = install.post(&session, "/me/email/confirm", confirm(&code)).await;
        assert!(late.fails(400, "invalid").contains("too long"));
    })
    .await;
}

#[tokio::test]
async fn a_name_changes_and_comes_back() {
    both(|db| async move {
        let install = Install::without_mail(db).await;
        let session = install.web.session(&install.team.member).await;
        let name = |name: &str| json!({ "name": name });
        install.web.call(&session, "PATCH /me", name("  ")).await.fails(400, "invalid");
        let done = install.web.call(&session, "PATCH /me", name(" Grace ")).await.is(200);
        let me = install.web.call(&session, "GET /me", Value::Null).await.is(200);
        assert_eq!(me["name"], "Grace");
        let undo = format!("/audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        install.post(&session, &undo, Value::Null).await.is(200);
        let me = install.web.call(&session, "GET /me", Value::Null).await.is(200);
        assert_ne!(me["name"], "Grace");
    })
    .await;
}

#[tokio::test]
async fn only_an_owner_of_the_first_team_chooses_who_writes() {
    both(|db| async move {
        let install = Install::without_mail(db).await;
        assert!(!install.available().await);
        install.forgot(MEMBER).await.fails(409, "conflict");
        let session = install.web.fresh_session(&install.team.member).await;
        let new = json!({ "email": "new@example.com" });
        install.post(&session, "/me/email", new).await.fails(409, "conflict");

        // An Admin may change notifications, but not this.
        install.choose(&install.team.admin, json!(install.target)).await.fails(403, "forbidden");
        let other = Team::add(&install.web.cx, "other").await;
        assert!(install.choose(&other.owner, json!(install.target)).await.status >= 400);
        let theirs = Install::connection(&install.web, &other, &install.mail).await;
        install.choose(&install.team.owner, json!(theirs)).await.fails(400, "invalid");

        install.choose(&install.team.owner, json!(install.target)).await.is(200);
        assert!(install.available().await);
        install.choose(&install.team.owner, Value::Null).await.is(200);
        assert!(!install.available().await);
    })
    .await;
}

/// Otherwise whoever may change notifications could lead the Owner's link to a mail server of their own.
#[tokio::test]
async fn a_changed_connection_writes_to_nobody_until_the_owner_agrees() {
    both(|db| async move {
        let install = Install::new(db).await;
        // A role of the team's own can include notifications.
        let tx = install.web.cx.db.begin_write().await.unwrap();
        let role = roles::Entity::find_by_id(ROLE_ADMIN).one(&*tx).await.unwrap().unwrap();
        let mut role = role.into_active_model();
        role.permissions = Set(Json(json!(["notifications.*"])));
        role.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let before = install.look().await["choices"][0].clone();
        let admin = install.web.session(&install.team.admin).await;
        let one = format!("PATCH /notification-targets/{}", install.target);
        install.web.call(&admin, &one, json!({ "name": "Post" })).await.is(200);
        assert!(install.available().await, "another name changes nothing");
        let own = MailServer::start().await;
        let edit = json!({ "settings": { "port": own.port.to_string() } });
        install.web.call(&admin, &one, edit).await.is(200);
        assert!(!install.available().await);
        install.forgot(OWNER).await.fails(409, "conflict");

        let owner = install.web.session(&install.team.owner).await;
        let read = install.look().await;
        assert_eq!(read["state"], "changed");
        assert_eq!(read["choices"][0]["name"], "Post");
        // The Owner sees where the emails would go now, and cannot agree to what they saw before.
        let port = json!({ "name": "Port", "value": own.port.to_string() });
        assert!(read["choices"][0]["settings"].as_array().unwrap().contains(&port), "{read}");
        for (mark, status) in [(before["mark"].clone(), 409), (Value::Null, 400)] {
            let target = json!(install.target);
            install.choose_seen(&install.team.owner, target, mark).await.is(status);
        }
        assert!(!install.available().await);
        let off = install.choose(&install.team.owner, Value::Null).await.is(200);
        // Undo does not trust what nobody has looked at.
        let undo = format!("/audit-events/{}/undo", off["audit_event_id"].as_str().unwrap());
        install.post(&owner, &undo, Value::Null).await.is(200);
        assert!(!install.available().await);
        install.choose(&install.team.owner, json!(install.target)).await.is(200);
        assert!(install.available().await);
        assert_eq!((install.mail.count(), own.count()), (0, 0));
    })
    .await;
}

#[tokio::test]
async fn the_owner_sees_where_emails_go_but_no_secret() {
    both(|db| async move {
        let install = Install::without_mail(db).await;
        let owner = install.web.session(&install.team.owner).await;
        let edit = json!({ "settings": { "username": "ada", "password": "very-secret" } });
        let one = format!("PATCH /notification-targets/{}", install.target);
        install.web.call(&owner, &one, edit).await.is(200);
        let choices = install.look().await["choices"].clone();
        let shown: Vec<_> = choices[0]["settings"].as_array().unwrap().iter().collect();
        let names: Vec<_> = shown.iter().map(|one| one["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Kind", "Server", "Port", "Security", "User name", "From"]);
        assert_eq!(
            (&shown[0]["value"], &shown[1]["value"]),
            (&json!("Email"), &json!("127.0.0.1"))
        );
        assert!(!choices.to_string().contains("very-secret"));
    })
    .await;
}

#[tokio::test]
async fn the_owner_helps_somebody_who_forgot_their_password() {
    both(|db| async move {
        let install = Install::without_mail(db.clone()).await;
        let owner = install.web.fresh_session(&install.team.owner).await;
        let member = &install.team.member;
        let old = install.web.session(member).await;
        let path = format!("/people/{}/password-link", member.id);
        let plan = install.post(&owner, &format!("{path}?plan=true"), Value::Null).await;
        assert!(!plan.text.contains("ticket"), "{}", plan.text);

        let made = install.post(&owner, &path, Value::Null).await.is(200);
        let url = made["url"].as_str().unwrap().to_owned();
        let link = after(&url, "https://deploy.example.com/sign-in/new-password#");
        let ticket = form_urlencoded::parse(link.as_bytes()).next().unwrap().1.into_owned();
        // Making it changes nothing yet.
        install.web.call(&old, "GET /me", Value::Null).await.is(200);
        assert_eq!(install.new_password(&ticket, NEW).await.status, 204);
        install.web.call(&old, "GET /me", Value::Null).await.fails(401, "signed_out");
        install.sign_in(MEMBER, NEW).await.is(200);
        install.new_password(&ticket, "yet another password").await.fails(403, "forbidden");

        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(events.iter().any(|event| event.action == "people.password_link"));
        assert!(!format!("{events:?}").contains(&ticket));

        // Also somebody who never had one. It ends after a day.
        install.change_user(&member.id, |user| user.password_hash = Set(None)).await;
        let links = [
            install.post(&owner, &path, Value::Null).await.is(200),
            install.post(&owner, &path, Value::Null).await.is(200),
        ]
        .map(|made| {
            let url = made["url"].as_str().unwrap();
            form_urlencoded::parse(after(url, "#").as_bytes()).next().unwrap().1.into_owned()
        });
        assert_eq!(install.new_password(&links[0], NEW).await.status, 204);
        install.new_password(&links[1], NEW).await.fails(403, "forbidden");
        let made = install.post(&owner, &path, Value::Null).await.is(200);
        let ticket = after(made["url"].as_str().unwrap(), "#");
        let ticket = form_urlencoded::parse(ticket.as_bytes()).next().unwrap().1.into_owned();
        install.team.clock.advance(Duration::from_secs(24 * 60 * 60));
        install.new_password(&ticket, "yet another password").await.fails(403, "forbidden");
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_every_team_helps_and_never_another_owner() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (team, web) = (&install.team, &install.web);
        let owner = web.fresh_session(&team.owner).await;
        let paths = |person: &Actor| {
            ["password-link", "reset-two-factor"]
                .map(|what| format!("/people/{}/{what}", person.id))
        };
        // An Owner of another team, an Admin and the person themselves do not get in.
        let other = Team::add(&web.cx, "other").await;
        for path in paths(&team.member) {
            for (person, status, code) in [
                (&team.admin, 403, "forbidden"),
                (&team.member, 403, "forbidden"),
                (&other.owner, 404, "not_found"),
            ] {
                let session = web.fresh_session(person).await;
                install.post(&session, &path, Value::Null).await.fails(status, code);
            }
            let old = web.session(&team.owner).await;
            install.post(&old, &path, Value::Null).await.fails(403, "sign_in_again");
            let new = json!({ "team_id": team.id, "name": "All", "permissions": ["*"] });
            let key = web.call(&owner, "POST /api-keys", new).await.is(200);
            let key = format!("Bearer {}", key["token"].as_str().unwrap());
            let mut ask = common::request("", &format!("POST {path}"), Value::Null);
            ask.headers_mut().insert("authorization", key.parse().unwrap());
            web.send(ask).await.fails(409, "conflict");
        }
        for path in paths(&team.owner) {
            install.post(&owner, &path, Value::Null).await.fails(409, "conflict");
        }
        // A person who is also in a team of somebody else. The Owner does not see that team.
        join(web, &other.id, &team.member.id, ROLE_MEMBER).await;
        for path in paths(&team.member) {
            install.post(&owner, &path, Value::Null).await.fails(404, "not_found");
        }
        for path in paths(&other.member) {
            install.post(&owner, &path, Value::Null).await.fails(404, "not_found");
        }

        // Somebody who became an Owner after the link was made.
        let made = install.post(&owner, &paths(&team.admin)[0], Value::Null).await.is(200);
        let ticket = after(made["url"].as_str().unwrap(), "#");
        let ticket = form_urlencoded::parse(ticket.as_bytes()).next().unwrap().1.into_owned();
        let third = Team::add(&web.cx, "third").await;
        join(web, &third.id, &team.admin.id, ROLE_OWNER).await;
        install.new_password(&ticket, NEW).await.fails(409, "conflict");
        let told = install.mail.get(0).await;
        assert_eq!(told.to, "role_admin@team.example");
        assert!(told.text.contains("link for a new password was made"), "{}", told.text);
    })
    .await;
}

/// The link works for a day, and much can happen on that day.
#[tokio::test]
async fn a_link_of_the_owner_ends_with_their_rights() {
    both(|db| async move {
        let install = Install::new(db).await;
        let (team, web) = (&install.team, &install.web);
        let path = format!("/people/{}/password-link", team.member.id);
        let link_of = async |owner: &Actor| {
            let session = web.fresh_session(owner).await;
            let made = install.post(&session, &path, Value::Null).await.is(200);
            let ticket = after(made["url"].as_str().unwrap(), "#");
            form_urlencoded::parse(ticket.as_bytes()).next().unwrap().1.into_owned()
        };
        // The maker is switched off, or no Owner any more.
        let second = Team::add(&web.cx, "second").await;
        join(web, &team.id, &second.owner.id, ROLE_OWNER).await;
        let ticket = link_of(&second.owner).await;
        let set = async |disabled_at| {
            let tx = web.cx.db.begin_write().await.unwrap();
            let user = users::Entity::find_by_id(&second.owner.id).one(&*tx).await.unwrap();
            let mut user = user.unwrap().into_active_model();
            user.disabled_at = Set(disabled_at);
            user.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        set(Some(1)).await;
        install.new_password(&ticket, NEW).await.fails(409, "conflict");
        set(None).await;
        let tx = web.cx.db.begin_write().await.unwrap();
        members::Entity::delete_many()
            .filter(members::Column::TeamId.eq(&team.id))
            .filter(members::Column::UserId.eq(&second.owner.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        install.new_password(&ticket, NEW).await.fails(409, "conflict");

        // The maker had a last day, and it is over.
        join(web, &team.id, &second.owner.id, ROLE_OWNER).await;
        let ticket = link_of(&second.owner).await;
        let tx = web.cx.db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::EndsAt, Expr::value(web.cx.clock.now_ms()))
            .filter(members::Column::TeamId.eq(&team.id))
            .filter(members::Column::UserId.eq(&second.owner.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        install.new_password(&ticket, NEW).await.fails(409, "conflict");

        // The person joined a team in which the maker may do nothing.
        let ticket = link_of(&team.owner).await;
        let other = Team::add(&web.cx, "other").await;
        join(web, &other.id, &team.member.id, ROLE_MEMBER).await;
        install.new_password(&ticket, NEW).await.fails(409, "conflict");
        install.sign_in(MEMBER, PASSWORD).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_company_account_is_not_helped_by_the_owner() {
    both(|db| async move {
        let install = Install::new(db).await;
        install.made_by_scim(&install.team.member.id).await;
        let owner = install.web.fresh_session(&install.team.owner).await;
        for what in ["password-link", "reset-two-factor"] {
            let path = format!("/people/{}/{what}", install.team.member.id);
            install.post(&owner, &path, Value::Null).await.fails(409, "conflict");
        }
        install.mail.stays_at(0).await;
    })
    .await;
}

#[tokio::test]
async fn the_owner_helps_somebody_who_lost_their_phone() {
    both(|db| async move {
        let install = Install::new(db).await;
        let member = &install.team.member;
        let owner = install.web.fresh_session(&install.team.owner).await;
        let path = format!("/people/{}/reset-two-factor", member.id);
        install.post(&owner, &path, Value::Null).await.fails(409, "conflict");

        let session = install.web.fresh_session(member).await;
        let new = install.post(&session, "/me/two-factor", Value::Null).await.is(200);
        let secret = totp_rs::Secret::try_from_base32(new["secret"].as_str().unwrap()).unwrap();
        let totp = totp_rs::Builder::new().with_secret(secret).build_noncompliant();
        let now = install.web.cx.clock.now_ms() as u64 / 1000;
        let confirm = json!({ "id": new["id"], "code": totp.generate(now).to_string() });
        install.post(&session, "/me/two-factor/confirm", confirm).await.is(200);
        assert_eq!(install.sign_in(MEMBER, PASSWORD).await.status, 202);

        install.post(&owner, &path, Value::Null).await.is(200);
        install.web.call(&session, "GET /me", Value::Null).await.fails(401, "signed_out");
        install.sign_in(MEMBER, PASSWORD).await.is(200);
        assert!(install.mail.get(0).await.text.contains("were switched off"));
    })
    .await;
}

/// Each try is slow to hash, and only two at once are, for everybody who signs in.
#[tokio::test]
async fn a_good_link_sent_often_at_once_counts_too() {
    both(|db| async move {
        let install = Install::new(db).await;
        let ticket = install.ticket(MEMBER, 0).await;
        let body = json!({ "ticket": ticket, "password": NEW });
        let send = || {
            let mut request = common::request("", "POST /sign-in/new-password", body.clone());
            request.headers_mut().insert("x-forwarded-for", "203.0.113.7".parse().unwrap());
            install.web.send(request)
        };
        let answers = futures_util::future::join_all((0..15).map(|_| send())).await;
        let count = |status| answers.iter().filter(|answer| answer.status == status).count();
        assert_eq!((count(204), count(429)), (1, 5));
    })
    .await;
}

#[tokio::test]
async fn without_a_domain_there_is_no_link() {
    both(|db| async move {
        let mut install = Install::new(db).await;
        install.web = Web::with_config(&install.web.cx, |config| config.dashboard_domain = None);
        assert!(!install.available().await);
        install.forgot(MEMBER).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn an_invite_arrives_by_email_if_somebody_asks_for_it() {
    both(|db| async move {
        let install = Install::new(db.clone()).await;
        let owner = install.web.session(&install.team.owner).await;
        let new = |email: &str, send: bool| {
            let (team, role) = (&install.team.id, ROLE_MEMBER);
            json!({ "team_id": team, "email": email, "role_id": role, "send_email": send })
        };
        install.post(&owner, "/invites", new("quiet@example.com", false)).await.is(200);
        let plan = install.post(&owner, "/invites?plan=true", new("new@example.com", true)).await;
        assert_eq!(plan.is(200)["change"]["after"]["email_sent"], true);
        install.mail.stays_at(0).await;

        let made = install.post(&owner, "/invites", new(" New@Example.com", true)).await.is(200);
        let mail = install.mail.get(0).await;
        assert_eq!(mail.to, "new@example.com");
        let link = made["url"].as_str().unwrap();
        assert!(mail.text.contains(link), "{}", mail.text);
        assert!(mail.text.contains("Subject: You are invited to Podnest"), "{}", mail.text);
        let token = link.split_once("token=").unwrap().1;
        let join = json!({ "token": token, "name": "New", "password": NEW });
        install.post("", "/sign-in/invite", join).await.is(200);
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(!format!("{events:?}").contains(token));

        // Nobody who may not invite can have emails sent, or use up those of somebody else.
        let member = install.web.session(&install.team.member).await;
        for _ in 0..3 {
            let refused = install.post(&member, "/invites", new("more@example.com", true)).await;
            refused.fails(403, "forbidden");
        }
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let refused = events.iter().filter(|event| event.action == "invites.create.refused");
        assert_eq!(refused.count(), 3, "{events:?}");
        for _ in 0..3 {
            install.post(&owner, "/invites", new("more@example.com", true)).await.is(200);
        }
        let more = install.post(&owner, "/invites", new("more@example.com", true)).await;
        more.fails(429, "too_many");
        install.mail.get(3).await;
        install.mail.stays_at(4).await;
        // The link alone still works.
        install.post(&owner, "/invites", new("more@example.com", false)).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn an_invite_by_email_needs_the_connection_and_a_domain() {
    both(|db| async move {
        let mut install = Install::without_mail(db).await;
        let owner = install.web.session(&install.team.owner).await;
        let new = json!({
            "team_id": install.team.id, "email": "new@example.com", "role_id": ROLE_MEMBER,
            "send_email": true,
        });
        install.post(&owner, "/invites", new.clone()).await.fails(409, "conflict");
        install.choose(&install.team.owner, json!(install.target)).await.is(200);
        install.web = Web::with_config(&install.web.cx, |config| config.dashboard_domain = None);
        install.post(&owner, "/invites", new).await.fails(409, "conflict");
        let list = install.web.call(&owner, "GET /invites", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        install.mail.stays_at(0).await;
    })
    .await;
}
