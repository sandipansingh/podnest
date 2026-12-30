//! Settings of the install.

mod common;

use common::Web;
use podnest_db::testing::both;
use serde_json::{Value, json};

#[tokio::test]
async fn switches_take_only_true_and_false() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        for name in ["monitoring.enabled", "metrics.enabled"] {
            for wrong in [json!("true"), json!(1), json!([true]), json!({})] {
                let edit = json!({ "values": { name: wrong } });
                web.call(&owner, "PATCH /settings", edit).await.fails(400, "invalid");
            }
            for value in [true, false] {
                let edit = json!({ "values": { name: value } });
                web.call(&owner, "PATCH /settings", edit).await.is(200);
                let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
                assert_eq!(settings["values"], json!({ name: value }));
            }
            let edit = json!({ "values": { name: null } });
            web.call(&owner, "PATCH /settings", edit).await.is(200);
        }
    })
    .await;
}
