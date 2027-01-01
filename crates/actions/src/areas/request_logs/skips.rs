//! What the visitor numbers of an app leave out: paths, and the networks of the team itself.

use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Action, Change, Cx, Risk, Target, Undo, areas::services::Found, register_action};

/// How many paths, and how many addresses.
const MOST: usize = 50;
/// How many lines are looked at, with empty ones and repeats.
const MOST_LINES: usize = 1000;
/// As long as a path that the request log keeps.
const LONGEST_PATH: usize = 300;

/// An app that leaves something out has a row in `settings` with this and the ID of the service. It
/// is not in the row of the log itself, so that it stays while the log is off.
const KEY: &str = "visitor_skips:";

/// Requests to these paths, and from these addresses, are not counted as views or visitors. They
/// are still requests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skips {
    /// Such as `/health`, or `/admin/*` for everything in there.
    pub paths: Vec<String>,
    pub addresses: Vec<IpAddr>,
}

impl Skips {
    fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.addresses.is_empty()
    }

    /// Both are as the log has them: a path without its private parts, and a short address.
    pub fn skip(&self, path: &str, client: &str) -> bool {
        let fits = |rule: &String| match rule.strip_suffix('*') {
            // `/admin/*` also means the page `/admin`.
            Some(start) => path.starts_with(start) || start.strip_suffix('/') == Some(path),
            None => path == rule,
        };
        if self.paths.iter().any(fits) {
            return true;
        }
        if self.addresses.is_empty() {
            return false;
        }
        let client = client.parse().ok().map(network);
        client.is_some_and(|client| self.addresses.iter().any(|own| network(*own) == client))
    }

    /// The same without empty lines and repeats, or what is wrong with it.
    pub(super) fn checked(&self) -> Result<Self> {
        let too_many = |field| Err(Error::invalid(field, format!("There can be up to {MOST}.")));
        for (field, lines) in [("paths", self.paths.len()), ("addresses", self.addresses.len())] {
            if lines > MOST_LINES {
                return too_many(field);
            }
        }
        let mut paths: Vec<String> = Vec::new();
        for path in self.paths.iter().map(|path| path.trim()).filter(|path| !path.is_empty()) {
            let wrong = |message: &str| Err(Error::invalid("paths", format!("{path}: {message}")));
            if !path.starts_with('/') {
                return wrong("A path begins with a slash, such as /admin/*");
            }
            if path.strip_suffix('*').unwrap_or(path).contains('*') {
                return wrong("A star can only be at the end, such as /admin/*");
            }
            if path.contains(['?', '#']) || path.contains(char::is_control) {
                return wrong("Leave out what comes after the ? or the #.");
            }
            if path.chars().count() > LONGEST_PATH {
                return Err(Error::invalid(
                    "paths",
                    format!("A path can have up to {LONGEST_PATH} letters."),
                ));
            }
            if !paths.iter().any(|known| known == path) {
                if paths.len() == MOST {
                    return too_many("paths");
                }
                paths.push(path.to_owned());
            }
        }
        let mut addresses: Vec<IpAddr> = Vec::new();
        for address in self.addresses.iter().map(IpAddr::to_canonical) {
            if !addresses.contains(&address) {
                if addresses.len() == MOST {
                    return too_many("addresses");
                }
                addresses.push(address);
            }
        }
        Ok(Self { paths, addresses })
    }
}

/// Caddy cuts addresses like this before it writes them, so more of one is never known.
fn network(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V4(v4) => Ipv4Addr::from_bits(v4.to_bits() & (u32::MAX << 8)).into(),
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << 80)).into(),
    }
}

/// What these services leave out. Those that leave out nothing are not in it.
pub async fn skips(
    db: &impl ConnectionTrait,
    services: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, Skips>> {
    let keys: BTreeSet<String> = services.into_iter().map(key).collect();
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let skips = serde_json::from_value(row.value?.0).ok()?;
            Some((row.key.strip_prefix(KEY)?.to_owned(), skips))
        })
        .collect())
}

/// What one service leaves out.
pub async fn skips_of(db: &impl ConnectionTrait, service_id: &str) -> Result<Skips> {
    Ok(skips(db, [service_id]).await?.remove(service_id).unwrap_or_default())
}

/// The IDs of all services that leave something out.
pub async fn all_with_skips(db: &impl ConnectionTrait) -> Result<BTreeSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    Ok(rows.iter().filter_map(|row| Some(row.key.strip_prefix(KEY)?.to_owned())).collect())
}

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

pub(super) async fn save(tx: &WriteTx, service_id: &str, skips: &Skips) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(key(service_id)))
        .exec(&**tx)
        .await?;
    if !skips.is_empty() {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key(service_id)),
            value: Set(Some(Json(json!(skips)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// Chooses what the visitor numbers of an app leave out from now on. Nothing that was counted
/// changes.
#[derive(Serialize, Deserialize)]
pub struct SetVisitorSkips {
    pub service_id: String,
    pub skips: Skips,
}

register_action!(SetVisitorSkips);

#[async_trait]
impl Action for SetVisitorSkips {
    const NAME: &'static str = "request_logs.set_skips";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = Skips;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.kind != ServiceKind::App {
            return Err(Error::conflict("Only apps have visitor numbers."));
        }
        Ok(Change {
            before: json!({ "visitor_skips": skips_of(&**tx, &service.id).await? }),
            after: json!({ "visitor_skips": self.skips.checked()? }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Skips, Undo)> {
        let (before, now) = (skips_of(&**tx, &self.service_id).await?, self.skips.checked()?);
        save(tx, &self.service_id, &now).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "skips": before }),
            expects: json!({ "visitor_skips": now }),
        };
        Ok((now, undo))
    }
}
