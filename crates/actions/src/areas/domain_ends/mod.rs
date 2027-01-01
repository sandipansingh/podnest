//! When the registration of a team's domains ends, wherever they were bought. Off until a team
//! switches it on, because the name of each domain then goes to its public registry.
//!
//! `engine` asks the registries, see its `domain_ends`, and saves the answers here.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, register_action};

/// Each team that wants this has a row in `settings` with this and its ID.
const SWITCH: &str = "domain_ends:";
/// What a registry said, followed by the name that was asked for. It is public, so teams share it.
const FOUND: &str = "domain_ends_found:";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EndState {
    /// The registry told when it ends
    Known,
    /// Nobody registered this name. It can be an ending that is sold in parts, such as `co.uk`
    NotRegistered,
    /// The registry of this ending does not tell
    Silent,
    /// The registry did not answer. Podnest asks again later
    Failed,
}

/// What a registry said about one name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub state: EndState,
    pub asked_at: i64,
    /// The last one that is known, also while the registry does not answer.
    pub ends_at: Option<i64>,
}

/// What can be the registered name of a host, the likely one first: the last two parts, or three for
/// endings such as `co.uk`.
pub fn names_of(host: &str) -> Vec<&str> {
    let host = host.trim_start_matches("*.");
    let dots: Vec<_> = host.rmatch_indices('.').map(|(at, _)| at).collect();
    let last = |parts: usize| dots.get(parts - 1).map_or(host, |at| &host[at + 1..]);
    match dots.len() {
        0 => Vec::new(),
        1 => vec![host],
        _ => vec![last(2), last(3)],
    }
}

/// The name to ask for next, and what is known about it. The second one counts only when the first
/// one is not a registered name.
pub fn look_up<'a, 'b>(
    host: &'a str,
    found: &'b BTreeMap<String, End>,
) -> Option<(&'a str, Option<&'b End>)> {
    let mut last = None;
    for name in names_of(host) {
        let end = found.get(name);
        last = Some((name, end));
        let goes_on = |end: &End| matches!(end.state, EndState::NotRegistered | EndState::Silent);
        if !end.is_some_and(goes_on) {
            break;
        }
    }
    last
}

/// The teams that want to hear about it.
pub async fn teams(db: &impl ConnectionTrait) -> Result<BTreeSet<String>> {
    Ok(all::<bool>(db, SWITCH).await?.into_keys().collect())
}

/// What the registries said, by the name that was asked for.
pub async fn found(db: &impl ConnectionTrait) -> Result<BTreeMap<String, End>> {
    all(db, FOUND).await
}

/// Only for `engine`. Nobody changes this, so it is not an action.
pub async fn save(tx: &WriteTx, name: &str, end: Option<&End>) -> Result<()> {
    put(tx, &format!("{FOUND}{name}"), end.map(|end| json!(end))).await
}

/// Only for `engine`, when a team is gone.
pub async fn forget_team(tx: &WriteTx, team_id: &str) -> Result<()> {
    put(tx, &format!("{SWITCH}{team_id}"), None).await
}

/// Switches it on or off for a team.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetDomainEnds {
    pub team_id: String,
    pub on: bool,
}

register_action!(SetDomainEnds);

#[async_trait]
impl Action for SetDomainEnds {
    const NAME: &'static str = "domain_ends.set";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    /// Names leave the server with it, and without it nobody is warned. So an AI asks for both.
    fn risk(&self) -> Risk {
        Risk::Risky
    }

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(Target {
            team_id: self.team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "team",
            id: Some(self.team_id.clone()),
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = teams(&**tx).await?.contains(&self.team_id);
        let warnings = (self.on && !before).then(|| {
            "Once a day, the name of each domain of this team goes to the public registry of its \
             ending, which tells when it ends. Parts before the registered name, such as shop. or \
             www., are left out where Podnest can tell."
                .to_owned()
        });
        Ok(Change {
            before: shown(before),
            after: shown(self.on),
            warnings: warnings.into_iter().collect(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = teams(&**tx).await?.contains(&self.team_id);
        put(tx, &format!("{SWITCH}{}", self.team_id), self.on.then(|| json!(true))).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "team_id": self.team_id, "on": before }),
            expects: shown(self.on),
        };
        Ok((Ref { id: self.team_id.clone() }, undo))
    }
}

fn shown(on: bool) -> Value {
    json!({ "domain_registrations": on })
}

async fn all<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    start: &str,
) -> Result<BTreeMap<String, T>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(start));
    let mut found = BTreeMap::new();
    for row in rows.all(db).await? {
        // For the database, `_` is any character.
        let (Some(id), Some(value)) = (row.key.strip_prefix(start), row.value) else { continue };
        found.insert(id.to_owned(), serde_json::from_value(value.0).internal()?);
    }
    Ok(found)
}

async fn put(tx: &WriteTx, key: &str, value: Option<Value>) -> Result<()> {
    settings::Entity::delete_many().filter(settings::Column::Key.eq(key)).exec(&**tx).await?;
    if let Some(value) = value {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key.to_owned()),
            value: Set(Some(Json(value))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(state: EndState) -> End {
        End { state, asked_at: 1, ends_at: None }
    }

    #[test]
    fn a_host_leads_to_the_name_that_was_bought() {
        assert_eq!(names_of("shop.com"), ["shop.com"]);
        assert_eq!(names_of("*.shop.com"), ["shop.com"]);
        assert_eq!(names_of("a.b.shop.com"), ["shop.com", "b.shop.com"]);
        assert_eq!(names_of("www.shop.co.uk"), ["co.uk", "shop.co.uk"]);
        assert!(names_of("localhost").is_empty());
    }

    #[test]
    fn the_longer_name_is_asked_only_if_the_short_one_is_not_registered() {
        let mut found = BTreeMap::new();
        assert_eq!(look_up("www.shop.com", &found), Some(("shop.com", None)));
        found.insert("shop.com".to_owned(), end(EndState::Known));
        assert_eq!(look_up("www.shop.com", &found).unwrap().0, "shop.com");
        // A registry that is away says nothing about the name.
        found.insert("co.uk".to_owned(), end(EndState::Failed));
        assert_eq!(look_up("shop.co.uk", &found).unwrap().0, "co.uk");
        found.insert("co.uk".to_owned(), end(EndState::NotRegistered));
        assert_eq!(look_up("shop.co.uk", &found), Some(("shop.co.uk", None)));
    }
}
