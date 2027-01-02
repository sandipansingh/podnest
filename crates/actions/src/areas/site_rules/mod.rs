//! Rules for everything a service shows on the web: who gets in, own headers, where paths lead,
//! and own pages for errors and maintenance.
//!
//! They belong to the service and not to one of its domains, so that no address is a way around
//! them.

mod bots;
pub mod certificates;
mod check;
mod redirects;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::Context;
use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, new_id, secret::for_sealing};
use podnest_db::{
    WriteTx,
    entities::{domains, settings},
    kinds::ServiceKind,
    queue::{JobKind, NewJob, enqueue},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub use bots::Bots;
pub(crate) use check::addresses;
pub use redirects::Redirect;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo,
    areas::{
        domains::{ACTIVE, check_headers, star_covers},
        gate::APPLY,
        services::Found,
        visitor_access::{self, Shared},
    },
    register_action,
};

/// The rules of a service are a row in `settings` with this and its ID. It is not in
/// `services.settings`, because other actions change those without the approval that this needs.
const KEY: &str = "site_rules:";

/// The page that everyone sees while the maintenance is on.
pub const MAINTENANCE: &str = "maintenance";
/// The page for every error from 500 to 599 that has none of its own.
pub const SERVER_ERRORS: &str = "5xx";

const MOST_REDIRECTS: usize = 200;
/// Every request is compared with each of them.
const MOST_BOTS: usize = 100;
const MOST_ADDRESSES: usize = 500;
/// All pages are in Caddy's settings, which stay in its memory.
const LONGEST_PAGE: usize = 64 * 1024;

/// What `engine` tells Caddy about a service.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    /// Everyone sees the maintenance page instead of the app.
    pub maintenance: bool,
    /// HTML by the status it is for, such as `404`, or `5xx` or `maintenance`.
    pub pages: BTreeMap<String, String>,
    /// If there are any, nobody else gets in. An address such as `10.0.0.1`, or a range such as
    /// `10.0.0.0/8`.
    pub allow_ips: Vec<String>,
    /// These never get in, also if they are allowed.
    pub block_ips: Vec<String>,
    /// Added to every answer, replacing what the app sends under the same name.
    pub headers: BTreeMap<String, String>,
    /// Where visitors of a path go instead. The first that fits wins.
    pub redirects: Vec<Redirect>,
    /// Texts get smaller on their way to visitors.
    pub compress: bool,
    pub bots: Bots,
    /// Search engines may list the free addresses. They may always list a domain of a person.
    pub searchable: bool,
    pub login: Option<Login>,
    /// A pattern for addresses that everybody may open, whatever `allow_ips` and `block_ips` say.
    /// Only the dashboard has one, see `dashboard_addresses`.
    pub open_paths: Option<String>,
}

impl Rules {
    /// Nobody gets in. For rules that cannot be read, because they may have kept somebody out.
    pub fn closed() -> Self {
        Self { block_ips: vec!["0.0.0.0/0".into(), "::/0".into()], ..Self::default() }
    }
}

/// The name and password that visitors need. Only the hash of the password is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub username: String,
    #[serde(with = "for_sealing")]
    pub hash: Secret,
}

impl Login {
    /// Takes a moment to compute, so call it where blocking is fine.
    pub fn new(username: impl Into<String>, password: &Secret) -> Result<Self> {
        let username = username.into();
        check::username(&username)?;
        check::password(password)?;
        // Caddy knows it too. A higher cost would also be paid for every wrong try.
        let hash = bcrypt::hash(password.expose(), 10).internal()?;
        Ok(Self { username, hash: hash.into() })
    }

    /// For one that was made elsewhere, such as in the request of an API.
    pub(super) fn check(&self) -> Result<()> {
        check::username(&self.username)?;
        check::hash(&self.hash)
    }

    pub(super) fn shown(&self) -> ShownLogin {
        ShownLogin { username: self.username.clone(), version: self.version() }
    }

    /// Changes with the password and tells nothing about it, because the hash has a random part.
    fn version(&self) -> String {
        short(self.hash.expose())
    }
}

/// The part that people may read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub maintenance: bool,
    pub pages: BTreeMap<String, String>,
    pub allow_ips: Vec<String>,
    pub block_ips: Vec<String>,
    pub headers: BTreeMap<String, String>,
    /// Rows from before it existed do not have it.
    #[serde(default)]
    pub redirects: Vec<Redirect>,
    #[serde(default)]
    pub compress: bool,
    #[serde(default)]
    pub bots: Bots,
    #[serde(default)]
    pub searchable: bool,
    pub login: Option<ShownLogin>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownLogin {
    pub username: String,
    version: String,
}

impl Shown {
    /// For the record. A page can be long, so only its size and a fingerprint are there.
    fn describe(&self) -> Value {
        let page = |(name, page): (&String, &String)| {
            (name.clone(), json!({ "bytes": page.len(), "version": short(page) }))
        };
        let pages: serde_json::Map<_, _> = self.pages.iter().map(page).collect();
        let mut all = json!({
            "maintenance": self.maintenance,
            "pages": pages,
            "allow_ips": self.allow_ips,
            "block_ips": self.block_ips,
            "headers": self.headers,
            "login": self.login,
        });
        // An undo from before these existed compares with a record without them.
        if !self.redirects.is_empty() {
            all["redirects"] = json!(self.redirects);
        }
        if self.compress {
            all["compress"] = json!(true);
        }
        if self.bots != Bots::default() {
            all["bots"] = json!(self.bots);
        }
        if self.searchable {
            all["searchable"] = json!(true);
        }
        all
    }

    fn with(self, login: Option<Login>) -> Rules {
        let Self {
            maintenance,
            pages,
            allow_ips,
            block_ips,
            headers,
            redirects,
            compress,
            bots,
            searchable,
            login: _,
        } = self;
        Rules {
            maintenance,
            pages,
            allow_ips,
            block_ips,
            headers,
            redirects,
            compress,
            bots,
            searchable,
            login,
            open_paths: None,
        }
    }
}

/// Addresses and ranges as people type them, each in one way only and without repeats.
pub(super) fn clean_addresses(field: &str, texts: &[String]) -> Result<Vec<String>> {
    check::addresses(field, texts)
}

fn short(text: &str) -> String {
    Sha256::digest(text).iter().take(6).map(|byte| format!("{byte:02x}")).collect()
}

fn key(service_id: &str) -> String {
    format!("{KEY}{service_id}")
}

fn place(service_id: &str) -> String {
    format!("settings.value_sealed:{}", key(service_id))
}

/// The rules of a service, without the password.
pub async fn read(db: &impl ConnectionTrait, service_id: &str) -> Result<Shown> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    Ok(row.one(db).await?.map_or_else(Shown::default, |row| shown(&row)))
}

/// A damaged row is shown as the closed site it is, so that a person can repair it.
fn shown(row: &settings::Model) -> Shown {
    let value = row.value.as_ref().map_or(Value::Null, |value| value.0.clone());
    serde_json::from_value(value).unwrap_or_else(|error| {
        tracing::error!("{} cannot be read, so the site is closed: {error}", row.key);
        show(Rules::closed())
    })
}

fn whole(cx: &Cx, service_id: &str, row: &settings::Model) -> Result<Rules> {
    let shown = shown(row);
    let login = match &shown.login {
        None => None,
        Some(login) => {
            let sealed = row.value_sealed.as_ref().context("the password is missing").internal()?;
            let hash = cx.secrets.open(sealed.as_str(), &place(service_id))?;
            let hash = String::from_utf8(hash).internal()?.into();
            Some(Login { username: login.username.clone(), hash })
        }
    };
    Ok(shown.with(login))
}

/// The name that visitors need with a password, which can be that of the environment or project.
pub async fn login_of(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<ShownLogin>> {
    if let Some(own) = read(db, service_id).await?.login {
        return Ok(Some(own));
    }
    Ok(match visitor_access::of_service(db, service_id).await? {
        Some((_, Shared::Password { login })) => Some(login),
        _ => None,
    })
}

/// The services whose visitors need a password, like `login_of`.
pub async fn with_password(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(db).await?;
    let own = rows.iter().filter(|row| shown(row).login.is_some());
    let own = own.filter_map(|row| Some(row.key.strip_prefix(KEY)?.to_owned()));
    let shared = visitor_access::All::load(db, None).await?;
    Ok(own.chain(shared.with_password().map(|(id, _)| id.clone())).collect())
}

/// Gives a service a password of its own, unless it has one.
pub(super) async fn give_login(
    cx: &Cx,
    tx: &WriteTx,
    service_id: &str,
    login: Login,
) -> Result<()> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(service_id)));
    let rules = match row.one(&**tx).await? {
        None => Rules::default(),
        Some(row) => whole(cx, service_id, &row)?,
    };
    if rules.login.is_some() {
        return Ok(());
    }
    save(cx, tx, service_id, Rules { login: Some(login), ..rules }).await
}

/// The rules of all services that have any, by the ID of the service, with the passwords of their
/// environments and projects. `engine` asks this when it builds the routes.
pub async fn all(cx: &Cx) -> Result<HashMap<String, Rules>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let rows = rows.all(cx.db.read()).await?;
    let read = |row: &settings::Model| {
        let id = row.key.strip_prefix(KEY)?;
        // One damaged row must neither open its site nor hold up all others.
        let rules = whole(cx, id, row).unwrap_or_else(|error| {
            tracing::error!("the site rules of {id} cannot be read, so it is closed: {error}");
            Rules::closed()
        });
        Some((id.to_owned(), rules))
    };
    let mut all: HashMap<String, Rules> = rows.iter().filter_map(read).collect();
    let shared = visitor_access::All::load(cx.db.read(), None).await?;
    for (id, scope) in shared.with_password() {
        let rules = all.entry(id.clone()).or_default();
        if rules.login.is_some() {
            continue;
        }
        match shared.login(cx, scope) {
            Ok(login) => rules.login = Some(login),
            Err(error) => {
                tracing::error!("the shared password for {id} cannot be read: {error}");
                *rules = Rules::closed();
            }
        }
    }
    Ok(all)
}

/// For every action that makes a copy of a service, or brings one up to date. Without it, everyone
/// could open the copy of an app that needs a password. The copy is not in maintenance, and search
/// engines do not list its free address, because it can be a preview.
///
/// What only the copy has against visitors stays, as a person may have set it there.
pub async fn copy(cx: &Cx, tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let row = async |id: &str| {
        settings::Entity::find().filter(settings::Column::Key.eq(key(id))).one(&**tx).await
    };
    let Some(original) = row(from).await? else { return Ok(()) };
    let mut rules = Rules { maintenance: false, searchable: false, ..whole(cx, from, &original)? };
    if let Some(row) = row(to).await?
        && let Ok(own) = whole(cx, to, &row)
    {
        rules.maintenance = own.maintenance;
        rules.searchable = own.searchable;
        rules.login = rules.login.or(own.login);
        if rules.allow_ips.is_empty() {
            rules.allow_ips = own.allow_ips;
        }
        let more = own.block_ips.into_iter().filter(|ip| !rules.block_ips.contains(ip));
        let more: Vec<_> = more.collect();
        rules.block_ips.extend(more);
        rules.bots = rules.bots.and(own.bots);
    }
    save(cx, tx, to, rules).await
}

async fn save(cx: &Cx, tx: &WriteTx, service_id: &str, rules: Rules) -> Result<()> {
    settings::Entity::delete_many()
        .filter(settings::Column::Key.eq(key(service_id)))
        .exec(&**tx)
        .await?;
    if rules == Rules::default() {
        return Ok(());
    }
    let sealed = match &rules.login {
        Some(login) => Some(cx.secrets.seal(login.hash.expose().as_bytes(), &place(service_id))?),
        None => None,
    };
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key(service_id)),
        value: Set(Some(Json(json!(show(rules))))),
        value_sealed: Set(sealed.map(Into::into)),
    })
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

fn show(rules: Rules) -> Shown {
    let Rules {
        maintenance,
        pages,
        allow_ips,
        block_ips,
        headers,
        redirects,
        compress,
        bots,
        searchable,
        login,
        open_paths: _,
    } = rules;
    let login = login.map(|login| login.shown());
    Shown {
        maintenance,
        pages,
        allow_ips,
        block_ips,
        headers,
        redirects,
        compress,
        bots,
        searchable,
        login,
    }
}

/// Changes the rules of a service. What is `None` stays, and a list replaces the whole list.
#[derive(Serialize, Deserialize)]
pub struct ChangeSiteRules {
    pub service_id: String,
    pub maintenance: Option<bool>,
    pub pages: Option<BTreeMap<String, String>>,
    pub allow_ips: Option<Vec<String>>,
    pub block_ips: Option<Vec<String>>,
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub redirects: Option<Vec<Redirect>>,
    #[serde(default)]
    pub compress: Option<bool>,
    #[serde(default)]
    pub bots: Option<Bots>,
    #[serde(default)]
    pub searchable: Option<bool>,
    /// `Some(None)` lets people in without a password.
    #[serde(default, deserialize_with = "or_null", skip_serializing_if = "Option::is_none")]
    pub login: Option<Option<Login>>,
}

/// Keeps `null`, which empties a field, apart from a field that is left out.
fn or_null<'de, D: Deserializer<'de>>(
    from: D,
) -> std::result::Result<Option<Option<Login>>, D::Error> {
    Option::deserialize(from).map(Some)
}

impl ChangeSiteRules {
    pub fn new(service_id: impl Into<String>) -> Self {
        Self {
            service_id: service_id.into(),
            maintenance: None,
            pages: None,
            allow_ips: None,
            block_ips: None,
            headers: None,
            redirects: None,
            compress: None,
            bots: None,
            searchable: None,
            login: None,
        }
    }

    /// Checks what is new and puts it over what is there. `engine` sends all sites to Caddy at
    /// once, so a rule that Caddy refuses would hold up every change of every app.
    ///
    /// `hosts` are the service's own domains, where a redirect could come round again.
    fn over(&self, now: Rules, hosts: &[String]) -> Result<Rules> {
        if let Some(pages) = &self.pages {
            check::pages(pages)?;
        }
        if let Some(headers) = &self.headers {
            check_headers(headers)?;
        }
        let ips = |field, new: &Option<Vec<String>>, now| match new {
            Some(new) => check::addresses(field, new),
            None => Ok(now),
        };
        if let Some(Some(login)) = &self.login {
            login.check()?;
        }
        Ok(Rules {
            maintenance: self.maintenance.unwrap_or(now.maintenance),
            allow_ips: ips("allow_ips", &self.allow_ips, now.allow_ips)?,
            block_ips: ips("block_ips", &self.block_ips, now.block_ips)?,
            pages: self.pages.clone().unwrap_or(now.pages),
            headers: self.headers.clone().unwrap_or(now.headers),
            redirects: match &self.redirects {
                Some(new) => redirects::check(new, hosts)?,
                None => now.redirects,
            },
            compress: self.compress.unwrap_or(now.compress),
            bots: match &self.bots {
                Some(new) => new.check()?,
                None => now.bots,
            },
            searchable: self.searchable.unwrap_or(now.searchable),
            login: self.login.clone().unwrap_or(now.login),
            open_paths: None,
        })
    }
}

/// The names of a service, and those of `redirects` that one of its stars covers.
async fn hosts(tx: &WriteTx, service_id: &str, redirects: &[Redirect]) -> Result<Vec<String>> {
    let rows = domains::Entity::find().filter(domains::Column::ServiceId.eq(service_id));
    let mut hosts: Vec<_> = rows.all(&**tx).await?.into_iter().map(|domain| domain.host).collect();
    for to in redirects.iter().filter_map(Redirect::other_host).collect::<BTreeSet<_>>() {
        if leads_here(tx, service_id, &hosts, &to).await? && !hosts.contains(&to) {
            hosts.push(to);
        }
    }
    Ok(hosts)
}

/// Whether visitors of `to` end up at the service that has `hosts`.
async fn leads_here(tx: &WriteTx, service_id: &str, hosts: &[String], to: &str) -> Result<bool> {
    if hosts.iter().any(|host| host == to) {
        return Ok(true);
    }
    if !hosts.iter().any(|host| star_covers(host, to)) {
        return Ok(false);
    }
    let others = domains::Entity::find()
        .filter(domains::Column::Host.eq(to))
        .filter(domains::Column::ServiceId.ne(service_id))
        .filter(domains::Column::Status.eq(ACTIVE));
    Ok(others.one(&**tx).await?.is_none())
}

/// Refuses a new domain that a redirect of its own service leads to, if visitors would then go round
/// for ever. Redirects that have nothing to do with it do not hold it up.
pub(super) async fn check_domain(tx: &WriteTx, service_id: &str, new: &str) -> Result<()> {
    let redirects = read(&**tx, service_id).await?.redirects;
    let (name, mut to_it) = (new.to_owned(), None);
    for to in redirects.iter().filter_map(Redirect::other_host).collect::<BTreeSet<_>>() {
        if leads_here(tx, service_id, std::slice::from_ref(&name), &to).await? {
            to_it = Some(to);
        }
    }
    let Some(to) = to_it else { return Ok(()) };
    let mut hosts = hosts(tx, service_id, &redirects).await?;
    hosts.push(to.clone());
    let Some(first) = redirects::circle(&redirects, &hosts) else { return Ok(()) };
    Err(Error::invalid(
        "host",
        format!(
            "The redirect from {} leads to {to}, so visitors would go round in a circle. Change or \
             remove that redirect first.",
            first.from
        ),
    ))
}

register_action!(ChangeSiteRules);

#[async_trait]
impl Action for ChangeSiteRules {
    const NAME: &'static str = "site_rules.change";
    const PERMISSION: &'static str = "services.update";
    // It can open a site to everyone, or close it to its visitors.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = Found::find_active(&**tx, &self.service_id).await?.service;
        if service.kind == ServiceKind::Database {
            return Err(Error::conflict("A database has no web address, so it needs no rules."));
        }
        let before = read(&**tx, &service.id).await?;
        let redirects = self.redirects.as_deref().unwrap_or_default();
        let hosts = hosts(tx, &service.id, redirects).await?;
        let mut after = show(self.over(before.clone().with(None), &hosts)?);
        if self.login.is_none() {
            after.login = before.login.clone();
        }
        let mut warnings = Vec::new();
        if after.maintenance && !before.maintenance {
            warnings.push("Visitors see the maintenance page instead of the app.");
        }
        match (&before.login, &after.login) {
            (Some(_), None) => match visitor_access::of_service(&**tx, &service.id).await? {
                Some((_, Shared::Password { .. })) => warnings
                    .push("Visitors need the password of its environment or project from then on."),
                _ => warnings.push("Visitors get in without a password."),
            },
            (None, Some(_)) => {
                warnings.push("Visitors need the password, and so do other programs.");
            }
            (Some(before), Some(after)) if before != after => {
                warnings.push("The name or password changes.");
            }
            _ => {}
        }
        if after.allow_ips != before.allow_ips {
            warnings.push(if after.allow_ips.is_empty() {
                "Visitors get in from every IP address that is not blocked."
            } else {
                "Visitors from all other IP addresses are kept out."
            });
        }
        if before.block_ips.iter().any(|ip| !after.block_ips.contains(ip)) {
            warnings.push("Some IP addresses are no longer blocked.");
        }
        if after.compress && !before.compress {
            warnings.push(
                "Where a page shows a secret next to text that somebody else wrote, its size can \
                 help to guess the secret.",
            );
        }
        if after.bots.opens(&before.bots) {
            warnings.push("Some bots, paths or break-in tries are no longer blocked.");
        }
        let mut warnings: Vec<_> = warnings.into_iter().map(str::to_owned).collect();
        let closed = after.bots.paths.iter().filter(|path| !before.bots.paths.contains(path));
        warnings.extend(closed.map(|path| format!("Nobody gets to {path}, not even people.")));
        let new = after.redirects.iter().filter(|new| !before.redirects.contains(new));
        let away: BTreeSet<_> = new.filter_map(Redirect::other_host).collect();
        let away = away.into_iter().filter(|host| !hosts.contains(host));
        warnings.extend(away.map(|host| format!("Some visitors are sent on to {host}.")));
        Ok(Change { before: before.describe(), after: after.describe(), warnings })
    }

    /// The record only shows how long a page is, but a page can hold a script.
    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        let pages = self.pages.iter().filter(|pages| !pages.is_empty());
        pages.map(|pages| ("pages", json!(pages).to_string().into())).collect()
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = settings::Entity::find().filter(settings::Column::Key.eq(key(&self.service_id)));
        let mut lost = false;
        let before = match row.one(&**tx).await? {
            None => Rules::default(),
            Some(row) => match whole(cx, &self.service_id, &row) {
                Ok(rules) => rules,
                Err(error) => {
                    tracing::error!("the password of {} cannot be read: {error}", self.service_id);
                    if self.login.is_none() {
                        return Err(Error::conflict(
                            "The saved password cannot be read, so this site is closed. Set a new \
                             password or remove it.",
                        ));
                    }
                    lost = true;
                    shown(&row).with(None)
                }
            },
        };
        let redirects = self.redirects.as_deref().unwrap_or_default();
        let hosts = hosts(tx, &self.service_id, redirects).await?;
        let after = self.over(before.clone(), &hosts)?;
        let opposite = Self {
            service_id: self.service_id.clone(),
            maintenance: self.maintenance.map(|_| before.maintenance),
            pages: self.pages.as_ref().map(|_| before.pages),
            allow_ips: self.allow_ips.as_ref().map(|_| before.allow_ips),
            block_ips: self.block_ips.as_ref().map(|_| before.block_ips),
            headers: self.headers.as_ref().map(|_| before.headers),
            redirects: self.redirects.as_ref().map(|_| before.redirects),
            compress: self.compress.map(|_| before.compress),
            bots: self.bots.as_ref().map(|_| before.bots),
            searchable: self.searchable.map(|_| before.searchable),
            login: self.login.as_ref().map(|_| before.login),
        };
        let undo = if lost {
            Undo::Impossible { reason: "The password before this could not be read.".to_owned() }
        } else {
            let expects = show(after.clone()).describe();
            Undo::Run { action: Self::NAME, args: json!(opposite), expects }
        };
        save(cx, tx, &self.service_id, after).await?;
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({ "handler": APPLY, "service_id": self.service_id }),
            server_id: LOCAL_SERVER.to_owned(),
            group_key: None,
            run_at_ms: cx.clock.now_ms(),
        };
        enqueue(tx, job).await?;
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

#[cfg(test)]
mod tests;
