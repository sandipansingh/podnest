//! Passkeys, with a passkey made in software instead of a phone or a security key.

mod common;

use common::{Reply, Web};
use podnest_actions::{ROLE_ADMIN, ROLE_OWNER};
use podnest_core::new_id;
use podnest_db::{
    Db,
    entities::{linked_accounts, passkeys, sso_connections, users},
    kinds::SsoKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    testing::both,
    values::Json,
};
use serde_json::{Value, json};
use webauthn_authenticator_rs::{WebauthnAuthenticator, softpasskey::SoftPasskey};
use webauthn_rs::prelude::Url;

const HOME: &str = "https://deploy.example.com";

/// A phone with passkeys. It remembers whose each one is, as real ones do.
struct Phone {
    keys: SoftPasskey,
    user_handle: Value,
    id: Value,
}

impl Phone {
    fn new() -> Self {
        Self { keys: SoftPasskey::new(true), user_handle: Value::Null, id: Value::Null }
    }

    fn make(&mut self, site: &str, options: &Value) -> Value {
        // This one always remembers, but refuses to promise it.
        let mut asked = options.clone();
        asked["publicKey"]["authenticatorSelection"]["residentKey"] = json!("preferred");
        asked["publicKey"]["authenticatorSelection"]["requireResidentKey"] = json!(false);
        let asked = serde_json::from_value(asked).unwrap();
        let made = self.keys.do_registration(Url::parse(site).unwrap(), asked).unwrap();
        self.user_handle = options["publicKey"]["user"]["id"].clone();
        let made = serde_json::to_value(made).unwrap();
        self.id = made["id"].clone();
        made
    }

    fn answer(&mut self, site: &str, options: &Value) -> Value {
        let mut options = options.clone();
        // This phone in software has to be told which key to use.
        options["publicKey"]["allowCredentials"] = json!([{ "type": "public-key", "id": self.id }]);
        let asked = serde_json::from_value(options).unwrap();
        let answer = self.keys.do_authentication(Url::parse(site).unwrap(), asked).unwrap();
        let mut answer = serde_json::to_value(answer).unwrap();
        answer["response"]["userHandle"] = self.user_handle.clone();
        answer
    }
}

async fn add(web: &Web, cookie: &str, phone: &mut Phone, name: &str) -> Reply {
    let start = web.call(cookie, "POST /me/passkeys/start", Value::Null).await.is(200);
    let credential = phone.make(HOME, &start["options"]);
    let body = json!({ "challenge_id": start["id"], "name": name, "credential": credential });
    web.call(cookie, "POST /me/passkeys", body).await
}

async fn answer(web: &Web, phone: &mut Phone, site: &str) -> Value {
    let start = web.call("", "POST /sign-in/passkey/start", Value::Null).await.is(200);
    json!({ "challenge_id": start["id"], "credential": phone.answer(site, &start["options"]) })
}

#[tokio::test]
async fn a_passkey_signs_its_person_in() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let cookie = web.fresh_session(&team.member).await;
        let mut phone = Phone::new();
        let start = web.call(&cookie, "POST /me/passkeys/start", Value::Null).await.is(200);
        let wanted = &start["options"]["publicKey"]["authenticatorSelection"];
        // Without these, a security key would not know whose passkey it is.
        assert_eq!(wanted["residentKey"], "required");
        assert_eq!(wanted["requireResidentKey"], true);
        assert_eq!(wanted["userVerification"], "required");
        let done = add(&web, &cookie, &mut phone, "My phone").await.is(200);

        let list = web.call(&cookie, "GET /me/passkeys", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["id"], done["id"]);
        assert_eq!(list["items"][0]["name"], "My phone");
        assert_eq!(list["items"][0]["last_used_at"], Value::Null);

        let body = answer(&web, &mut phone, HOME).await;
        let done = web.call("", "POST /sign-in/passkey", body).await;
        let here = done.cookie.clone().unwrap().split(';').next().unwrap().to_owned();
        assert_eq!(done.is(200)["user_id"], team.member.id);
        web.call(&here, "GET /me", Value::Null).await.is(200);
        let row = passkeys::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert!(row.last_used_at.is_some());
    })
    .await;
}

#[tokio::test]
async fn an_answer_works_once() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let cookie = web.fresh_session(&team.owner).await;
        let mut phone = Phone::new();
        add(&web, &cookie, &mut phone, "Phone").await.is(200);
        let before = passkeys::Entity::find().one(db.read()).await.unwrap().unwrap();
        let body = answer(&web, &mut phone, HOME).await;
        web.call("", "POST /sign-in/passkey", body.clone()).await.is(200);
        // Passkeys that are kept in a cloud do not count their uses, so the count must not be what
        // stops the second try.
        let tx = db.begin_write().await.unwrap();
        before.into_active_model().reset_all().update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        web.call("", "POST /sign-in/passkey", body).await.fails(401, "signed_out");

        let late = answer(&web, &mut phone, HOME).await;
        team.clock.advance(std::time::Duration::from_secs(5 * 60));
        web.call("", "POST /sign-in/passkey", late).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn wrong_answers_are_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.fresh_session(&team.owner).await;
        let member = web.fresh_session(&team.member).await;
        let (mut phone, mut other) = (Phone::new(), Phone::new());
        add(&web, &owner, &mut phone, "Phone").await.is(200);
        add(&web, &member, &mut other, "Other").await.is(200);
        let refused = async |body: Value| {
            web.call("", "POST /sign-in/passkey", body).await.fails(401, "signed_out");
        };
        // An app on a domain below ours asked for it.
        refused(answer(&web, &mut phone, "https://evil.deploy.example.com").await).await;
        // It says that it is somebody else's.
        let mut stolen = answer(&web, &mut other, HOME).await;
        stolen["credential"]["response"]["userHandle"] = phone.user_handle.clone();
        refused(stolen).await;
        // The challenge of adding a passkey is not one for signing in.
        let start = web.call(&owner, "POST /me/passkeys/start", Value::Null).await.is(200);
        let mut mixed = answer(&web, &mut phone, HOME).await;
        mixed["challenge_id"] = start["id"].clone();
        refused(mixed).await;
        refused(json!({ "challenge_id": "x", "credential": {} })).await;

        let user = users::Entity::find_by_id(&team.owner.id).one(db.read()).await.unwrap();
        let mut user = user.unwrap().into_active_model();
        user.disabled_at = Set(Some(1));
        let tx = db.begin_write().await.unwrap();
        user.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        refused(answer(&web, &mut phone, HOME).await).await;
    })
    .await;
}

#[tokio::test]
async fn a_passkey_is_added_only_by_who_asked_for_it() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.fresh_session(&team.owner).await;
        let member = web.fresh_session(&team.member).await;
        let start = web.call(&owner, "POST /me/passkeys/start", Value::Null).await.is(200);
        let credential = Phone::new().make(HOME, &start["options"]);
        let body = json!({ "challenge_id": start["id"], "name": "x", "credential": credential });
        web.call(&member, "POST /me/passkeys", body.clone()).await.fails(400, "invalid");
        web.call(&owner, "POST /me/passkeys", body.clone()).await.is(200);
        web.call(&owner, "POST /me/passkeys", body).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_passkey_can_be_removed_but_not_the_last_way_in() {
    both(|db| async move {
        // The people of a test team have no password.
        let (web, team) = Web::with_team(db).await;
        let owner = web.fresh_session(&team.owner).await;
        let member = web.fresh_session(&team.member).await;
        let (mut first, mut second) = (Phone::new(), Phone::new());
        let id = |done: Value| done["id"].as_str().unwrap().to_owned();
        let first_id = id(add(&web, &owner, &mut first, "First").await.is(200));
        let remove = format!("DELETE /me/passkeys/{first_id}");
        web.call(&owner, &remove, Value::Null).await.fails(409, "conflict");
        add(&web, &owner, &mut second, "Second").await.is(200);
        web.call(&member, &remove, Value::Null).await.fails(404, "not_found");
        web.call(&owner, &remove, Value::Null).await.is(200);
        let body = answer(&web, &mut first, HOME).await;
        web.call("", "POST /sign-in/passkey", body).await.fails(401, "signed_out");
        let body = answer(&web, &mut second, HOME).await;
        web.call("", "POST /sign-in/passkey", body).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn a_team_with_only_company_login_refuses_the_passkey() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        for (person, role, status) in
            [(&team.member, ROLE_ADMIN, 403), (&team.admin, ROLE_OWNER, 200)]
        {
            let mut phone = Phone::new();
            let cookie = web.fresh_session(person).await;
            add(&web, &cookie, &mut phone, "My phone").await.is(200);
            web.join_strict_team(&person.id, role).await;
            let body = answer(&web, &mut phone, HOME).await;
            let done = web.call("", "POST /sign-in/passkey", body).await;
            assert_eq!(done.cookie.is_some(), status == 200);
            let done = done.is(status);
            if status == 403 {
                assert_eq!(done["error"]["code"], "company_login_needed");
            }
        }
    })
    .await;
}

async fn connect(db: &Db, team: &str, user: &str, enabled: bool) {
    let tx = db.begin_write().await.unwrap();
    let id = new_id("sso");
    sso_connections::Entity::insert(sso_connections::ActiveModel {
        id: Set(id.clone()),
        team_id: Set(team.to_owned()),
        kind: Set(SsoKind::Oidc),
        name: Set("Acme".to_owned()),
        settings_sealed: Set("x".to_owned().into()),
        domains: Set(Json(json!([]))),
        enabled: Set(enabled),
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    linked_accounts::Entity::insert(linked_accounts::ActiveModel {
        id: Set(new_id("lnk")),
        user_id: Set(user.to_owned()),
        provider: Set(format!("sso:{id}:confirmed")),
        subject: Set(id),
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_company_login_that_is_off_is_no_way_in() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let cookie = web.fresh_session(&team.member).await;
        let done = add(&web, &cookie, &mut Phone::new(), "My phone").await.is(200);
        let remove = format!("DELETE /me/passkeys/{}", done["id"].as_str().unwrap());
        connect(&db, &team.id, &team.member.id, false).await;
        web.call(&cookie, &remove, Value::Null).await.fails(409, "conflict");
        connect(&db, &team.id, &team.member.id, true).await;
        web.call(&cookie, &remove, Value::Null).await.is(200);
    })
    .await;
}

/// In a strict team only its own company login lets a person in, so nothing else is a way in.
#[tokio::test]
async fn in_a_strict_team_only_the_company_account_is_a_way_in() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let person = &team.member;
        let cookie = web.fresh_session(person).await;
        let passkey = add(&web, &cookie, &mut Phone::new(), "My phone").await.is(200);
        let strict = web.join_strict_team(&person.id, ROLE_ADMIN).await;
        // Another team's company login does not open the strict one.
        connect(&db, &team.id, &person.id, true).await;
        connect(&db, &strict, &person.id, true).await;
        let account = |team: String| {
            let db = db.clone();
            async move {
                let row = sso_connections::Entity::find()
                    .filter(sso_connections::Column::TeamId.eq(team))
                    .one(db.read());
                let id = row.await.unwrap().unwrap().id;
                let row = linked_accounts::Entity::find()
                    .filter(linked_accounts::Column::Provider.starts_with(format!("sso:{id}")));
                row.one(db.read()).await.unwrap().unwrap().id
            }
        };
        let remove = async |id: String| {
            web.call(&cookie, &format!("DELETE /me/linked-accounts/{id}"), Value::Null).await
        };
        remove(account(strict).await).await.fails(409, "conflict");
        remove(account(team.id.clone()).await).await.is(200);
        let passkey = format!("DELETE /me/passkeys/{}", passkey["id"].as_str().unwrap());
        web.call(&cookie, &passkey, Value::Null).await.is(200);
    })
    .await;
}
