//! "Forgot password" when the mail server is slow. A file of its own, because it takes every place
//! for emails that this program has.

mod common;

use common::Web;
use podnest_core::new_id;
use podnest_db::{
    entities::users,
    sea_orm::{ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// Only an account keeps a place until the mail server has answered. So a "too many" would tell
/// that there is one.
#[tokio::test]
async fn a_slow_mail_server_does_not_tell_which_accounts_exist() {
    podnest_integrations::network::allow_this_machine();
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        // It takes connections, but never says a word.
        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let owner = web.session(&team.owner).await;
        let new = json!({
            "team_id": team.id, "provider": "email", "name": "Mail", "events": [],
            "settings": {
                "host": "127.0.0.1", "port": silent.local_addr().unwrap().port().to_string(),
                "security": "none", "from": "podnest@example.com", "to": "ops@example.com",
            },
        });
        web.call(&owner, "POST /notification-targets", new).await.is(200);
        let read = web.call(&owner, "GET /account-mail", Value::Null).await.is(200);
        let one = &read["choices"][0];
        let choice = json!({ "target_id": one["id"], "mark": one["mark"] });
        web.call(&owner, "PUT /account-mail", choice).await.is(200);

        let tx = db.begin_write().await.unwrap();
        let member = users::Entity::find_by_id(&team.member.id).one(&*tx).await.unwrap().unwrap();
        for number in 0..25 {
            let mut user = member.clone().into_active_model();
            user.id = Set(new_id("usr"));
            user.email = Set(format!("{number}@example.com"));
            users::Entity::insert(user).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        // The last ones have no account.
        for number in 0..30 {
            let body = json!({ "email": format!("{number}@example.com") });
            web.call("", "POST /sign-in/forgot-password", body).await.is(202);
            tokio::task::yield_now().await;
        }
        // Here nothing is given away, so the person learns that no code is on its way.
        let session = web.fresh_session(&team.member).await;
        let body = json!({ "email": "new@example.com" });
        web.call(&session, "POST /me/email", body).await.fails(429, "too_many");
    })
    .await;
}
