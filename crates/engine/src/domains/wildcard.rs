//! Gets one certificate for all addresses of the apps domain and renews it.
//!
//! Let's Encrypt gives such a certificate only to somebody who can change the DNS of the domain.
//! So this needs a DNS account that the first team connected. Podnest does it by itself, because
//! Caddy would need another plugin for every DNS provider.

use std::{path::PathBuf, pin::Pin, sync::Arc, time::Duration};

use anyhow::{Context, anyhow};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, BodyWrapper, BytesResponse, ChallengeType,
    HttpClient, Identifier, LetsEncrypt, NewAccount, NewOrder, Order, OrderStatus, RetryPolicy,
};
use podnest_actions::{
    Cx,
    areas::{
        connections,
        domains::{WILDCARD, Wildcard, wildcard},
    },
    instance_team,
};
use podnest_core::{Error, OrInternal, Result, Secret, new_id};
use podnest_db::{
    entities::{connections as rows, servers, settings},
    kinds::ConnectionKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, sea_query::OnConflict,
    },
    values::Json,
};
use podnest_integrations::dns::{DnsProvider, Record, RecordKind, Zone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, sleep};
use x509_parser::pem::parse_x509_pem;

use super::{Dns, HOUR, MINUTE};
use crate::{Engine, routes::Certificate, work::Every};

/// For each answer of Let's Encrypt that takes time.
const PATIENCE: RetryPolicy = RetryPolicy::new().timeout(Duration::from_secs(120));

inventory::submit! {
    Every {
        name: "wildcard",
        seconds: 60,
        run: |engine| Box::pin(async move { look_after_wildcard(&engine).await }),
    }
}

/// Who gives the certificates.
#[derive(Clone, Debug)]
pub struct Acme {
    pub directory: String,
    /// Trusts only this one. For tests.
    pub root: Option<PathBuf>,
    /// How long a new DNS record may take until all servers of the domain know it.
    pub wait: Duration,
}

impl Default for Acme {
    fn default() -> Self {
        Self {
            directory: LetsEncrypt::Production.url().to_owned(),
            root: None,
            wait: Duration::from_secs(5 * 60),
        }
    }
}

/// What only `engine` may read.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    /// The account at `directory`, with its private key.
    account: Option<Value>,
    directory: String,
    certificate: Option<Made>,
    /// A DNS record that must be removed. Saved before it is written, so that it does not stay if
    /// `engine` is stopped.
    challenge: Option<Challenge>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Made {
    apps_domain: String,
    chain: String,
    #[serde(with = "podnest_core::secret::for_sealing")]
    key: Secret,
    renew_at: i64,
    expires_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Challenge {
    connection_id: String,
    zone_id: String,
    zone: String,
    name: String,
    value: String,
}

/// The apps domain, if it needs a public certificate. Also while this server has a tunnel: other
/// servers have none, and this one can lose it.
fn needs_one(engine: &Engine) -> Option<&String> {
    engine.config.apps_domain.as_ref().filter(|_| !engine.config.tls_internal)
}

/// Gets the certificate, or a new one when it gets old.
pub async fn look_after_wildcard(engine: &Arc<Engine>) -> Result<()> {
    let (cx, now) = (&engine.cx, engine.cx.clock.now_ms());
    let Some(domain) = needs_one(engine) else {
        return Ok(());
    };
    let accounts = accounts(cx).await?;
    let before = wildcard(cx.db.read()).await?;
    if accounts.is_empty() && before.is_none() {
        return Ok(());
    }
    let mut state = before.clone().unwrap_or_default();
    let mut kept = load(cx).await?;
    let made = kept.certificate.as_ref().filter(|made| made.apps_domain == *domain);
    if made.is_some_and(|made| now < made.renew_at) && kept.challenge.is_none() {
        return Ok(());
    }
    let tried = fingerprint(&accounts, domain);
    if state.tried == tried && now < state.next_try_at {
        return Ok(());
    }
    // Counts as failed until it is done, so that a crash is not repeated without a pause. Let's
    // Encrypt refuses everything for a while after too many tries.
    state.failed = if state.tried == tried { state.failed + 1 } else { 1 };
    state.next_try_at = now + pause(state.failed);
    state.tried = tried;
    state.expires_at = made.map(|made| made.expires_at).filter(|at| *at > now);
    save(cx, &state, &kept).await?;

    match renew(engine, domain, &accounts, &state, &mut kept).await {
        Ok(made) => {
            state = Wildcard {
                expires_at: Some(made.expires_at),
                next_try_at: made.renew_at,
                tried: state.tried,
                ..Default::default()
            };
            kept.certificate = Some(made);
        }
        Err(error) => {
            if let Error::Internal(cause) = &error {
                tracing::error!("the certificate for *.{domain}: {cause:#}");
            }
            state.problem = Some(error.public_message());
        }
    }
    save(cx, &state, &kept).await?;
    // Also after a failure, because the old certificate may have ended.
    for server in servers::Entity::find().all(cx.db.read()).await? {
        // The check of the server sends it again when it answers.
        if let Err(error) = engine.apply_routes(&server.id).await {
            tracing::warn!("{} did not take the new certificate: {error}", server.name);
        }
    }
    Ok(())
}

/// The certificate for `*.<apps domain>`, if there is one that is still good.
pub(crate) async fn certificate(engine: &Engine) -> Result<Option<Certificate>> {
    let Some(domain) = needs_one(engine) else {
        return Ok(None);
    };
    let made = load(&engine.cx).await?.certificate;
    let good =
        |made: &Made| made.apps_domain == *domain && made.expires_at > engine.cx.clock.now_ms();
    let made = made.filter(good);
    Ok(made.map(|made| Certificate { chain: made.chain, key: made.key }))
}

/// 15 minutes, then twice as long each time, up to a day.
fn pause(failed: u32) -> i64 {
    ((15 * MINUTE) << (failed - 1).min(7)).min(24 * HOUR)
}

/// The DNS accounts that may change the apps domain. It is a setting of the whole install, so only
/// the first team decides about it.
async fn accounts(cx: &Cx) -> Result<Vec<rows::Model>> {
    let db = cx.db.read();
    let all = rows::Entity::find()
        .filter(rows::Column::Kind.eq(ConnectionKind::Dns))
        .order_by_asc(rows::Column::Id)
        .all(db)
        .await?;
    if all.is_empty() {
        return Ok(all);
    }
    let team = instance_team(db).await?;
    Ok(all.into_iter().filter(|row| row.team_id == team).collect())
}

fn fingerprint(accounts: &[rows::Model], domain: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(domain);
    for row in accounts {
        hash.update([0]);
        hash.update(&row.id);
        hash.update(row.settings_sealed.as_str());
    }
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn renew(
    engine: &Engine,
    domain: &str,
    accounts: &[rows::Model],
    state: &Wildcard,
    kept: &mut Kept,
) -> Result<Made> {
    let cx = &engine.cx;
    clean_up(cx, accounts, state, kept).await?;
    let (row, provider, zone) = holder(cx, accounts, domain).await?;
    let account = account(cx, &engine.outside.acme, state, kept).await?;
    let names = [Identifier::Dns(format!("*.{domain}"))];
    let mut order = account.new_order(&NewOrder::new(&names)).await.map_err(refused)?;

    let result = async {
        prove(engine, domain, (&row.id, &*provider, &zone), &mut order, state, kept).await?;
        finish(&mut order, domain).await
    }
    .await;
    // A record that stays is no reason to throw a good certificate away. The next look removes it.
    if let Err(error) = clean_up(cx, accounts, state, kept).await {
        tracing::warn!("the DNS record for the certificate is still there: {error}");
    }
    let (chain, key) = result?;
    let (starts, expires_at) = lifetime(&chain)?;
    // The usual advice: when a third of the time is left.
    let renew_at = expires_at - (expires_at - starts) / 3;
    Ok(Made { apps_domain: domain.to_owned(), chain, key, renew_at, expires_at })
}

/// Shows Let's Encrypt that the domain is ours.
async fn prove(
    engine: &Engine,
    domain: &str,
    (connection_id, provider, zone): (&str, &dyn DnsProvider, &Zone),
    order: &mut Order,
    state: &Wildcard,
    kept: &mut Kept,
) -> Result<()> {
    let mut challenges = order.authorizations();
    while let Some(one) = challenges.next().await {
        let mut one = one.map_err(refused)?;
        // It remembers for some days that the domain is ours.
        if one.status == AuthorizationStatus::Valid {
            continue;
        }
        let mut challenge = one
            .challenge(ChallengeType::Dns01)
            .ok_or_else(|| Error::conflict("Let's Encrypt offers no check through the DNS."))?;
        let record = Challenge {
            connection_id: connection_id.to_owned(),
            zone_id: zone.id.clone(),
            zone: zone.name.clone(),
            name: format!("_acme-challenge.{domain}"),
            value: challenge.key_authorization().dns_value(),
        };
        kept.challenge = Some(record.clone());
        save(&engine.cx, state, kept).await?;
        provider.put(zone, &record.record()).await?;
        wait_for(&engine.outside.dns, &record, engine.outside.acme.wait).await;
        challenge.set_ready().await.map_err(|error| unproven(domain, error))?;
    }
    Ok(())
}

/// The account with the closest zone above the apps domain.
async fn holder(
    cx: &Cx,
    accounts: &[rows::Model],
    domain: &str,
) -> Result<(rows::Model, Box<dyn DnsProvider>, Zone)> {
    let mut best: Option<(rows::Model, Box<dyn DnsProvider>, Zone)> = None;
    let mut wrong = Vec::new();
    for row in accounts {
        let provider = match connections::open::<dyn DnsProvider>(cx, row).await {
            Ok(provider) => provider,
            Err(error) => {
                wrong.push(format!("{}: {}", row.name, error.public_message()));
                continue;
            }
        };
        let zones = match provider.zones().await {
            Ok(zones) => zones,
            Err(error) => {
                wrong.push(format!("{}: {}", row.name, error.public_message()));
                continue;
            }
        };
        let holds = |zone: &Zone| {
            domain == zone.name
                || domain.strip_suffix(&zone.name).is_some_and(|rest| rest.ends_with('.'))
        };
        match zones.into_iter().filter(holds).max_by_key(|zone| zone.name.len()) {
            Some(zone) => {
                if best.as_ref().is_none_or(|(_, _, old)| old.name.len() < zone.name.len()) {
                    best = Some((row.clone(), provider, zone));
                }
            }
            None => wrong.push(format!("{} does not hold this domain.", row.name)),
        }
    }
    best.ok_or_else(|| {
        let text = format!(
            "A certificate for all addresses below {domain} needs the DNS account that holds this \
             domain. {}",
            if wrong.is_empty() { "None is connected.".to_owned() } else { wrong.join(" ") }
        );
        Error::conflict(text)
    })
}

/// Opens the account at Let's Encrypt, or makes one.
async fn account(cx: &Cx, acme: &Acme, state: &Wildcard, kept: &mut Kept) -> Result<Account> {
    let mut client = reqwest::Client::builder().timeout(Duration::from_secs(30));
    if let Some(root) = &acme.root {
        let root = reqwest::Certificate::from_pem(&std::fs::read(root).internal()?).internal()?;
        client = client.tls_certs_only([root]);
    }
    let builder = Account::builder_with_http(Box::new(Client(client.build().internal()?)));
    if let Some(account) = kept.account.clone().filter(|_| kept.directory == acme.directory) {
        let credentials: AccountCredentials = serde_json::from_value(account).internal()?;
        return builder.from_credentials(credentials).await.map_err(refused);
    }
    let new =
        NewAccount { contact: &[], terms_of_service_agreed: true, only_return_existing: false };
    let (account, credentials) =
        builder.create(&new, acme.directory.clone(), None).await.map_err(refused)?;
    kept.account = Some(serde_json::to_value(&credentials).internal()?);
    kept.directory.clone_from(&acme.directory);
    save(cx, state, kept).await?;
    Ok(account)
}

/// The library's own client cannot be used: it wants to be the only one that sets up encryption.
struct Client(reqwest::Client);

impl HttpClient for Client {
    fn request(
        &self,
        request: hyper::Request<BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, instant_acme::Error>> + Send>> {
        let client = self.0.clone();
        Box::pin(async move {
            let (parts, body) = request.into_parts();
            let Ok(body) = body.collect().await;
            let request = hyper::Request::from_parts(parts, body.to_bytes());
            let other = |error: reqwest::Error| instant_acme::Error::Other(Box::new(error));
            let answer = client.execute(request.try_into().map_err(other)?).await.map_err(other)?;
            let mut new = hyper::Response::new(());
            *new.status_mut() = answer.status();
            *new.headers_mut() = answer.headers().clone();
            let body = answer.bytes().await.map_err(other)?;
            Ok(new.map(|()| Full::new(body)).into())
        })
    }
}

/// Goes on after a while even if the record does not show up. Let's Encrypt may see more than this
/// server, and otherwise it says what is wrong.
async fn wait_for(dns: &Dns, record: &Challenge, wait: Duration) {
    let end = Instant::now() + wait;
    while !dns.says_everywhere(&record.name, &record.value).await && Instant::now() < end {
        sleep(Duration::from_secs(5).min(wait / 4)).await;
    }
}

async fn finish(order: &mut Order, domain: &str) -> Result<(String, Secret)> {
    let status = order.poll_ready(&PATIENCE).await.map_err(|error| unproven(domain, error))?;
    if status != OrderStatus::Ready {
        let why = why_not(order).await;
        return Err(not_found(domain, why.as_deref().unwrap_or("It gave no reason.")));
    }
    let key = Secret::from(order.finalize().await.map_err(refused)?);
    let chain = order.poll_certificate(&PATIENCE).await.map_err(refused)?;
    Ok((chain, key))
}

async fn why_not(order: &mut Order) -> Option<String> {
    let mut all = order.authorizations();
    while let Some(Ok(one)) = all.next().await {
        let error = one.challenges.iter().find_map(|challenge| challenge.error.as_ref());
        if let Some(why) = error.and_then(|error| error.detail.clone()) {
            return Some(why);
        }
    }
    None
}

fn unproven(domain: &str, error: instant_acme::Error) -> Error {
    match error {
        instant_acme::Error::Api(problem) => not_found(domain, &problem.to_string()),
        error => refused(error),
    }
}

fn not_found(domain: &str, why: &str) -> Error {
    Error::conflict(format!(
        "Let's Encrypt could not check the DNS record _acme-challenge.{domain} that Podnest \
         added. It says: {why}"
    ))
}

fn refused(error: instant_acme::Error) -> Error {
    match error {
        instant_acme::Error::Api(problem) => {
            Error::conflict(format!("Let's Encrypt refused the certificate: {problem}"))
        }
        instant_acme::Error::Timeout(_) => {
            Error::conflict("Let's Encrypt did not finish in time. Podnest tries again later.")
        }
        error @ (instant_acme::Error::Http(_) | instant_acme::Error::Other(_)) => {
            tracing::warn!("asking for a certificate: {:#}", anyhow!(error));
            Error::conflict("Let's Encrypt cannot be reached. Podnest tries again later.")
        }
        error => Error::Internal(anyhow!(error).context("asking for a certificate")),
    }
}

/// From when until when the certificate is good, in milliseconds.
fn lifetime(chain: &str) -> Result<(i64, i64)> {
    let (_, pem) = parse_x509_pem(chain.as_bytes()).context("the new certificate").internal()?;
    let certificate = pem.parse_x509().context("the new certificate").internal()?;
    let validity = certificate.validity();
    Ok((validity.not_before.timestamp() * 1000, validity.not_after.timestamp() * 1000))
}

impl Challenge {
    fn record(&self) -> Record {
        Record {
            name: self.name.clone(),
            kind: RecordKind::Txt,
            value: self.value.clone(),
            ttl_seconds: Some(60),
        }
    }
}

/// Removes the DNS record of the last try.
async fn clean_up(
    cx: &Cx,
    accounts: &[rows::Model],
    state: &Wildcard,
    kept: &mut Kept,
) -> Result<()> {
    let Some(old) = &kept.challenge else { return Ok(()) };
    // Without the account nobody can remove it. It does no harm.
    if let Some(row) = accounts.iter().find(|row| row.id == old.connection_id) {
        let provider = connections::open::<dyn DnsProvider>(cx, row).await?;
        let zone = Zone { id: old.zone_id.clone(), name: old.zone.clone() };
        provider.remove(&zone, &old.record()).await?;
    }
    kept.challenge = None;
    save(cx, state, kept).await
}

fn place() -> String {
    format!("settings.value_sealed:{WILDCARD}")
}

async fn load(cx: &Cx) -> Result<Kept> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(WILDCARD))
        .one(cx.db.read())
        .await?;
    let Some(sealed) = row.and_then(|row| row.value_sealed) else { return Ok(Kept::default()) };
    serde_json::from_slice(&cx.secrets.open(sealed.as_str(), &place())?).internal()
}

async fn save(cx: &Cx, state: &Wildcard, kept: &Kept) -> Result<()> {
    let sealed = cx.secrets.seal(&serde_json::to_vec(kept).internal()?, &place())?;
    let tx = cx.db.begin_write().await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(WILDCARD.to_owned()),
        value: Set(Some(Json(json!(state)))),
        value_sealed: Set(Some(sealed.into())),
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key)
            .update_columns([settings::Column::Value, settings::Column::ValueSealed])
            .to_owned(),
    )
    .exec_without_returning(&*tx)
    .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_waits_longer_after_each_failure() {
        assert_eq!(pause(1), 15 * MINUTE);
        assert_eq!(pause(2), 30 * MINUTE);
        assert_eq!(pause(50), 24 * HOUR);
    }
}
