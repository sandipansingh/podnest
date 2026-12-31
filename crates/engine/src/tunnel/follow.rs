//! Makes the tunnel what a person switched it to. Engine looks regularly, so an interrupted change
//! is finished and a broken tunnel is repaired.

use podnest_actions::{
    Cx,
    areas::tunnel::{Login, Problem, STATUS, Status, TunnelState, status, wanted},
    instance_team,
};
use podnest_core::{Config, Error, OrInternal, Result, Secret, new_id};
use podnest_db::{
    entities::{domains, environments, projects, services, settings},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, JoinType, QueryFilter,
        QueryOrder, QuerySelect, sea_query::OnConflict,
    },
    values::{Json, Sealed},
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::{Cloudflare, NewTunnel, Tunnel};
use crate::routes::Tls;

/// What Podnest made at Cloudflare, sealed, so that it can be removed again.
const MADE: &str = "tunnel.made";

/// How often everything at Cloudflare is compared again, in case somebody changed it there.
const CHECK_EVERY_MS: i64 = 60 * 60 * 1000;

/// After this time without a connection, Caddy serves visitors directly again. Nobody can come
/// through the tunnel then, and the owner may have to correct a wrong token in the dashboard.
const GIVE_UP_AFTER_MS: i64 = 2 * 60 * 1000;

/// Of the domains of other teams, only so many are looked up and shown. Other teams can add as many
/// as they want, and Cloudflare limits how often it may be asked.
const MOST_FOREIGN: usize = 20;

fn problem(host: Option<&str>, error: &Error) -> Problem {
    if let Error::Internal(cause) = error {
        tracing::error!("the tunnel: {cause:#}");
    }
    Problem { host: host.map(str::to_owned), message: error.public_message() }
}

/// Each thing is saved here before Cloudflare is asked to make it. So it can be removed even if
/// engine was stopped before it saw the answer.
#[derive(Clone, Serialize, Deserialize)]
struct Made {
    #[serde(with = "podnest_core::secret::for_sealing")]
    api_token: Secret,
    account_id: String,
    /// The tunnel's name at Cloudflare.
    name: String,
    tunnel: Option<NewTunnel>,
    hosts: Vec<Host>,
    checked_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Host {
    name: String,
    /// Empty until its DNS record is there.
    has_certificate: Option<bool>,
}

struct Hosts {
    /// These get a DNS record.
    ours: Vec<String>,
    /// Domains that other teams added. Anybody could write the name of somebody else's site there,
    /// so only the Owner decides about them.
    foreign: Vec<String>,
}

pub struct Follower {
    tunnel: Tunnel,
    api: Option<String>,
    /// The name of the tunnel at Cloudflare, where a person may have several installs. Without a
    /// dashboard domain, each tunnel gets a random name.
    name: Option<String>,
    /// The addresses that every install has.
    fixed: Vec<String>,
    one_at_a_time: Mutex<()>,
}

impl Follower {
    pub fn new(tunnel: Tunnel, config: &Config) -> Self {
        let dashboard = config.dashboard_domain.clone();
        let apps = config.apps_domain.as_ref().map(|domain| format!("*.{domain}"));
        Self {
            tunnel,
            api: None,
            name: dashboard.as_ref().map(|domain| format!("podnest {domain}")),
            fixed: dashboard.into_iter().chain(apps).collect(),
            one_at_a_time: Mutex::new(()),
        }
    }

    /// Talks to a stand-in for Cloudflare. Only for tests.
    #[doc(hidden)]
    pub fn with_api(self, address: &str) -> Self {
        Self { api: Some(address.to_owned()), ..self }
    }

    /// How Caddy has to serve while visitors come through the tunnel.
    pub fn tls(&self) -> Tls {
        self.tunnel.tls()
    }

    /// Compares what a person wants with what is there, and corrects it. What Cloudflare refuses
    /// is in the status, and is tried again at the next look.
    pub async fn look(&self, cx: &Cx) -> Result<Status> {
        let _alone = self.one_at_a_time.lock().await;
        let old = status(cx.db.read()).await?;
        let wanted = wanted(cx).await?;
        let made = load(cx).await?;
        if wanted.is_none() && made.is_none() && old == Status::default() {
            return Ok(old);
        }
        // Saved first, so that switching off is not forgotten if engine is stopped halfway.
        if wanted.is_some() && old == Status::default() {
            let started = Status { state: TunnelState::Connecting, ..Default::default() };
            save_status(cx, &started).await?;
        }
        let mut problems = Vec::new();
        let switched = match &wanted {
            Some(Login::Account { api_token }) => {
                self.with_account(cx, api_token, made, &mut problems).await
            }
            Some(Login::Tunnel { token }) => {
                let switched = self.tunnel.switch_on(token).await;
                self.clean_up(cx, made).await.and(switched)
            }
            // The tunnel goes first, so that it is off here whatever Cloudflare says.
            None => match self.tunnel.switch_off().await {
                Ok(()) => self.clean_up(cx, made).await,
                Err(error) => Err(error),
            },
        };
        if let Err(error) = switched {
            problems.insert(0, problem(None, &error));
        }
        let state = self.tunnel.state().await?;
        let now = cx.clock.now_ms();
        let (is_used, lost_at) = match state {
            TunnelState::Connected => (wanted.is_some(), None),
            _ if wanted.is_none() || !old.is_used => (false, None),
            _ => {
                let lost_at = old.lost_at.unwrap_or(now);
                let is_used = now - lost_at < GIVE_UP_AFTER_MS;
                (is_used, is_used.then_some(lost_at))
            }
        };
        let new = Status { state, problems, is_used, lost_at };
        // Not written again every minute if nothing has changed.
        if status(cx.db.read()).await? != new {
            save_status(cx, &new).await?;
        }
        Ok(new)
    }

    async fn with_account(
        &self,
        cx: &Cx,
        api_token: &Secret,
        made: Option<Made>,
        problems: &mut Vec<Problem>,
    ) -> Result<()> {
        let cloudflare = self.cloudflare(api_token)?;
        let hosts = self.hosts(cx).await?;
        let now = cx.clock.now_ms();
        let known = made.clone().filter(|made| made.api_token.expose() == api_token.expose());
        let known = known.and_then(|made| made.tunnel.clone().map(|tunnel| (made, tunnel)));
        let is_due = known.as_ref().is_none_or(|(made, _)| now - made.checked_at >= CHECK_EVERY_MS);
        let (mut made, tunnel) = match known {
            Some(known) if !is_due => known,
            known => {
                match (self.prepare(cx, &cloudflare, api_token, made, &hosts.ours).await, known) {
                    (Ok(prepared), _) => prepared,
                    // It worked before, so a short trouble at Cloudflare must not stop the rest.
                    (Err(error), Some(known)) => {
                        problems.push(problem(None, &error));
                        known
                    }
                    (Err(error), None) => return Err(error),
                }
            }
        };
        self.tunnel.switch_on(&tunnel.token).await?;

        let new = hosts.ours.iter().filter(|host| !made.hosts.iter().any(|old| old.name == **host));
        let new: Vec<_> =
            new.map(|host| Host { name: host.clone(), has_certificate: None }).collect();
        if !new.is_empty() {
            made.hosts.extend(new);
            save_made(cx, Some(&made)).await?;
        }
        let mut has_changed = is_due;
        for host in made.hosts.iter_mut().filter(|host| hosts.ours.contains(&host.name)) {
            if host.has_certificate.is_some() && !is_due {
                continue;
            }
            let before = host.has_certificate;
            host.has_certificate = match cloudflare.point(&tunnel, &host.name).await {
                Ok(pointed) => Some(pointed.has_certificate),
                Err(error) => {
                    problems.push(problem(Some(&host.name), &error));
                    None
                }
            };
            has_changed |= host.has_certificate != before;
        }
        let mut kept = Vec::new();
        for host in made.hosts {
            if !hosts.ours.contains(&host.name) {
                match cloudflare.unpoint(&tunnel, &host.name).await {
                    Ok(()) => {
                        has_changed = true;
                        continue;
                    }
                    Err(error) => problems.push(problem(Some(&host.name), &error)),
                }
            }
            kept.push(host);
        }
        made.hosts = kept;
        if has_changed {
            made.checked_at = if is_due { now } else { made.checked_at };
            save_made(cx, Some(&made)).await?;
        }

        for host in hosts.foreign.iter().take(MOST_FOREIGN) {
            if !cloudflare.leads_into(&tunnel, host).await.unwrap_or(false) {
                let message = format!(
                    "This domain belongs to an app of another team, so Podnest does not touch its \
                     DNS record. If you agree with it, add a proxied CNAME record at Cloudflare \
                     that leads to {}.",
                    tunnel.address()
                );
                problems.push(Problem { host: Some(host.clone()), message });
            }
        }
        for host in made.hosts.iter().filter(|host| host.has_certificate == Some(false)) {
            problems.push(Problem {
                host: Some(host.name.clone()),
                message: "Cloudflare's free certificate covers only one level below your domain. \
                          Order an advanced certificate for this address at Cloudflare, or \
                          browsers show an error. Podnest notices the new certificate within an \
                          hour if its token may read SSL and Certificates."
                    .into(),
            });
        }
        Ok(())
    }

    /// Makes the tunnel at Cloudflare, or repairs it.
    async fn prepare(
        &self,
        cx: &Cx,
        cloudflare: &Cloudflare,
        api_token: &Secret,
        old: Option<Made>,
        hosts: &[String],
    ) -> Result<(Made, NewTunnel)> {
        let account_id = match &old {
            // Not looked up again, or a new domain could move the tunnel to another account.
            Some(old) if old.api_token.expose() == api_token.expose() => old.account_id.clone(),
            _ => cloudflare.account_of(hosts).await?,
        };
        let mut made = match old {
            Some(old) if old.account_id == account_id => old,
            old => {
                self.clean_up(cx, old).await?;
                let name = self.name.clone();
                let made = Made {
                    api_token: api_token.clone(),
                    account_id,
                    name: name.unwrap_or_else(|| format!("podnest {}", new_id("tun"))),
                    tunnel: None,
                    hosts: Vec::new(),
                    checked_at: 0,
                };
                save_made(cx, Some(&made)).await?;
                made
            }
        };
        let origin = self.tunnel.origin();
        let tunnel = cloudflare.create(&made.name, &made.account_id, &origin).await?;
        // Somebody deleted the old tunnel at Cloudflare. Its records lead nowhere now.
        if let Some(gone) = made.tunnel.take().filter(|old| old.id != tunnel.id) {
            for host in &made.hosts {
                cloudflare.unpoint(&gone, &host.name).await?;
            }
        }
        made.api_token = api_token.clone();
        made.tunnel = Some(tunnel.clone());
        save_made(cx, Some(&made)).await?;
        Ok((made, tunnel))
    }

    /// Removes what Podnest made at Cloudflare.
    async fn clean_up(&self, cx: &Cx, made: Option<Made>) -> Result<()> {
        let Some(made) = made else { return Ok(()) };
        let cloudflare = self.cloudflare(&made.api_token)?;
        let mut refused = None;
        // If Cloudflare refuses the token, trying again later would not change that.
        let mut give_up = |result: Result<()>| match result {
            Err(Error::Invalid { message, .. }) => {
                refused = Some(message);
                Ok(())
            }
            result => result,
        };
        let tunnel = match made.tunnel {
            Some(tunnel) => Some(tunnel),
            None => match cloudflare.find(&made.name, &made.account_id).await {
                Ok(id) => id.map(|id| NewTunnel {
                    account_id: made.account_id,
                    id,
                    token: String::new().into(),
                }),
                Err(error) => {
                    give_up(Err(error))?;
                    None
                }
            },
        };
        if let Some(tunnel) = tunnel {
            for host in &made.hosts {
                give_up(cloudflare.unpoint(&tunnel, &host.name).await)?;
            }
            give_up(cloudflare.remove(&tunnel).await)?;
        }
        if let Some(message) = refused {
            tracing::warn!("some of {} stays at Cloudflare: {message}", made.name);
        }
        save_made(cx, None).await
    }

    fn cloudflare(&self, api_token: &Secret) -> Result<Cloudflare> {
        match &self.api {
            Some(address) => Cloudflare::at(address, api_token.clone()),
            None => Cloudflare::new(api_token.clone()),
        }
    }

    /// Every address that visitors use.
    async fn hosts(&self, cx: &Cx) -> Result<Hosts> {
        let db = cx.db.read();
        let service = domains::Entity::belongs_to(services::Entity)
            .from(domains::Column::ServiceId)
            .to(services::Column::Id)
            .into();
        let environment = services::Entity::belongs_to(environments::Entity)
            .from(services::Column::EnvironmentId)
            .to(environments::Column::Id)
            .into();
        let project = environments::Entity::belongs_to(projects::Entity)
            .from(environments::Column::ProjectId)
            .to(projects::Column::Id)
            .into();
        let rows: Vec<(String, String)> = domains::Entity::find()
            .select_only()
            .column(domains::Column::Host)
            .column(projects::Column::TeamId)
            .join(JoinType::InnerJoin, service)
            .join(JoinType::InnerJoin, environment)
            .join(JoinType::InnerJoin, project)
            .filter(services::Column::DeletedAt.is_null())
            .distinct()
            .order_by_asc(domains::Column::Host)
            .into_tuple()
            .all(db)
            .await?;
        // `*.apps.example.com` already leads there for all names one level below it.
        let covered = |host: &String| {
            let parent = host.split_once('.').map(|(_, parent)| format!("*.{parent}"));
            self.fixed.contains(host) || parent.is_some_and(|parent| self.fixed.contains(&parent))
        };
        let mut hosts = Hosts { ours: self.fixed.clone(), foreign: Vec::new() };
        if rows.is_empty() {
            return Ok(hosts);
        }
        let owner = instance_team(db).await?;
        let (ours, foreign): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .filter(|(host, _)| !covered(host))
            .partition(|(_, team)| *team == owner);
        hosts.ours.extend(ours.into_iter().map(|(host, _)| host));
        hosts.foreign.extend(foreign.into_iter().map(|(host, _)| host));
        hosts.foreign.retain(|host| !hosts.ours.contains(host));
        Ok(hosts)
    }
}

async fn row(db: &impl ConnectionTrait, key: &str) -> Result<Option<settings::Model>> {
    Ok(settings::Entity::find().filter(settings::Column::Key.eq(key)).one(db).await?)
}

async fn save(cx: &Cx, key: &str, value: Option<Json>, sealed: Option<Sealed>) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key.to_owned()),
        value: Set(value),
        value_sealed: Set(sealed),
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

async fn save_status(cx: &Cx, status: &Status) -> Result<()> {
    save(cx, STATUS, Some(Json(serde_json::to_value(status).internal()?)), None).await
}

fn place() -> String {
    format!("settings.value_sealed:{MADE}")
}

async fn load(cx: &Cx) -> Result<Option<Made>> {
    let row = row(cx.db.read(), MADE).await?;
    let Some(sealed) = row.and_then(|row| row.value_sealed) else { return Ok(None) };
    serde_json::from_slice(&cx.secrets.open(sealed.as_str(), &place())?).map(Some).internal()
}

async fn save_made(cx: &Cx, made: Option<&Made>) -> Result<()> {
    let sealed = match made {
        Some(made) => {
            let made = serde_json::to_vec(made).internal()?;
            Some(cx.secrets.seal(&made, &place())?.into())
        }
        None => None,
    };
    save(cx, MADE, None, sealed).await
}
