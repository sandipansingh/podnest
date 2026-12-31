//! The Cloudflare Tunnel of this install, for servers that visitors cannot reach directly.
//!
//! The changes here only save what a person wants. `engine` carries it out, because it talks to
//! Cloudflare and Docker.

#[cfg(test)]
mod tests;
mod token;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, settings},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, LOCAL_SERVER, Risk, Target, Undo, instance_team, register_action};

pub use token::find as find_token;

/// Its row in `settings`. The value says whether it is on, the sealed value holds the `Login`.
pub const SETTING: &str = "tunnel";

/// Its row in `settings` says whether visitors may come directly while the tunnel is away.
const OPEN_WHEN_AWAY: &str = "tunnel.open_when_away";

/// The row that `engine` writes the `Status` to, for `web`, which cannot ask Docker.
pub const STATUS: &str = "tunnel.status";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelState {
    #[default]
    Off,
    /// It runs, but Cloudflare has not accepted it, or cannot be reached.
    Connecting,
    Connected,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub state: TunnelState,
    pub problems: Vec<Problem>,
    /// Visitors come only through it. It starts with the first connection. While the tunnel is
    /// away it goes on, unless a person allowed direct visits or the token never connected. So a
    /// lost tunnel opens nothing, and a wrong new token locks nobody out.
    #[serde(default)]
    pub is_used: bool,
    /// Since when it is away after it was connected.
    #[serde(default)]
    pub lost_at: Option<i64>,
    /// The mark of the token that the rest is about, see `describe`.
    #[serde(default)]
    pub mark: Option<String>,
    /// This token has connected at least once.
    #[serde(default)]
    pub is_proven: bool,
    /// The team was told that the tunnel is away.
    #[serde(default)]
    pub is_told: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    /// Empty if it is about the whole tunnel.
    pub host: Option<String>,
    pub message: String,
}

/// What the last look found.
pub async fn status(db: &impl ConnectionTrait) -> Result<Status> {
    match row(db, STATUS).await?.and_then(|row| row.value) {
        Some(value) => serde_json::from_value(value.0).internal(),
        None => Ok(Status::default()),
    }
}

/// How to use a person's Cloudflare account.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Login {
    /// Podnest makes the tunnel and the DNS records by itself.
    Account {
        #[serde(with = "podnest_core::secret::for_sealing")]
        api_token: Secret,
    },
    /// The person made a tunnel at Cloudflare, and looks after its addresses there.
    Tunnel {
        #[serde(with = "podnest_core::secret::for_sealing")]
        token: Secret,
    },
}

impl Login {
    fn kind(&self) -> &'static str {
        match self {
            Self::Account { .. } => "account",
            Self::Tunnel { .. } => "tunnel",
        }
    }

    /// Without what surrounds the token in what a person pasted.
    fn checked(&self) -> Result<Self> {
        Ok(match self {
            Self::Account { api_token } => match api_token.expose().trim() {
                "" => return Err(Error::invalid("api_token", "This field is required.")),
                token => Self::Account { api_token: token.into() },
            },
            Self::Tunnel { token } => Self::Tunnel { token: find_token(token)? },
        })
    }
}

/// What the tunnel should use, or nothing if it should be off.
pub async fn wanted(cx: &Cx) -> Result<Option<Login>> {
    let row = row(cx.db.read(), SETTING).await?;
    if is_on(row.as_ref()) { login(cx, row.as_ref()) } else { Ok(None) }
}

/// Whether it should be on, and how: `{"on": true, "through": "account", "mark": "tun_…"}`. It
/// holds no secret. The mark is random, and tells two tokens apart.
pub async fn describe(db: &impl ConnectionTrait) -> Result<Value> {
    let row = row(db, SETTING).await?;
    Ok(shown(row.and_then(|row| row.value).as_ref()))
}

fn shown(value: Option<&Json>) -> Value {
    value.map_or_else(|| described(None, None), |value| value.0.clone())
}

fn described(login: Option<&Login>, mark: Option<&str>) -> Value {
    json!({ "on": login.is_some(), "through": login.map(Login::kind), "mark": mark })
}

async fn row(db: &impl ConnectionTrait, key: &str) -> Result<Option<settings::Model>> {
    Ok(settings::Entity::find().filter(settings::Column::Key.eq(key)).one(db).await?)
}

fn is_on(row: Option<&settings::Model>) -> bool {
    row.is_some_and(|row| shown(row.value.as_ref())["on"] == true)
}

fn login(cx: &Cx, row: Option<&settings::Model>) -> Result<Option<Login>> {
    let Some(sealed) = row.and_then(|row| row.value_sealed.as_ref()) else { return Ok(None) };
    let login = cx.secrets.open(sealed.as_str(), &place())?;
    serde_json::from_slice(&login).map(Some).internal()
}

fn place() -> String {
    format!("settings.value_sealed:{SETTING}")
}

async fn save(cx: &Cx, tx: &WriteTx, login: Option<&Login>, new: Value) -> Result<()> {
    let sealed = match login {
        Some(login) => {
            let login = serde_json::to_vec(login).internal()?;
            Some(cx.secrets.seal(&login, &place())?.into())
        }
        None => None,
    };
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(SETTING.to_owned()),
        value: Set(Some(Json(new))),
        value_sealed: Set(sealed),
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key)
            .update_columns([settings::Column::Value, settings::Column::ValueSealed])
            .to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    tell_engine(cx, tx).await
}

/// Without it, engine would see a change within a minute.
async fn tell_engine(cx: &Cx, tx: &WriteTx) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({ "handler": SETTING }),
        server_id: LOCAL_SERVER.to_owned(),
        group_key: Some(SETTING.to_owned()),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Whose server it is, for the permission check.
pub async fn target(db: &impl ConnectionTrait, server_id: &str) -> Result<Target> {
    let server = servers::Entity::find_by_id(server_id).one(db).await?;
    let server = server.ok_or_else(|| Error::not_found("server"))?;
    Ok(Target {
        team_id: match server.team_id {
            Some(team_id) => team_id,
            // It belongs to the whole install, so only the first team's Owner may change it.
            None => instance_team(db).await?,
        },
        project_id: None,
        environment_id: None,
        kind: "server",
        id: Some(server.id),
    })
}

/// Refuses a server that cannot have a tunnel.
pub fn check_server(server_id: &str) -> Result<()> {
    if server_id == LOCAL_SERVER {
        return Ok(());
    }
    Err(Error::conflict("For now, only the server that Podnest runs on can have a tunnel."))
}

/// How to get back to what is saved now. `new` is what the change leaves behind.
async fn undo_to_now(cx: &Cx, tx: &WriteTx, server_id: &str, new: Value) -> Result<Undo> {
    let row = row(&**tx, SETTING).await?;
    let old = if is_on(row.as_ref()) { login(cx, row.as_ref())? } else { None };
    let (action, args) = match old {
        Some(login) => {
            let mark = shown(row.and_then(|row| row.value).as_ref())["mark"].take();
            let args = json!({ "server_id": server_id, "login": login, "mark": mark });
            (SwitchTunnelOn::NAME, args)
        }
        None => (SwitchTunnelOff::NAME, json!({ "server_id": server_id })),
    };
    Ok(Undo::Run { action, args, expects: new })
}

/// Switches the tunnel on, or changes what it uses.
#[derive(Serialize, Deserialize)]
pub struct SwitchTunnelOn {
    pub server_id: String,
    pub login: Login,
    /// Only for undo: the mark that this token had before. So an older change can be undone after
    /// a newer one, but never puts its token over a newer one.
    #[serde(default)]
    mark: Option<String>,
}

register_action!(SwitchTunnelOn);

impl SwitchTunnelOn {
    pub fn new(server_id: impl Into<String>, login: Login) -> Self {
        Self { server_id: server_id.into(), login, mark: None }
    }
}

#[async_trait]
impl Action for SwitchTunnelOn {
    const NAME: &'static str = "tunnel.switch_on";
    const PERMISSION: &'static str = "servers.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_server(&self.server_id)?;
        let after = described(Some(&self.login.checked()?), self.mark.as_deref());
        let warning = "Visitors then reach every site and this dashboard only through Cloudflare. \
                       An address whose DNS record leads elsewhere stops working when the tunnel \
                       connects, until that record is removed. Podnest does not change it.";
        let until = "If this token does not connect within 2 minutes, visitors can reach the \
                     server directly until it does, so that a wrong token does not lock you out.";
        let warnings = vec![warning.to_owned(), until.to_owned()];
        Ok(Change { before: describe(&**tx).await?, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let login = self.login.checked()?;
        let mark = self.mark.clone().unwrap_or_else(|| new_id("tun"));
        let new = described(Some(&login), Some(&mark));
        let undo = undo_to_now(cx, tx, &self.server_id, new.clone()).await?;
        save(cx, tx, Some(&login), new).await?;
        Ok(((), undo))
    }
}

/// Switches the tunnel off. It uses no memory then.
#[derive(Serialize, Deserialize)]
pub struct SwitchTunnelOff {
    pub server_id: String,
}

register_action!(SwitchTunnelOff);

#[async_trait]
impl Action for SwitchTunnelOff {
    const NAME: &'static str = "tunnel.switch_off";
    const PERMISSION: &'static str = "servers.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_server(&self.server_id)?;
        let before = describe(&**tx).await?;
        if before["on"] != true {
            return Err(Error::conflict("The tunnel is already off."));
        }
        let warning = "Sites and this dashboard can no longer be reached through Cloudflare. If \
                       this server has no public address, they go offline.";
        Ok(Change { before, after: described(None, None), warnings: vec![warning.to_owned()] })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let new = described(None, None);
        let undo = undo_to_now(cx, tx, &self.server_id, new.clone()).await?;
        save(cx, tx, None, new).await?;
        Ok(((), undo))
    }
}

/// Whether visitors may come to the server directly while the tunnel is away.
pub async fn opens_when_away(db: &impl ConnectionTrait) -> Result<bool> {
    let value = row(db, OPEN_WHEN_AWAY).await?.and_then(|row| row.value);
    Ok(value.is_some_and(|value| value.0 == true))
}

/// Allows or forbids direct visits while the tunnel is away. Forbidden unless a person allows it,
/// because the tunnel may be there to hide or close the server.
#[derive(Serialize, Deserialize)]
pub struct OpenWhenAway {
    pub server_id: String,
    pub allowed: bool,
}

register_action!(OpenWhenAway);

impl OpenWhenAway {
    fn shown(allowed: bool) -> Value {
        json!({ "open_when_away": allowed })
    }
}

#[async_trait]
impl Action for OpenWhenAway {
    const NAME: &'static str = "tunnel.open_when_away";
    const PERMISSION: &'static str = "servers.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_server(&self.server_id)?;
        let warning = if self.allowed {
            "When the tunnel is away for 2 minutes, everybody who knows this server's address can \
             visit it directly. Do not allow it if the tunnel hides or closes the server."
        } else {
            "When the tunnel is away, nobody can reach the sites and this dashboard until it is \
             back."
        };
        Ok(Change {
            before: Self::shown(opens_when_away(&**tx).await?),
            after: Self::shown(self.allowed),
            warnings: vec![warning.to_owned()],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let old = opens_when_away(&**tx).await?;
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(OPEN_WHEN_AWAY.to_owned()),
            value: Set(Some(Json(self.allowed.into()))),
            value_sealed: Set(None),
        })
        .on_conflict(
            OnConflict::column(settings::Column::Key)
                .update_column(settings::Column::Value)
                .to_owned(),
        )
        .exec_without_returning(&**tx)
        .await?;
        tell_engine(cx, tx).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "server_id": self.server_id, "allowed": old }),
            expects: Self::shown(self.allowed),
        };
        Ok(((), undo))
    }
}
