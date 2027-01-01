//! Other apps at a path of a domain, such as `shop.com/api`. The domain belongs to one service, which
//! answers everywhere else. So nobody can take a part of a name that is not theirs.

use std::collections::BTreeSet;

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::domains,
    kinds::ServiceKind,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, IntoActiveModel},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{check_path, find, target, tell_engine};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        gate::{self, APPLY},
        services::{Found, Reach},
    },
    register_action,
};

const MOST: usize = 20;
/// Podnest's own pages at every domain, such as the sign-in of the login gate.
const OWN: &str = "/.podnest";

/// Another app at a path of a domain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// Such as `/api`, with everything below it
    pub path: String,
    /// The app that answers there. It belongs to the same team and runs on the same server
    pub service_id: String,
    /// Empty means the port of the app
    #[serde(default)]
    pub port: Option<u16>,
    /// Whether the app gets `/users` for a visitor's `/api/users`
    #[serde(default)]
    pub strip: bool,
}

/// The saved parts of a domain.
pub fn parts_of(row: &domains::Model) -> Vec<Part> {
    serde_json::from_value(row.parts.0.clone()).unwrap_or_default()
}

/// Replaces all parts of a domain.
#[derive(Serialize, Deserialize)]
pub struct ChangeParts {
    pub id: String,
    pub parts: Vec<Part>,
}

register_action!(ChangeParts);

impl ChangeParts {
    /// Those that were not there before.
    fn new_ones(&self, row: &domains::Model) -> Vec<&Part> {
        let before = parts_of(row);
        self.parts.iter().filter(|part| !before.contains(part)).collect()
    }

    async fn check(&self, tx: &WriteTx, row: &domains::Model) -> Result<()> {
        if self.parts.len() > MOST {
            return Err(wrong(&format!("A domain can have at most {MOST} parts.")));
        }
        if !self.parts.is_empty() && row.redirect_to.is_some() {
            return Err(wrong("This domain leads visitors to another one."));
        }
        let mut seen = BTreeSet::new();
        for part in &self.parts {
            check_path(&part.path)?;
            let path = part.path.trim_end_matches('/');
            if path.is_empty() || path == row.path.trim_end_matches('/') {
                return Err(wrong("This path belongs to the domain's own app."));
            }
            if path == OWN || path.starts_with(&format!("{OWN}/")) {
                return Err(wrong(&format!("{OWN} belongs to Podnest.")));
            }
            if !seen.insert(path) {
                return Err(wrong(&format!("The path {path} is there twice.")));
            }
            if part.port == Some(0) {
                return Err(wrong("A port is a number from 1 to 65535."));
            }
        }
        let own = Found::find_active(&**tx, &row.service_id).await?;
        // The others stay as they are, whatever happened to their apps since then.
        for part in self.new_ones(row) {
            let gone = || wrong("This app does not exist.");
            let found = Found::find_active(&**tx, &part.service_id).await.map_err(|_| gone())?;
            if found.place.project.team_id != own.place.project.team_id {
                return Err(gone());
            }
            let name = &found.service.name;
            if found.service.kind != ServiceKind::App {
                return Err(wrong(&format!(
                    "{name} is not an app. Only apps can answer at a path."
                )));
            }
            if found.service.server_id != own.service.server_id {
                return Err(wrong(&format!(
                    "{name} runs on another server. All apps of a domain have to run on the same one."
                )));
            }
            if Reach::of(&found.service) != Reach::Public {
                return Err(wrong(&format!(
                    "{name} has no address on the internet. Its settings say who can open it."
                )));
            }
            if gate::is_on(&**tx, &part.service_id).await? {
                return Err(wrong(&format!(
                    "{name} has a login gate, which works only at an address of its own."
                )));
            }
        }
        Ok(())
    }
}

fn wrong(why: &str) -> Error {
    Error::invalid("parts", why)
}

fn describe(row: &domains::Model, parts: &[Part]) -> Value {
    json!({ "host": row.host, "parts": parts })
}

#[async_trait]
impl Action for ChangeParts {
    const NAME: &'static str = "domains.change_parts";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    /// Each new one gives its app an address, like a domain of its own would.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let row = find(tx, &self.id).await?;
        let mut needs = Vec::new();
        for part in self.new_ones(&row) {
            // `preview` says what is wrong with one that is not there.
            if let Ok(found) = Found::find_active(&**tx, &part.service_id).await {
                needs.push(("domains.create".to_owned(), found.place.target("domain", &self.id)));
            }
        }
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        self.check(tx, &row).await?;
        Ok(Change {
            before: describe(&row, &parts_of(&row)),
            after: describe(&row, &self.parts),
            ..Default::default()
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        self.check(tx, &row).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let args = json!({ "id": self.id, "parts": parts_of(&row) });
        let expects = describe(&row, &self.parts);
        let mut row = row.into_active_model();
        row.parts = Set(Json(json!(self.parts)));
        row.update(&**tx).await?;
        tell_engine(cx, tx, APPLY, &found).await?;
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}
