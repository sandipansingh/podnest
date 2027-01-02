//! Who may open the dashboard and its API, by IP address. Without a list, everyone may, and then
//! nothing of this runs. What has to work for everyone stays open, see [`open_paths`].

#[cfg(test)]
mod tests;

use std::net::IpAddr;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::settings,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    gate, outside_sites,
    site_rules::{Rules, clean_addresses},
    system,
};
use crate::{Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo, register_action};

/// The row in `settings`. It is none of those that `settings.change` knows, because that one does
/// not look whether the person locks themselves out.
const KEY: &str = "dashboard.allow_ips";

/// Without a slash at the start. They are always open:
/// - webhooks of Git hosts, deploy hooks and builds on GitHub, which have their own secret,
/// - the answer that `podnest-admin` waits for after an update,
/// - public status pages and the pictures, colors and scripts of every page,
/// - the step of the login gate that leads back to an app.
const OPEN: &str = "assets(?:/\\w[\\w.-]*)+|favicon\\.svg|app-icon-180\\.png|status/[\\w-]+\
                    |api/v1/(?:hooks(?:/[\\w-][\\w.-]*)+|system/health|status/[\\w-]+|branding(?:/logo)?|gate/[a-z]+)";
/// Only while an app or a program outside Podnest has a login gate: its visitors sign in at the dashboard's address. A company
/// login and other accounts end at `/`, whose page leads on to the app.
const SIGN_IN: &str = "||sign-in(?:/[a-z-]+)?|api/v1/(?:sign-in|sso)(?:/[\\w-]+)*";

/// The addresses and ranges that get in. Empty means everyone. One that cannot be read lets nobody
/// in, and `podnest-admin open-dashboard` opens it again.
pub async fn read(db: &impl ConnectionTrait) -> Result<Vec<String>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(KEY)).one(db).await?;
    let Some(row) = row else { return Ok(Vec::new()) };
    serde_json::from_value(row.value.map_or(Value::Null, |value| value.0)).map_err(|error| {
        tracing::error!("the addresses for the dashboard cannot be read: {error}");
        Error::conflict("The list of addresses is damaged. Save it again.")
    })
}

/// For the web server, which is the one that keeps the others out.
pub async fn rules(db: &impl ConnectionTrait) -> Result<Rules> {
    let rules = match read(db).await {
        Ok(allow_ips) if allow_ips.is_empty() => return Ok(Rules::default()),
        Ok(allow_ips) => Rules { allow_ips, ..Rules::default() },
        Err(Error::Conflict { .. }) => Rules::closed(),
        Err(error) => return Err(error),
    };
    let has_gate = !gate::all_on(db).await?.is_empty()
        || outside_sites::all(db).await?.iter().any(|(_, site)| site.gate);
    Ok(Rules { open_paths: Some(open_paths(has_gate)), ..rules })
}

/// A pattern for what stays open, for the address as the visitor sent it. So it has no `%`: another
/// program could read a path with one differently. No part starts with a dot, such as `..`.
pub fn open_paths(sign_in: bool) -> String {
    format!("^/(?:{OPEN}{})(?:\\?.*)?$", if sign_in { SIGN_IN } else { "" })
}

/// Whether one of these addresses and ranges, as they are saved, has this address in it.
fn covers(all: &[String], ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    all.iter().any(|one| {
        let (start, size) = one.split_once('/').unwrap_or((one, ""));
        match (start.parse(), ip) {
            (Ok(IpAddr::V4(start)), IpAddr::V4(ip)) => {
                let rest = 32 - size.parse().unwrap_or(32).min(32);
                (start.to_bits() ^ ip.to_bits()).checked_shr(rest).unwrap_or(0) == 0
            }
            (Ok(IpAddr::V6(start)), IpAddr::V6(ip)) => {
                let rest = 128 - size.parse().unwrap_or(128).min(128);
                (start.to_bits() ^ ip.to_bits()).checked_shr(rest).unwrap_or(0) == 0
            }
            _ => false,
        }
    })
}

/// Chooses the addresses that may open the dashboard. An empty list opens it to everyone.
#[derive(Serialize, Deserialize)]
pub struct SetDashboardAddresses {
    pub allow: Vec<String>,
    /// Where the person is now. It has to be on the list, or they would lock themselves out. Only
    /// `undo` and the server's terminal leave it out.
    pub from: Option<IpAddr>,
}

register_action!(SetDashboardAddresses);

impl SetDashboardAddresses {
    fn checked(&self) -> Result<Vec<String>> {
        let allow = clean_addresses("allow", &self.allow)?;
        if let Some(from) = self.from.filter(|_| !allow.is_empty())
            && !covers(&allow, from)
        {
            return Err(Error::invalid(
                "allow",
                format!(
                    "Your own address {from} is not on the list, so you would lock yourself out."
                ),
            ));
        }
        Ok(allow)
    }
}

/// For the history. A damaged list must not be in the way of a new one.
async fn before(tx: &WriteTx) -> Result<Vec<String>> {
    match read(&**tx).await {
        Err(Error::Conflict { .. }) => Ok(Vec::new()),
        other => other,
    }
}

fn describe(allow: &[String]) -> Value {
    json!({ "dashboard_open_to": if allow.is_empty() { json!("everyone") } else { json!(allow) } })
}

#[async_trait]
impl Action for SetDashboardAddresses {
    const NAME: &'static str = "dashboard_addresses.set";
    const PERMISSION: &'static str = "settings.update";
    // It locks people out, or lets everyone at the sign-in again.
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        system::target(&**tx).await
    }

    /// It is about everybody who works with this install.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(vec![("*".to_owned(), self.target(tx).await?)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let allow = self.checked()?;
        let warning = if allow.is_empty() {
            "Everyone on the internet can open the sign-in page."
        } else {
            "The dashboard, the API, API keys and AI tools work only from these addresses. If yours \
             changes, run \"podnest-admin open-dashboard\" on the server."
        };
        Ok(Change {
            before: describe(&before(tx).await?),
            after: describe(&allow),
            warnings: vec![warning.to_owned()],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let allow = self.checked()?;
        let is_damaged = matches!(read(&**tx).await, Err(Error::Conflict { .. }));
        let before = before(tx).await?;
        settings::Entity::delete_many().filter(settings::Column::Key.eq(KEY)).exec(&**tx).await?;
        if !allow.is_empty() {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(KEY.to_owned()),
                value: Set(Some(Json(json!(allow)))),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({ "handler": gate::APPLY }),
            server_id: LOCAL_SERVER.to_owned(),
            group_key: None,
            run_at_ms: cx.clock.now_ms(),
        };
        enqueue(tx, job).await?;

        // A damaged list let nobody in, and is not to be taken for an open dashboard. And whoever
        // takes this back may be at any of the addresses that get in now.
        let loses = allow.is_empty() || allow.iter().any(|one| !before.contains(one));
        if is_damaged || (!before.is_empty() && loses) {
            let reason = "Going back could lock you out. Save the addresses again in the settings.";
            return Ok(((), Undo::Impossible { reason: reason.to_owned() }));
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "allow": before, "from": null }),
            expects: describe(&allow),
        };
        Ok(((), undo))
    }
}
