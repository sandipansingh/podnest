//! The Cloudflare Tunnel of this install, for servers that visitors cannot reach directly.
//!
//! The changes here only save what a person wants. `engine` carries it out, because it talks to
//! Cloudflare and Docker.

mod token;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, new_id};
use podnest_db::{
    WriteTx,
    entities::{servers, settings},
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

/// Whether it should be on, and how: `{"on": true, "through": "account"}`. It holds no secret.
pub async fn describe(db: &impl ConnectionTrait) -> Result<Value> {
    let row = row(db, SETTING).await?;
    Ok(shown(row.and_then(|row| row.value).as_ref()))
}

fn shown(value: Option<&Json>) -> Value {
    value.map_or_else(|| described(None), |value| value.0.clone())
}

fn described(login: Option<&Login>) -> Value {
    json!({ "on": login.is_some(), "through": login.map(Login::kind) })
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

async fn save(cx: &Cx, tx: &WriteTx, login: Option<&Login>) -> Result<()> {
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
        value: Set(Some(Json(described(login)))),
        value_sealed: Set(sealed),
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key)
            .update_columns([settings::Column::Value, settings::Column::ValueSealed])
            .to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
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
async fn undo_to_now(cx: &Cx, tx: &WriteTx, server_id: &str, new: Option<&Login>) -> Result<Undo> {
    let row = row(&**tx, SETTING).await?;
    let old = if is_on(row.as_ref()) { login(cx, row.as_ref())? } else { None };
    let (action, args) = match old {
        Some(login) => (SwitchTunnelOn::NAME, json!({ "server_id": server_id, "login": login })),
        None => (SwitchTunnelOff::NAME, json!({ "server_id": server_id })),
    };
    Ok(Undo::Run { action, args, expects: described(new) })
}

/// Switches the tunnel on, or changes what it uses.
#[derive(Serialize, Deserialize)]
pub struct SwitchTunnelOn {
    pub server_id: String,
    pub login: Login,
}

register_action!(SwitchTunnelOn);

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
        let after = described(Some(&self.login.checked()?));
        let warning = "Visitors then reach every site and this dashboard only through Cloudflare. \
                       Addresses that do not lead there stop working.";
        Ok(Change { before: describe(&**tx).await?, after, warnings: vec![warning.to_owned()] })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let login = self.login.checked()?;
        let undo = undo_to_now(cx, tx, &self.server_id, Some(&login)).await?;
        save(cx, tx, Some(&login)).await?;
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
        Ok(Change { before, after: described(None), warnings: vec![warning.to_owned()] })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let undo = undo_to_now(cx, tx, &self.server_id, None).await?;
        save(cx, tx, None).await?;
        Ok(((), undo))
    }
}
