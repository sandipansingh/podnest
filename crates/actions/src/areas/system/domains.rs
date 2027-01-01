//! The names of Podnest itself: the one of the dashboard, and the one above the free addresses of
//! apps.

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    Db, WriteTx,
    entities::{
        connections, domains, jobs, members, passkeys, sessions, settings, sso_connections, users,
    },
    kinds::{JobKind, JobState},
    queue::{self, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter,
        sea_query::OnConflict,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Change, Cx, LOCAL_SERVER, ROLE_OWNER, Ref, Risk, Target, Undo,
    areas::{domains::read_host, outside_sites},
    instance_team, register_action,
};

/// Both names of Podnest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnDomains {
    pub dashboard: String,
    /// Every app gets an address below it.
    pub apps: String,
}

impl OwnDomains {
    /// Reads them as people type them, and refuses a pair that would not be safe. `podnest-admin
    /// change-domain` has the same rules.
    pub fn read(dashboard: &str, apps: &str) -> Result<Self> {
        let read = |field: &str, text: &str| {
            let text = text.trim();
            let text = text.strip_prefix("https://").unwrap_or(text).trim_end_matches('/');
            let host = read_host(field, text)?;
            let ending = host.rsplit('.').next().unwrap_or_default();
            if host.len() > 200 || !ending.starts_with(|c: char| c.is_ascii_alphabetic()) {
                let message = "This is not a domain. Write it like deploy.example.com.";
                return Err(Error::invalid(field, message));
            }
            Ok(host)
        };
        let dashboard = read("dashboard_domain", dashboard)?;
        let apps = read("apps_domain", apps.trim().trim_start_matches("*."))?;
        // An app next to the dashboard could take its address, or read its sign-in cookies.
        if dashboard == apps || dashboard.ends_with(&format!(".{apps}")) {
            let message = "The dashboard cannot be this domain or a name under it. Use something \
                           like deploy.example.com and apps.example.com.";
            return Err(Error::invalid("apps_domain", message));
        }
        Ok(Self { dashboard, apps })
    }

    /// Fails if these would take something away from an app, or give an app a name that the
    /// dashboard had.
    pub async fn check_free(&self, db: &impl ConnectionTrait) -> Result<()> {
        let below = format!(".{}", self.apps);
        for host in dashboard_names(db).await? {
            if host == self.apps || host.ends_with(&below) {
                return Err(Error::invalid(
                    "apps_domain",
                    format!(
                        "The dashboard is or was at {host}, so that name must never go to an app. \
                         Choose an apps domain that is not {host} or above it."
                    ),
                ));
            }
        }
        self.check_apps(db).await
    }

    /// Fails if an app has a domain of its own that Podnest would take away from it.
    pub async fn check_apps(&self, db: &impl ConnectionTrait) -> Result<()> {
        let below = format!(".{}", self.apps);
        let mut taken: Vec<_> = domains::Entity::find()
            .all(db)
            .await?
            .into_iter()
            .map(|domain| domain.host.to_ascii_lowercase())
            .chain(outside_sites::all(db).await?.into_iter().map(|(_, site)| site.host))
            .filter(|host| *host == self.dashboard || *host == self.apps || host.ends_with(&below))
            .collect();
        taken.sort();
        taken.dedup();
        if taken.is_empty() {
            return Ok(());
        }
        Err(Error::conflict(format!(
            "Apps already use {} as their own domain. Remove that in the dashboard first, or \
             choose other domains for Podnest.",
            taken.join(", ")
        )))
    }
}

const NAME: &str = "system.dashboard_name:";

/// Every name that the dashboard has or had. Their DNS records may still lead here, and browsers and
/// programs still send what signs them in to the old ones. So no app may ever get one.
pub async fn dashboard_names(db: &impl ConnectionTrait) -> Result<Vec<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(NAME));
    let rows = rows.all(db).await?;
    Ok(rows.iter().filter_map(|row| Some(row.key.strip_prefix(NAME)?.to_owned())).collect())
}

/// Adds a name to these. `web` does it with its own on each start, so that it does not matter who
/// changed it, and how.
pub async fn remember_dashboard(db: &Db, host: &str) -> Result<()> {
    let host = host.to_ascii_lowercase();
    if dashboard_names(db.read()).await?.contains(&host) {
        return Ok(());
    }
    let tx = db.begin_write().await?;
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(format!("{NAME}{host}")),
        ..Default::default()
    })
    .on_conflict(OnConflict::column(settings::Column::Key).do_nothing().to_owned())
    .exec_without_returning(&*tx)
    .await?;
    tx.commit().await
}

/// Ends every session. Only `podnest-admin` uses it, once the dashboard answers at another address:
/// browsers may still send the sessions of the old one there.
#[derive(Serialize, Deserialize)]
pub struct SignEverybodyOut {}

register_action!(SignEverybodyOut);

#[async_trait]
impl Action for SignEverybodyOut {
    const NAME: &'static str = "system.sign_everybody_out";
    const PERMISSION: &'static str = "system.recover";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        super::target(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let sessions = sessions::Entity::find().count(&**tx).await?;
        Ok(Change { after: json!({ "sessions_ended": sessions }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        sessions::Entity::delete_many().exec(&**tx).await?;
        Ok(((), Undo::Impossible { reason: "Everybody can sign in again.".to_owned() }))
    }
}

/// Moves the dashboard and the free addresses of apps to other domains. The server does it, and
/// changes nothing if the new ones do not work.
#[derive(Serialize, Deserialize)]
pub struct ChangeOwnDomains {
    pub to: OwnDomains,
    /// The ones in use now. They are not in the database.
    pub from: OwnDomains,
}

impl ChangeOwnDomains {
    /// What `payload.handler` of the job says.
    pub const HANDLER: &'static str = "system.change_domains";
}

register_action!(ChangeOwnDomains);

#[async_trait]
impl Action for ChangeOwnDomains {
    const NAME: &'static str = "system.change_domains";
    const PERMISSION: &'static str = "system.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        super::target(&**tx).await
    }

    /// Everybody signs in at this address, and all apps move with it. So a role with only
    /// `system.update` is not enough.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(vec![("*".to_owned(), self.target(tx).await?)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let to = OwnDomains::read(&self.to.dashboard, &self.to.apps)?;
        if to != self.to {
            return Err(Error::invalid("dashboard_domain", "Write the domains in small letters."));
        }
        if to == self.from {
            return Err(Error::conflict("Podnest already uses these domains."));
        }
        to.check_free(&**tx).await?;
        let going_on = jobs::Entity::find()
            .filter(jobs::Column::GroupKey.eq(Self::HANDLER))
            .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
            .one(&**tx)
            .await?;
        if going_on.is_some() {
            return Err(Error::conflict("A change of the domains is already waiting to start."));
        }
        let warnings = if to.dashboard == self.from.dashboard {
            Vec::new()
        } else {
            self.what_stops(tx).await?
        };
        Ok(Change { before: json!(self.from), after: json!(self.to), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({ "handler": Self::HANDLER, "to": self.to, "from": self.from }),
            server_id: LOCAL_SERVER.to_owned(),
            group_key: Some(Self::HANDLER.to_owned()),
            run_at_ms: cx.clock.now_ms(),
        };
        let id = queue::enqueue(tx, job).await?;
        let reason = "Change the domains again in the settings, or run \"podnest-admin \
                      change-domain --back\" on the server.";
        Ok((Ref { id }, Undo::Impossible { reason: reason.to_owned() }))
    }
}

impl ChangeOwnDomains {
    /// What belongs to the old address of the dashboard and does not work at the new one.
    async fn what_stops(&self, tx: &WriteTx) -> Result<Vec<String>> {
        let db = &**tx;
        let owners = members::Entity::find()
            .filter(members::Column::TeamId.eq(instance_team(db).await?))
            .filter(members::Column::RoleId.eq(ROLE_OWNER))
            .filter(members::Column::ProjectId.is_null())
            .all(db)
            .await?;
        let with_password = users::Entity::find()
            .filter(users::Column::Id.is_in(owners.into_iter().map(|owner| owner.user_id)))
            .filter(users::Column::PasswordHash.is_not_null())
            .filter(users::Column::DisabledAt.is_null())
            .count(db)
            .await?;
        if with_password == 0 {
            return Err(Error::conflict(
                "No Owner of the first team has a password. Set one in your account first. \
                 Passkeys and sign-in with other accounts stop at the new address, so nobody \
                 could sign in there.",
            ));
        }

        let new = &self.to.dashboard;
        let mut stops = Vec::new();
        let keys = passkeys::Entity::find().count(db).await?;
        if keys > 0 {
            stops.push(format!(
                "Passkeys belong to the old address, and {keys} are in use. Sign in with your \
                 password at the new one and add new passkeys."
            ));
        }
        let mut sign_in: Vec<String> = settings::Entity::find()
            .filter(settings::Column::Key.starts_with("sign_in:"))
            .filter(settings::Column::ValueSealed.is_not_null())
            .all(db)
            .await?
            .into_iter()
            .filter_map(|row| Some(row.key.strip_prefix("sign_in:")?.to_owned()))
            .collect();
        let company = sso_connections::Entity::find().all(db).await?;
        sign_in.extend(company.into_iter().map(|login| login.name));
        sign_in.sort();
        if !sign_in.is_empty() {
            stops.push(format!(
                "Sign-in with {} works again after you change Podnest's address to \
                 https://{new} there.",
                sign_in.join(", ")
            ));
        }
        let github = connections::Entity::find()
            .filter(connections::Column::Provider.eq("github"))
            .count(db)
            .await?;
        if github > 0 {
            stops.push(format!(
                "GitHub still sends pushes to the old address. In the settings of your GitHub App, \
                 change the webhook URL to https://{new}/api/v1/hooks/github, and the addresses \
                 that start with https://{} as well.",
                self.from.dashboard
            ));
        }
        Ok(stops)
    }
}
