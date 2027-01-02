//! The domains of an app.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::{
    Ref, Target,
    areas::{
        domains::{
            ACTIVE, ChangeDomain, ChangeParts, Check, CheckAgain, CreateDomain, CreateRecords,
            DeleteDomain, GetCertificate, Part, Records, RemoveRecords, StarAccount,
            StopCertificate, SwitchDomain, UseAnyway, WAITING, Wildcard, checks, parts_of,
            plain_http, read_name, records, star_accounts, star_covers, star_of, star_states,
            used_anyway,
        },
        services::{Found, free_domain},
        tunnel,
    },
};
use podnest_core::Error;
use podnest_db::{
    entities::domains,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Select},
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, Page, PlanOnly, Query,
    later::Id,
    list::{Order, PageQuery},
};

/// A certificate usually takes a few seconds. After this many milliseconds something is wrong.
const LONG: i64 = 10 * 60 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Domain {
    pub id: String,
    pub host: String,
    /// Only this part of the domain leads to the app. `/` means all of it
    pub path: String,
    /// The service in the Compose file that it leads to. Empty means the one that the settings or
    /// `port` say
    pub service: Option<String>,
    /// Empty means the port of the app
    pub port: Option<i64>,
    /// Another domain that visitors are led to
    pub redirect_to: Option<String>,
    /// Empty means that Podnest gets one by itself
    pub certificate_id: Option<String>,
    /// Added to every answer
    #[schema(value_type = BTreeMap<String, String>)]
    pub headers: Value,
    pub access_rules: Value,
    /// Whether the app also answers without HTTPS. While it asks for a sign-in or a password, visitors
    /// are led to HTTPS all the same
    pub plain_http: bool,
    /// `waiting_for_dns`, `waiting_for_certificate`, `live` or `failed`
    pub status: String,
    /// Somebody switched it off: visitors see a page that says so, and everything else stays
    pub is_off: bool,
    /// The other apps that answer at paths of this domain
    pub parts: Vec<Part>,
    /// What is wrong and what helps. Also there if a live domain stops leading here
    pub problem: Option<String>,
    /// What to add at the DNS provider, such as `A shop.com 203.0.113.7`. Empty if nothing is
    /// needed, or until Podnest knows the address of the server
    pub dns_record: Option<String>,
    /// A second record to add, which shows that the name is yours, such as
    /// `TXT _podnest.shop.com podnest-team=1f…`. Only while it is missing, and only if several
    /// teams use this Podnest. The domain is removed after 7 days without it
    pub proof_record: Option<String>,
    /// What a DNS account that the team connected can do for this domain. Empty if there is nothing
    /// to do
    pub dns_account: Option<DomainDns>,
    /// An Owner of the first team uses it although its public DNS does not lead here
    pub used_anyway: bool,
    /// For a star such as `*.shop.com`, and for a single name while it has no certificate or if
    /// somebody chose this way for it. Empty if it uses a certificate of your own
    pub star_certificate: Option<StarCertificate>,
}

/// A certificate that Podnest gets through a DNS account of the team, but only after somebody chose
/// that. It is the only way for all names of a star. For a single name, it also works if the ports 80
/// and 443 are closed
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct StarCertificate {
    /// The name of the connection that it comes through, or could. Empty if no DNS account of the
    /// team holds the domain
    pub account: Option<String>,
    /// `no_account`, `possible`: nothing happens until somebody chooses it, `working`, `failed`: see
    /// `problem`; Podnest tries again by itself, or `made`
    pub state: String,
    /// In milliseconds. Podnest gets a new one long before
    pub expires_at: Option<i64>,
    pub problem: Option<String>,
}

impl StarCertificate {
    fn new(offered: &Records, chosen: Option<StarAccount>, now: Wildcard) -> Self {
        let state = match (&chosen, &offered.account) {
            (None, None) => "no_account",
            (None, Some(_)) => "possible",
            (Some(_), _) if now.problem.is_some() => "failed",
            (Some(_), _) if now.expires_at.is_some() => "made",
            (Some(_), _) => "working",
        };
        let account = chosen.map(|chosen| chosen.account).or_else(|| offered.account.clone());
        Self {
            account: account.map(|account| account.name),
            state: state.to_owned(),
            expires_at: now.expires_at,
            problem: now.problem,
        }
    }
}

/// The records of a domain at a DNS account that the team connected
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DomainDns {
    /// The name of the connection
    pub account: String,
    /// The domain that the account holds, such as `shop.com` for `www.shop.com`
    pub zone: String,
    /// `possible`: nothing happens until somebody chooses it. `working`: they are being made or
    /// removed. `failed`: see `problem`; it can be chosen again. `made`: Podnest made them
    pub state: String,
    /// What Podnest would make, such as `A shop.com 203.0.113.7`. Empty if nothing is missing
    pub missing: Vec<String>,
    /// What Podnest made, and removes together with the domain
    pub made: Vec<String>,
    pub problem: Option<String>,
}

impl DomainDns {
    fn new(check: &Check, found: Records, tunnel: bool) -> Option<Self> {
        let missing = if tunnel { Vec::new() } else { found.missing(check) };
        let account = found
            .account
            .as_ref()
            .or_else(|| found.sure().next().map(|made| &made.account))?
            .clone();
        let state = match () {
            () if found.remove || !found.wanted.is_empty() => "working",
            () if found.problem.is_some() => "failed",
            () if !missing.is_empty() => "possible",
            () if found.sure().next().is_some() => "made",
            () => return None,
        };
        Some(Self {
            account: account.name,
            zone: account.zone,
            state: state.to_owned(),
            missing,
            made: found.sure().map(|made| made.record.clone()).collect(),
            problem: found.problem,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDomain {
    pub host: String,
    pub path: Option<String>,
    /// For a Compose project: the service in its file that the domain leads to
    pub service: Option<String>,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditDomain {
    pub path: Option<String>,
    /// For a Compose project: the service in its file. `null` goes back to what the settings say
    #[serde(default, deserialize_with = "or_null")]
    #[schema(value_type = Option<String>)]
    pub service: Option<Option<String>>,
    /// `null` goes back to the port of the app
    #[serde(default, deserialize_with = "or_null")]
    #[schema(value_type = Option<i64>)]
    pub port: Option<Option<i64>>,
    /// `null` shows the app again
    #[serde(default, deserialize_with = "or_null")]
    #[schema(value_type = Option<String>)]
    pub redirect_to: Option<Option<String>>,
    /// A certificate that somebody added. `null` lets Podnest get one by itself
    #[serde(default, deserialize_with = "or_null")]
    #[schema(value_type = Option<String>)]
    pub certificate_id: Option<Option<String>>,
    /// Replaces all of them
    pub headers: Option<BTreeMap<String, String>>,
    pub access_rules: Option<Value>,
    /// `true` lets the app also answer without HTTPS, for devices that cannot do it
    pub plain_http: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DomainParts {
    /// All of them. One that is left out is removed
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DomainSwitch {
    pub is_off: bool,
}

/// Keeps `null` apart from a field that is left out.
fn or_null<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    from: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(from).map(Some)
}

impl Domain {
    fn new(
        row: domains::Model,
        check: Option<Check>,
        found: Records,
        star: Option<StarCertificate>,
        through_tunnel: bool,
        used_anyway: bool,
        now: i64,
    ) -> Self {
        let known = check.is_some();
        let check = check.unwrap_or_default();
        let dns_account = DomainDns::new(&check, found, through_tunnel);
        let late = check.active_since.is_some_and(|since| now - since > LONG);
        let status = match (row.status == ACTIVE, check.ready || !known, late) {
            (false, ..) => WAITING,
            (true, true, _) => "live",
            (true, false, false) => "waiting_for_certificate",
            (true, false, true) => "failed",
        };
        let parts = parts_of(&row);
        Self {
            plain_http: plain_http(&row),
            id: row.id,
            host: row.host,
            path: row.path,
            service: row.service,
            port: row.port,
            redirect_to: row.redirect_to,
            certificate_id: row.certificate_id,
            headers: row.headers.0,
            access_rules: row.access_rules.0,
            status: status.to_owned(),
            is_off: row.is_off,
            parts,
            problem: check.problem,
            proof_record: check.proof,
            dns_record: check.record.filter(|_| !through_tunnel),
            dns_account,
            used_anyway,
            star_certificate: star,
        }
    }
}

/// One page of the domains of a service, if the caller may see them.
async fn domains_of(
    state: &AppState,
    caller: &Caller,
    id: &str,
    page: PageQuery,
    rows: Select<domains::Entity>,
) -> Result<Page<Domain>, Error> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, id).await?;
    caller.require("domains.read", &Target { id: None, ..found.place.target("domain", "") })?;
    let rows = rows.filter(domains::Column::ServiceId.eq(id));
    let id_of = |row: &domains::Model| row.id.clone();
    let found = page.read(db, rows, domains::Column::Id, Order::OldestFirst, id_of, Some).await?;
    let mut checks = checks(db, found.items.iter().map(|row| &*row.id)).await?;
    let mut records = records(db, found.items.iter().map(|row| &*row.id)).await?;
    let anyway = used_anyway(db).await?;
    let mut chosen = star_accounts(db).await?;
    let mut stars = star_states(db, found.items.iter().map(|row| &*row.id)).await?;
    let through_tunnel = tunnel::describe(db).await?["on"] == true;
    let now = state.cx.clock.now_ms();
    let show = |row: domains::Model| {
        let check = checks.remove(&row.id);
        let records = records.remove(&row.id).unwrap_or_default();
        let has_one = check.as_ref().is_some_and(|check| check.ready);
        let is_offered = star_of(&row.host).is_some()
            || chosen.contains_key(&row.id)
            || (records.account.is_some() && !has_one);
        let star = is_offered && row.certificate_id.is_none() && !through_tunnel;
        let star = star.then(|| {
            let state = stars.remove(&row.id).unwrap_or_default();
            StarCertificate::new(&records, chosen.remove(&row.id), state)
        });
        let used_anyway = anyway.contains(&row.id);
        Domain::new(row, check, records, star, through_tunnel, used_anyway, now)
    };
    Ok(Page { items: found.items.into_iter().map(show).collect(), next: found.next })
}

/// Domains of a service, each with what is still missing
#[utoipa::path(get, path = "/services/{id}/domains", operation_id = "list_domains",
    params(("id" = String, Path), PageQuery), responses((status = 200, body = Page<Domain>)))]
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(page): Query<PageQuery>,
) -> Answer<Page<Domain>> {
    Ok(Json(domains_of(&state, &caller, &id, page, domains::Entity::find()).await?))
}

/// One domain
#[utoipa::path(get, path = "/services/{id}/domains/{item}", operation_id = "read_domain",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Domain)))]
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path((id, item)): Path<(String, String)>,
) -> Answer<Domain> {
    let row = domains::Entity::find_by_id(item);
    let mut found = domains_of(&state, &caller, &id, PageQuery::default(), row).await?;
    Ok(Json(found.items.pop().ok_or_else(|| Error::not_found("domain"))?))
}

/// Add a domain. It goes live once its DNS leads to the server
#[utoipa::path(post, path = "/services/{id}/domains", operation_id = "create_domain",
    params(("id" = String, Path)), request_body = NewDomain,
    responses((status = 200, body = Changed<Id>)))]
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewDomain>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    if !is_own_below_apps(&state, &caller, &id, &new.host).await? {
        is_free(&state, &new.host)?;
    }
    let mut action = CreateDomain::new(id, new.host);
    if let Some(path) = new.path {
        action.path = path;
    }
    action.service = new.service;
    action.port = new.port;
    action.redirect_to = new.redirect_to;
    caller.change(&state, plan, action).await
}

/// Change what visitors of a domain get
#[utoipa::path(patch, path = "/services/{id}/domains/{item}", operation_id = "change_domain",
    params(("id" = String, Path), ("item" = String, Path)), request_body = EditDomain,
    responses((status = 200, body = Changed<Id>)))]
pub async fn change(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(edit): Body<EditDomain>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    if edit.access_rules.is_some() {
        return Err(Error::NotBuiltYet.into());
    }
    let mut action = ChangeDomain::new(item);
    action.path = edit.path;
    action.service = edit.service;
    action.port = edit.port;
    action.redirect_to = edit.redirect_to;
    action.headers = edit.headers;
    action.certificate_id = edit.certificate_id;
    action.plain_http = edit.plain_http;
    caller.change(&state, plan, action).await
}

/// Switch a domain off or on again
///
/// While it is off, visitors see a page that says so. Its name, settings and certificate stay.
#[utoipa::path(put, path = "/services/{id}/domains/{item}/switch", operation_id = "switch_domain",
    params(("id" = String, Path), ("item" = String, Path)), request_body = DomainSwitch,
    responses((status = 200, body = Changed<Id>)))]
pub async fn switch(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<DomainSwitch>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, SwitchDomain { id: item, is_off: new.is_off }).await
}

/// Let other apps answer at paths of a domain, such as `/api`
///
/// They belong to the same team, run on the same server and have no login gate. The longest path that
/// fits wins, and the app of the domain answers everywhere else.
#[utoipa::path(put, path = "/services/{id}/domains/{item}/parts",
    operation_id = "change_domain_parts",
    params(("id" = String, Path), ("item" = String, Path)), request_body = DomainParts,
    responses((status = 200, body = Changed<Id>)))]
pub async fn change_parts(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<DomainParts>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, ChangeParts { id: item, parts: new.parts }).await
}

/// Remove a domain. Its visitors get nothing any more
#[utoipa::path(delete, path = "/services/{id}/domains/{item}", operation_id = "delete_domain",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, DeleteDomain { id: item }).await
}

/// Make the missing DNS records at the DNS account that holds the domain
///
/// Only possible if `dns_account` of the domain says so. A record that is already there is never
/// changed.
#[utoipa::path(post, path = "/services/{id}/domains/{item}/records",
    operation_id = "create_domain_records",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
pub async fn create_records(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CreateRecords { id: item }).await
}

/// Remove the DNS records that Podnest made for a domain, and no others
#[utoipa::path(delete, path = "/services/{id}/domains/{item}/records",
    operation_id = "remove_domain_records",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
pub async fn remove_records(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, RemoveRecords { id: item }).await
}

/// Let Podnest get and renew the certificate of a domain through a DNS account
///
/// Only possible if `star_certificate` of the domain says so. For each new certificate, Podnest adds
/// a TXT record at the DNS account that holds the domain, and removes it after some minutes.
#[utoipa::path(post, path = "/services/{id}/domains/{item}/certificate",
    operation_id = "get_domain_certificate",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
pub async fn get_certificate(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, GetCertificate { id: item }).await
}

/// Throw away the certificate that Podnest got through a DNS account, and get no new one there
#[utoipa::path(delete, path = "/services/{id}/domains/{item}/certificate",
    operation_id = "stop_domain_certificate",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
pub async fn stop_certificate(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, StopCertificate { id: item }).await
}

/// Use a domain although its public DNS does not lead here
///
/// For a name that only exists in the DNS of a home or a company. Only an Owner of the first team can
/// do it. If several teams use this Podnest, the team's TXT record is still needed.
#[utoipa::path(post, path = "/services/{id}/domains/{item}/anyway",
    operation_id = "use_domain_anyway",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
pub async fn use_anyway(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, UseAnyway { id: item }).await
}

/// Check the DNS of a domain again before visitors get in
#[utoipa::path(delete, path = "/services/{id}/domains/{item}/anyway",
    operation_id = "check_domain_again",
    params(("id" = String, Path), ("item" = String, Path)),
    responses((status = 200, body = Changed<Id>)))]
pub async fn check_again(
    State(state): State<AppState>,
    caller: Caller,
    Path((_, item)): Path<(String, String)>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, CheckAgain { id: item }).await
}

/// Whether this is the name that the app would have by itself if it were on Podnest's own server. On
/// another one it can be a domain like any other, for those who lead it there with a DNS record.
async fn is_own_below_apps(
    state: &AppState,
    caller: &Caller,
    id: &str,
    host: &str,
) -> Result<bool, Error> {
    let Some(apps) = &state.config.apps_domain else { return Ok(false) };
    let found = match Found::find_active(state.cx.db.read(), id).await {
        Ok(found) => found,
        // The change itself says so.
        Err(Error::NotFound { .. }) => return Ok(false),
        Err(error) => return Err(error),
    };
    let own = format!("{}.{apps}", found.service.slug).to_ascii_lowercase();
    Ok(read_name("host", host)? == own
        && free_domain(Some(apps), &found.service.server_id).is_none()
        // Nobody learns here what an app of others is called.
        && caller.require("services.read", &found.target()).is_ok())
}

/// The names of Podnest itself. Every app has one below the apps domain already, and a new app
/// could need any of the others.
fn is_free(state: &AppState, host: &str) -> Result<(), Error> {
    let host = read_name("host", host)?;
    let own = [&state.config.dashboard_domain, &state.config.apps_domain];
    if own.into_iter().flatten().any(|own| star_covers(&host, &own.to_ascii_lowercase())) {
        let message = format!(
            "{host} would also cover an address of Podnest itself. Add the names that you need one \
             by one."
        );
        return Err(Error::invalid("host", message));
    }
    if state.config.dashboard_domain.as_deref().is_some_and(|own| own.eq_ignore_ascii_case(&host)) {
        return Err(Error::invalid("host", "This is the address of the dashboard."));
    }
    let apps = state.config.apps_domain.as_deref().map(str::to_ascii_lowercase);
    match apps {
        Some(apps) if host == apps || host.ends_with(&format!(".{apps}")) => {
            let message = format!("Podnest gives out the names below {apps} by itself.");
            Err(Error::invalid("host", message))
        }
        _ => Ok(()),
    }
}
