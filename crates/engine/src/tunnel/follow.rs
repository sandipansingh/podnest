//! Makes the tunnel what a person switched it to. Engine looks regularly, so an interrupted change
//! is finished and a broken tunnel is repaired.

use podnest_actions::{
    Cx,
    areas::tunnel::{Login, Problem, STATUS, Status, TunnelState, status, wanted},
};
use podnest_core::{Config, Error, OrInternal, Result, Secret, new_id};
use podnest_db::{
    entities::{domains, services, settings},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        QuerySelect, QueryTrait, sea_query::OnConflict,
    },
    values::{Json, Sealed},
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::{Cloudflare, NewTunnel, Tunnel};

/// What Podnest made at Cloudflare, sealed, so that it can be removed again.
const MADE: &str = "tunnel.made";

fn problem(host: Option<&str>, error: &Error) -> Problem {
    if let Error::Internal(cause) = error {
        tracing::error!("the tunnel: {cause:#}");
    }
    Problem { host: host.map(str::to_owned), message: error.public_message() }
}

#[derive(Clone, Serialize, Deserialize)]
struct Made {
    #[serde(with = "podnest_core::secret::for_sealing")]
    api_token: Secret,
    tunnel: NewTunnel,
    hosts: Vec<Host>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Host {
    name: String,
    has_certificate: bool,
}

pub struct Follower {
    tunnel: Tunnel,
    api: Option<String>,
    /// The name of the tunnel at Cloudflare, where a person may have several installs.
    name: String,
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
            name: format!("podnest {}", dashboard.as_deref().unwrap_or("without a domain")),
            fixed: dashboard.into_iter().chain(apps).collect(),
            one_at_a_time: Mutex::new(()),
        }
    }

    /// Talks to a stand-in for Cloudflare. Only for tests.
    #[doc(hidden)]
    pub fn with_api(self, address: &str) -> Self {
        Self { api: Some(address.to_owned()), ..self }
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
        let new = Status { state: self.tunnel.state().await?, problems };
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
        let mut made = match made {
            Some(made) if made.api_token.expose() == api_token.expose() => made,
            old => {
                let first = hosts.first().ok_or_else(|| {
                    Error::conflict("The tunnel needs a domain, and this install has none yet.")
                })?;
                let tunnel = cloudflare.create(&self.name, first, &self.tunnel.origin()).await?;
                let kept = match old {
                    Some(old) if old.tunnel.id == tunnel.id => old.hosts,
                    old => {
                        self.clean_up(cx, old).await?;
                        Vec::new()
                    }
                };
                let made = Made { api_token: api_token.clone(), tunnel, hosts: kept };
                save_made(cx, Some(&made)).await?;
                made
            }
        };
        self.tunnel.switch_on(&made.tunnel.token).await?;

        for host in &hosts {
            if made.hosts.iter().any(|known| known.name == *host) {
                continue;
            }
            match cloudflare.point(&made.tunnel, host).await {
                Ok(pointed) => {
                    let has_certificate = pointed.has_certificate;
                    made.hosts.push(Host { name: host.clone(), has_certificate });
                    save_made(cx, Some(&made)).await?;
                }
                Err(error) => problems.push(problem(Some(host), &error)),
            }
        }
        for gone in made.hosts.clone().iter().filter(|known| !hosts.contains(&known.name)) {
            match cloudflare.unpoint(&made.tunnel, &gone.name).await {
                Ok(()) => {
                    made.hosts.retain(|known| known.name != gone.name);
                    save_made(cx, Some(&made)).await?;
                }
                Err(error) => problems.push(problem(Some(&gone.name), &error)),
            }
        }
        for host in made.hosts.iter().filter(|host| !host.has_certificate) {
            problems.push(Problem {
                host: Some(host.name.clone()),
                message: "Cloudflare's free certificate covers only one level below your domain. \
                          Order an advanced certificate for this address at Cloudflare, or \
                          browsers show an error."
                    .into(),
            });
        }
        Ok(())
    }

    /// Removes what Podnest made at Cloudflare.
    async fn clean_up(&self, cx: &Cx, made: Option<Made>) -> Result<()> {
        let Some(made) = made else { return Ok(()) };
        let cloudflare = self.cloudflare(&made.api_token)?;
        let removed = async {
            for host in &made.hosts {
                cloudflare.unpoint(&made.tunnel, &host.name).await?;
            }
            cloudflare.remove(&made.tunnel).await
        };
        match removed.await {
            // The token does not work any more, and trying again would not change that.
            Err(Error::Invalid { message, .. }) => tracing::warn!(
                "the tunnel {} and its DNS records stay at Cloudflare: {message}",
                made.tunnel.id
            ),
            result => result?,
        }
        save_made(cx, None).await
    }

    fn cloudflare(&self, api_token: &Secret) -> Result<Cloudflare> {
        match &self.api {
            Some(address) => Cloudflare::at(address, api_token.clone()),
            None => Cloudflare::new(api_token.clone()),
        }
    }

    /// Every address that visitors use. The domain of the first one decides the account.
    async fn hosts(&self, cx: &Cx) -> Result<Vec<String>> {
        let active = services::Entity::find()
            .select_only()
            .column(services::Column::Id)
            .filter(services::Column::DeletedAt.is_null())
            .into_query();
        let own: Vec<String> = domains::Entity::find()
            .select_only()
            .column(domains::Column::Host)
            .filter(domains::Column::ServiceId.in_subquery(active))
            .distinct()
            .order_by_asc(domains::Column::Host)
            .into_tuple()
            .all(cx.db.read())
            .await?;
        // `*.apps.example.com` already leads there for all names one level below it.
        let covered = |host: &String| {
            let parent = host.split_once('.').map(|(_, parent)| format!("*.{parent}"));
            self.fixed.contains(host) || parent.is_some_and(|parent| self.fixed.contains(&parent))
        };
        let own = own.into_iter().filter(|host| !covered(host));
        Ok(self.fixed.iter().cloned().chain(own).collect())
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
