//! The domains that people bring for their apps.
//!
//! The changes here only save what a person wants. `engine` looks whether a domain leads to its
//! server, and only then sends visitors to the app.

mod anyway;
mod check;
mod names;
mod parts;
mod proof;
mod records;
mod star;
mod switch;
mod wildcard;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::domains,
    kinds::ServiceKind,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        base_domains,
        gate::{self, APPLY},
        outside_sites,
        services::{Found, Reach},
        site_rules::{self, certificates},
        system::dashboard_names,
    },
    register_action,
};

pub use anyway::{CheckAgain, UseAnyway, used_anyway};
pub use check::{Check, checks, forget, save};
pub(crate) use names::check_path;
pub use names::{check_headers, read_host, read_name, star_covers, star_of};
pub use parts::{ChangeParts, Part, is_podnests, parts_of};
pub use proof::{PROOF_DAYS, needs_proof, proof_name, proof_value};
pub use records::{
    CreateRecords, DnsAccount, MadeRecord, Records, RecordsLeft, RemoveRecords, all_records,
    forget_records, records, save_records,
};
pub use star::{
    GetCertificate, STATE, StarAccount, StopCertificate, below_of_others, forget_star,
    star_accounts, star_states,
};
pub use switch::SwitchDomain;
pub use wildcard::{WILDCARD, Wildcard, wildcard};

/// It does not lead to its server yet, or nobody looked. Visitors get nothing.
pub const WAITING: &str = "waiting_for_dns";
/// Visitors reach the app. Other areas ask for this too.
pub const ACTIVE: &str = "active";

/// The name of the job's handler in `engine`, which looks where the domains lead.
pub const LOOK: &str = "domains.look";

/// Adds a domain to an app. Undo of a deletion uses it too, so it can set everything.
#[derive(Serialize, Deserialize)]
pub struct CreateDomain {
    id: String,
    pub service_id: String,
    pub host: String,
    pub path: String,
    /// The service in the Compose file that it leads to. Empty means what the settings say.
    #[serde(default)]
    pub service: Option<String>,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
    pub headers: BTreeMap<String, String>,
    certificate_id: Option<String>,
    access_rules: Value,
    /// Only an undo of a deletion sets it.
    #[serde(default)]
    is_off: bool,
    /// The same.
    #[serde(default)]
    parts: Vec<Part>,
}

impl CreateDomain {
    pub fn new(service_id: impl Into<String>, host: impl Into<String>) -> Self {
        Self {
            id: new_id("dom"),
            service_id: service_id.into(),
            host: host.into(),
            path: "/".to_owned(),
            service: None,
            port: None,
            redirect_to: None,
            headers: BTreeMap::new(),
            certificate_id: None,
            access_rules: json!({}),
            is_off: false,
            parts: Vec::new(),
        }
    }

    fn wanted(&self) -> Result<Wanted> {
        Ok(Wanted {
            host: read_name("host", &self.host)?,
            path: self.path.clone(),
            service: self.service.clone(),
            port: self.port,
            redirect_to: self.redirect_to.clone(),
            headers: self.headers.clone(),
            certificate_id: self.certificate_id.clone(),
            plain_http: self.access_rules[PLAIN_HTTP] == true,
        })
    }

    /// The certificate may be gone since the domain was removed. Then it gets one by itself.
    async fn checked(&self, tx: &WriteTx, found: &Found) -> Result<Wanted> {
        let mut wanted = self.wanted()?;
        if let Some(id) = &wanted.certificate_id
            && certificates::find(&**tx, id).await?.is_none()
        {
            wanted.certificate_id = None;
        }
        let wanted = wanted.checked(tx, found).await?;
        site_rules::check_domain(tx, &self.service_id, &wanted.host).await?;
        Ok(wanted)
    }
}

register_action!(CreateDomain);

#[async_trait]
impl Action for CreateDomain {
    const NAME: &'static str = "domains.create";
    const PERMISSION: &'static str = "domains.create";
    // It takes a name that others may want, and can lead visitors to another place.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let place = Found::find_active(&**tx, &self.service_id).await?.place;
        Ok(place.target("domain", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(parts::needs(tx, &self.id, &self.parts).await)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        has_visitors(found.service.kind)?;
        if Reach::of(&found.service) != Reach::Public {
            return Err(Error::conflict(
                "This app has no address on the internet, so it cannot have a domain. Its settings \
                 say who can open it.",
            ));
        }
        let wanted = self.checked(tx, &found).await?;
        let there = domains::Entity::find().filter(domains::Column::Host.eq(&*wanted.host));
        for there in there.all(&**tx).await? {
            if let Some(error) = taken(tx, &there, &found).await? {
                return Err(error);
            }
        }
        if outside_sites::has(&**tx, &wanted.host).await? {
            let message = format!("{} is already in use on this install.", wanted.host);
            return Err(Error::invalid("host", message));
        }
        if below_of_others(&**tx, &wanted.host, &found.place.project.team_id).await? {
            return Err(star::in_the_way(&wanted.host));
        }
        Ok(Change { after: wanted.describe(), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let wanted = self.checked(tx, &found).await?;
        let expects = wanted.describe();
        let parts = parts::still_fine(tx, &self.parts, &wanted.path, &found).await;
        domains::Entity::insert(domains::ActiveModel {
            id: Set(self.id.clone()),
            service_id: Set(self.service_id.clone()),
            host: Set(wanted.host),
            path: Set(wanted.path),
            service: Set(wanted.service),
            port: Set(wanted.port),
            redirect_to: Set(wanted.redirect_to),
            certificate_id: Set(wanted.certificate_id),
            headers: Set(Json(json!(wanted.headers))),
            access_rules: Set(Json(self.access_rules.clone())),
            status: Set(WAITING.to_owned()),
            is_off: Set(self.is_off),
            parts: Set(Json(json!(parts))),
        })
        .exec_without_returning(&**tx)
        .await?;
        tell_engine(cx, tx, LOOK, &found).await?;
        let undo =
            Undo::Run { action: DeleteDomain::NAME, args: json!({ "id": self.id }), expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Changes what visitors of a domain get. The name itself stays.
#[derive(Serialize, Deserialize)]
pub struct ChangeDomain {
    id: String,
    pub path: Option<String>,
    /// The service in the Compose file. `Some(None)` goes back to what the settings say.
    #[serde(default, deserialize_with = "or_null", skip_serializing_if = "Option::is_none")]
    pub service: Option<Option<String>>,
    /// `Some(None)` goes back to the port of the app.
    #[serde(default, deserialize_with = "or_null", skip_serializing_if = "Option::is_none")]
    pub port: Option<Option<i64>>,
    /// `Some(None)` shows the app again.
    #[serde(default, deserialize_with = "or_null", skip_serializing_if = "Option::is_none")]
    pub redirect_to: Option<Option<String>>,
    /// Replaces all of them.
    pub headers: Option<BTreeMap<String, String>>,
    /// `Some(None)` goes back to a certificate that Podnest gets by itself.
    #[serde(default, deserialize_with = "or_null", skip_serializing_if = "Option::is_none")]
    pub certificate_id: Option<Option<String>>,
    /// Whether the app also answers without HTTPS, for devices that cannot do it. See
    /// [`plain_http`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_http: Option<bool>,
}

impl ChangeDomain {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            path: None,
            service: None,
            port: None,
            redirect_to: None,
            headers: None,
            certificate_id: None,
            plain_http: None,
        }
    }

    fn wanted(&self, now: &domains::Model) -> Wanted {
        let now = Wanted::of(now);
        Wanted {
            host: now.host,
            path: self.path.clone().unwrap_or(now.path),
            service: self.service.clone().unwrap_or(now.service),
            port: self.port.unwrap_or(now.port),
            redirect_to: self.redirect_to.clone().unwrap_or(now.redirect_to),
            headers: self.headers.clone().unwrap_or(now.headers),
            certificate_id: self.certificate_id.clone().unwrap_or(now.certificate_id),
            plain_http: self.plain_http.unwrap_or(now.plain_http),
        }
    }
}

register_action!(ChangeDomain);

/// The name of the choice in `access_rules`.
const PLAIN_HTTP: &str = "plain_http";

/// Whether a person wants this domain to answer without HTTPS too. `engine` still leads visitors to
/// HTTPS while the app has a login gate or a password.
pub fn plain_http(row: &domains::Model) -> bool {
    row.access_rules.0[PLAIN_HTTP] == true
}

/// Others on the way could read a password or the cookie of a sign-in.
async fn may_be_plain(tx: &WriteTx, row: &domains::Model) -> Result<()> {
    let parts = parts_of(row);
    let parts = parts.iter().map(|part| (&part.service_id, format!("The app at {}", part.path)));
    for (id, app) in std::iter::once((&row.service_id, "This app".to_owned())).chain(parts) {
        if gate::is_on(&**tx, id).await? || site_rules::login_of(&**tx, id).await?.is_some() {
            return Err(Error::invalid(
                PLAIN_HTTP,
                format!(
                    "{app} asks for a sign-in or a password, which others could read without \
                     HTTPS. Take that off first, or leave HTTPS on for everybody."
                ),
            ));
        }
    }
    Ok(())
}

#[async_trait]
impl Action for ChangeDomain {
    const NAME: &'static str = "domains.change";
    const PERMISSION: &'static str = "domains.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let after = self.wanted(&row).checked(tx, &found).await?.describe();
        let mut warnings = match &self.certificate_id {
            Some(Some(id)) => {
                let team_id = &found.place.project.team_id;
                certificates::also_used(&**tx, id, team_id, &row.host).await?
            }
            _ => Vec::new(),
        };
        if self.plain_http == Some(true) {
            may_be_plain(tx, &row).await?;
            warnings.push(format!(
                "Everyone on the way can read and change what is sent to http://{}, also passwords.",
                row.host
            ));
        }
        Ok(Change { before: Wanted::of(&row).describe(), after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let (before, wanted) = (Wanted::of(&row), self.wanted(&row).checked(tx, &found).await?);
        let mut args = before.describe();
        args["id"] = json!(self.id);
        args[PLAIN_HTTP] = json!(before.plain_http);
        args["service"] = json!(before.service);
        let expects = wanted.describe();
        let rules = row.access_rules.0.clone();
        let mut row = row.into_active_model();
        row.path = Set(wanted.path);
        row.service = Set(wanted.service);
        row.port = Set(wanted.port);
        row.redirect_to = Set(wanted.redirect_to);
        row.headers = Set(Json(json!(wanted.headers)));
        row.certificate_id = Set(wanted.certificate_id);
        let mut rules = rules;
        rules[PLAIN_HTTP] = json!(wanted.plain_http);
        row.access_rules = Set(Json(rules));
        row.update(&**tx).await?;
        tell_engine(cx, tx, APPLY, &found).await?;
        if self.certificate_id.is_some() {
            // The person sees soon whether it can be used.
            tell_engine(cx, tx, LOOK, &found).await?;
        }
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

/// Removes a domain. Its visitors get nothing any more.
#[derive(Serialize, Deserialize)]
pub struct DeleteDomain {
    pub id: String,
}

register_action!(DeleteDomain);

#[async_trait]
impl Action for DeleteDomain {
    const NAME: &'static str = "domains.delete";
    const PERMISSION: &'static str = "domains.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(tx, &self.id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let mut warnings = Vec::new();
        if row.status == ACTIVE {
            warnings.push(format!("Visitors of {} no longer reach the app.", row.host));
            if needs_proof(&**tx).await? {
                warnings.push(format!(
                    "To add {} again, your team needs its TXT record at {}.",
                    row.host,
                    proof_name(&row.host)
                ));
            }
        }
        warnings.extend(base_domains::warning(&**tx, &row).await?);
        warnings.extend(records::warning(tx, &self.id).await?);
        Ok(Change { before: Wanted::of(&row).describe(), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = find(tx, &self.id).await?;
        let found = Found::find_active(&**tx, &row.service_id).await?;
        let wanted = Wanted::of(&row);
        let args = json!({
            "id": row.id,
            "service_id": row.service_id,
            "host": wanted.host,
            "path": wanted.path,
            "service": wanted.service,
            "port": wanted.port,
            "redirect_to": wanted.redirect_to,
            "headers": wanted.headers,
            "certificate_id": row.certificate_id,
            "access_rules": row.access_rules.0,
            "is_off": row.is_off,
            "parts": row.parts.0,
        });
        domains::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        forget(tx, &self.id).await?;
        anyway::forget_anyway(tx, &self.id).await?;
        tell_engine(cx, tx, APPLY, &found).await?;
        let undo = Undo::Run { action: CreateDomain::NAME, args, expects: Value::Null };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// What a person can set.
struct Wanted {
    host: String,
    path: String,
    service: Option<String>,
    port: Option<i64>,
    redirect_to: Option<String>,
    headers: BTreeMap<String, String>,
    certificate_id: Option<String>,
    plain_http: bool,
}

impl Wanted {
    fn of(row: &domains::Model) -> Self {
        Self {
            host: row.host.clone(),
            path: row.path.clone(),
            service: row.service.clone(),
            port: row.port,
            redirect_to: row.redirect_to.clone(),
            headers: serde_json::from_value(row.headers.0.clone()).unwrap_or_default(),
            certificate_id: row.certificate_id.clone(),
            plain_http: plain_http(row),
        }
    }

    fn describe(&self) -> Value {
        let mut all = json!({
            "host": self.host,
            "path": self.path,
            "port": self.port,
            "redirect_to": self.redirect_to,
            "headers": self.headers,
            "certificate_id": self.certificate_id,
        });
        // An undo compares this with what an older version wrote down, which knew neither of these.
        if self.plain_http {
            all[PLAIN_HTTP] = json!(true);
        }
        if let Some(service) = &self.service {
            all["service"] = json!(service);
        }
        all
    }

    /// `engine` sends all sites to Caddy at once, so one that Caddy refuses would hold up every
    /// change of every app. Whatever passes here has to be fine there.
    async fn checked(mut self, tx: &WriteTx, found: &Found) -> Result<Self> {
        // It would get the sign-ins that are still sent there.
        if dashboard_names(&**tx).await?.contains(&self.host) {
            let message = "This is or was the address of the dashboard, so no app can have it.";
            return Err(Error::invalid("host", message));
        }
        names::check_path(&self.path)?;
        names::check_headers(&self.headers)?;
        if let Some(service) = &self.service {
            if !matches!(found.service.kind, ServiceKind::Compose | ServiceKind::Template) {
                let message = "Only a Compose project has several services to choose from.";
                return Err(Error::invalid("service", message));
            }
            let fine = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
            if !(1..=255).contains(&service.len()) || !service.bytes().all(fine) {
                let message = "This is not the name of a service in the Compose file.";
                return Err(Error::invalid("service", message));
            }
        }
        if self.port.is_some_and(|port| !(1..=65535).contains(&port)) {
            return Err(Error::invalid("port", "A port is a number from 1 to 65535."));
        }
        if let Some(to) = &self.redirect_to {
            let to = read_host("redirect_to", to)?;
            if to == self.host {
                return Err(Error::invalid("redirect_to", "It cannot lead to itself."));
            }
            if star_covers(&self.host, &to) {
                let own = domains::Entity::find()
                    .filter(domains::Column::Host.eq(&*to))
                    .filter(domains::Column::Status.eq(ACTIVE));
                if own.one(&**tx).await?.is_none() {
                    let message =
                        format!("{to} is one of these names, so it would go in a circle.");
                    return Err(Error::invalid("redirect_to", message));
                }
            }
            let there = domains::Entity::find()
                .filter(domains::Column::Host.eq(&*to))
                .filter(domains::Column::RedirectTo.is_not_null());
            for there in there.all(&**tx).await? {
                // One of another team that only waits says nothing about the name.
                let counts = there.status == ACTIVE || {
                    let owner = Found::find(&**tx, &there.service_id).await?;
                    owner.place.project.team_id == found.place.project.team_id
                };
                if counts {
                    let message =
                        format!("{to} leads to another domain itself. Enter the last one.");
                    return Err(Error::invalid("redirect_to", message));
                }
            }
            self.redirect_to = Some(to);
        }
        if let Some(id) = &self.certificate_id {
            certificates::check_for(&**tx, id, &found.place.project.team_id, &self.host).await?;
        }
        Ok(self)
    }
}

fn has_visitors(kind: ServiceKind) -> Result<()> {
    match kind {
        ServiceKind::App | ServiceKind::Compose | ServiceKind::Template => Ok(()),
        ServiceKind::Database => {
            Err(Error::conflict("A database has no website, so it cannot have a domain."))
        }
    }
}

/// Why this app cannot have the name of `there`. Another team only learns that it is in use, not by
/// whom, and does not stand in the way before it showed that the name is its own.
async fn taken(tx: &WriteTx, there: &domains::Model, mine: &Found) -> Result<Option<Error>> {
    let owner = Found::find(&**tx, &there.service_id).await?;
    let same_team = owner.place.project.team_id == mine.place.project.team_id;
    if !same_team && there.status != ACTIVE {
        return Ok(None);
    }
    let message = match (same_team, owner.service.deleted_at.is_some()) {
        _ if owner.service.id == mine.service.id => format!("This app already has {}.", there.host),
        (true, false) => format!("{} already belongs to {}.", there.host, owner.service.name),
        (true, true) => format!(
            "{} belongs to {}, which is in the bin. Restore it and remove the domain there, or \
             delete it for good.",
            there.host, owner.service.name
        ),
        _ => format!("{} is already in use on this install.", there.host),
    };
    Ok(Some(Error::invalid("host", message)))
}

async fn find(tx: &WriteTx, id: &str) -> Result<domains::Model> {
    let row = domains::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found("domain"))
}

async fn target(tx: &WriteTx, id: &str) -> Result<Target> {
    let row = find(tx, id).await?;
    Ok(Found::find_active(&**tx, &row.service_id).await?.place.target("domain", id))
}

pub(super) async fn tell_engine(cx: &Cx, tx: &WriteTx, handler: &str, found: &Found) -> Result<()> {
    let job = NewJob {
        kind: if handler == LOOK { JobKind::Check } else { JobKind::Update },
        payload: json!({ "handler": handler, "service_id": found.service.id }),
        server_id: found.service.server_id.clone(),
        group_key: None,
        run_at_ms: cx.clock.now_ms(),
    };
    enqueue(tx, job).await.map(drop)
}

/// Keeps `null`, which empties a field, apart from a field that is left out.
fn or_null<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    from: D,
) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::deserialize(from).map(Some)
}

#[cfg(test)]
mod tests;
