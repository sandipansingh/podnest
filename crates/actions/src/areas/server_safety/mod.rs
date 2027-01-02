//! Keeping servers safe: firewall, SSH, Fail2ban, updates and scans of images.
//!
//! The changes here only order the work. `engine` does it on the server, and saves a `Report` that
//! says how the server really is. That report, not a wish in the database, is what people see.
//!
//! All of it gives control of a whole server, so it is only for the Owner of the first team, also
//! on a server that belongs to another team.

mod daily;
mod images;
mod report;
#[cfg(test)]
mod tests;

use std::net::IpAddr;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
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
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, Feature, LOCAL_SERVER, Risk, Target, Undo, instance_team, register_action,
};

pub use daily::{
    Daily, RESTART_WAITS, SetDailyLook, UPDATES_WAIT, all_daily, daily, forget_daily, order_daily,
    save_daily,
};
pub use images::{
    BLOCK_DEPLOYS, Hole, ImageReport, MOST_LISTED, ScanImages, ScannedApp, Severity,
    blocks_deploys, image_group, read_images, save_images,
};
pub use report::{
    CrowdSec, Firewall, Guard, NamedPort, OpenPort, Pending, PendingKind, Report, Ssh, Update,
    Updates, WorkingKey,
};

/// Seeing and changing how safe a server is.
pub const PERMISSION: &str = "servers.protect";
/// How long a change that could lock people out waits to be kept.
pub const KEEP_WITHIN_MINUTES: u32 = 10;
const MOST_PORTS: usize = 100;
/// Said before every look and change on the server Podnest runs on. `engine` has no rights there, only Docker.
const OWN_SERVER: &str = "This is the server Podnest runs on. Podnest starts a small container with \
                          full rights over it, only for this one task.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

/// Where the last report of a server is, in `settings`.
fn key(server_id: &str) -> String {
    format!("server_safety:{server_id}")
}

/// The `group_key` of the jobs. They run one after the other.
pub fn group(server_id: &str) -> String {
    format!("server_safety:{server_id}")
}

/// The last report, if anybody ever asked for one.
pub async fn read(db: &impl ConnectionTrait, server_id: &str) -> Result<Option<Report>> {
    read_value(db, key(server_id)).await
}

/// For `engine`, after it looked at the server.
pub async fn save(tx: &WriteTx, server_id: &str, report: &Report) -> Result<()> {
    save_value(tx, key(server_id), report).await
}

async fn read_value<T: DeserializeOwned>(
    db: &impl ConnectionTrait,
    key: String,
) -> Result<Option<T>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key)).one(db).await?;
    Ok(row.and_then(|row| row.value).and_then(|value| serde_json::from_value(value.0).ok()))
}

async fn save_value(tx: &WriteTx, key: String, value: &impl Serialize) -> Result<()> {
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(key),
        value: Set(Some(Json(serde_json::to_value(value).internal()?))),
        value_sealed: Set(None),
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

/// Always the first team's, because this is about the whole machine.
pub async fn target(db: &impl ConnectionTrait, server_id: &str) -> Result<Target> {
    let server = servers::Entity::find_by_id(server_id).one(db).await?;
    server.ok_or_else(|| Error::not_found("server"))?;
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "server",
        id: Some(server_id.to_owned()),
    })
}

/// What reaches the server Podnest runs on gives control of everything. So a role with only some
/// permissions is not enough there, also not one that an Owner made: it must have all of them.
pub fn more_on_own_server(server_id: &str, target: Target) -> Vec<(String, Target)> {
    if server_id == LOCAL_SERVER { vec![("*".to_owned(), target)] } else { Vec::new() }
}

/// The job that looks at a server at `run_at_ms`.
pub fn look_job(server_id: &str, refresh: bool, run_at_ms: i64) -> NewJob {
    job(server_id, json!({ "handler": LookAtServer::NAME, "refresh": refresh }), run_at_ms)
}

fn job(server_id: &str, payload: Value, run_at_ms: i64) -> NewJob {
    NewJob {
        kind: JobKind::Check,
        payload,
        server_id: server_id.to_owned(),
        group_key: Some(group(server_id)),
        run_at_ms,
    }
}

/// Makes a new report. It changes nothing on the server.
#[derive(Serialize, Deserialize)]
pub struct LookAtServer {
    pub server_id: String,
    /// Also asks which new versions of programs there are.
    pub refresh: bool,
}

register_action!(LookAtServer);

#[async_trait]
impl Action for LookAtServer {
    const NAME: &'static str = "server_safety.look";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Safe;
    type Output = ();

    /// On Podnest's own server even a look needs a container with full rights, so an AI never
    /// starts one alone.
    fn risk(&self) -> Risk {
        if self.server_id == LOCAL_SERVER { Risk::Risky } else { Self::RISK }
    }

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(more_on_own_server(&self.server_id, self.target(tx).await?))
    }

    /// Without any of these there is nothing to look for, unless a server is protected already. Its
    /// owner has to see that, and can only switch it off after a look.
    async fn needs_feature(&self, tx: &WriteTx) -> Result<Vec<Feature>> {
        let report = read(&**tx, &self.server_id).await?;
        Ok(if report.is_some_and(|report| report.is_protected()) {
            Vec::new()
        } else {
            vec![Feature::ServerProtection, Feature::CrowdSec, Feature::SystemUpdates]
        })
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        let own = self.server_id == LOCAL_SERVER;
        let warnings = own.then(|| OWN_SERVER.to_owned()).into_iter().collect();
        let after = json!({ "new_versions": self.refresh });
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        queue::enqueue(tx, look_job(&self.server_id, self.refresh, cx.clock.now_ms())).await?;
        let reason = "Looking changes nothing that could be taken back.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}

/// What can be changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "what", rename_all = "snake_case")]
#[schema(as = SafetyChange)]
pub enum Step {
    /// Closes every port except SSH, 80, 443 and the ones named here. It takes itself back unless
    /// it is kept.
    Firewall {
        on: bool,
        #[serde(default)]
        ports: Vec<NamedPort>,
    },
    /// Whether SSH takes passwords. Switching them off takes itself back unless it is kept.
    Passwords {
        on: bool,
    },
    /// Fail2ban blocks addresses that try many passwords.
    Guard {
        on: bool,
    },
    /// CrowdSec also finds attackers that are slow or try many names. It sends nothing out.
    CrowdSec {
        on: bool,
    },
    /// Lets an address in again that Fail2ban or CrowdSec blocked.
    Unblock {
        #[schema(value_type = String)]
        address: IpAddr,
    },
    /// Whether security updates install themselves.
    AutomaticUpdates {
        on: bool,
    },
    InstallUpdates {
        /// Also Docker, which restarts every app.
        #[serde(default)]
        docker: bool,
    },
    /// Keeps the change that would take itself back.
    Keep,
    TakeBack,
}

#[derive(Serialize, Deserialize)]
pub struct ChangeServerSafety {
    pub server_id: String,
    pub step: Step,
}

register_action!(ChangeServerSafety);

impl Step {
    /// What this needs in this version of Podnest. Taking a protection away, or changing one that is
    /// there, always works.
    pub fn needs_feature(&self, report: &Report) -> Vec<Feature> {
        match self {
            Self::Firewall { on: true, .. } if !report.firewall.on => {
                vec![Feature::ServerProtection]
            }
            Self::Passwords { on: false } => vec![Feature::ServerProtection],
            Self::Guard { on: true } if !report.guard.on => vec![Feature::ServerProtection],
            Self::CrowdSec { on: true } if !report.crowdsec.on => vec![Feature::CrowdSec],
            Self::AutomaticUpdates { on: true } if !report.updates.automatic => {
                vec![Feature::SystemUpdates]
            }
            Self::InstallUpdates { .. } => vec![Feature::SystemUpdates],
            Self::Firewall { .. }
            | Self::Passwords { .. }
            | Self::Guard { .. }
            | Self::CrowdSec { .. }
            | Self::AutomaticUpdates { .. }
            | Self::Unblock { .. }
            | Self::Keep
            | Self::TakeBack => Vec::new(),
        }
    }

    /// How the part that this changes is now.
    fn before(&self, report: &Report) -> Value {
        match self {
            Self::Firewall { .. } => firewall(report.firewall.on, &report.firewall.ports),
            Self::Passwords { .. } => json!({ "ssh_passwords": report.ssh.passwords }),
            Self::Guard { .. } => json!({ "fail2ban": report.guard.on }),
            Self::CrowdSec { .. } => json!({ "crowdsec": report.crowdsec.on }),
            Self::AutomaticUpdates { .. } => {
                json!({ "automatic_updates": report.updates.automatic })
            }
            Self::Keep | Self::TakeBack => {
                json!({ "waits": report.pending.as_ref().map(|p| p.kind) })
            }
            Self::Unblock { .. } | Self::InstallUpdates { .. } => Value::Null,
        }
    }

    fn after(&self) -> Value {
        match self {
            Self::Firewall { on, ports } => firewall(*on, ports),
            Self::Passwords { on } => json!({ "ssh_passwords": on }),
            Self::Guard { on } => json!({ "fail2ban": on }),
            Self::CrowdSec { on } => json!({ "crowdsec": on }),
            Self::AutomaticUpdates { on } => json!({ "automatic_updates": on }),
            Self::Unblock { address } => json!({ "unblocked": address }),
            Self::InstallUpdates { docker } => json!({ "updates": "installed", "docker": docker }),
            Self::Keep => json!({ "kept": true }),
            Self::TakeBack => json!({ "taken_back": true }),
        }
    }

    /// The step that leads back to `report`.
    fn back(&self, report: &Report) -> std::result::Result<Self, &'static str> {
        Ok(match self {
            Self::Firewall { .. } => {
                Self::Firewall { on: report.firewall.on, ports: report.firewall.ports.clone() }
            }
            Self::Passwords { .. } => Self::Passwords { on: report.ssh.passwords == Some(true) },
            Self::Guard { .. } => Self::Guard { on: report.guard.on },
            Self::CrowdSec { .. } => Self::CrowdSec { on: report.crowdsec.on },
            Self::AutomaticUpdates { .. } => {
                Self::AutomaticUpdates { on: report.updates.automatic }
            }
            Self::Unblock { .. } => {
                return Err("The address is blocked again if it attacks again.");
            }
            Self::InstallUpdates { .. } => return Err("Older versions cannot be brought back."),
            Self::Keep => return Err("To go back, change the firewall or SSH again."),
            Self::TakeBack => return Err("To have the change again, make it again."),
        })
    }

    /// Refuses what cannot work, and warns about the rest. The server itself checks again.
    fn check(&self, report: &Report) -> Result<Vec<String>> {
        let no = |message: &str| Err(Error::conflict(message));
        if !report.can_change {
            return no("This works only on servers with systemd, such as Ubuntu and Debian.");
        }
        let apt = matches!(
            self,
            Self::Guard { on: true }
                | Self::CrowdSec { on: true }
                | Self::AutomaticUpdates { .. }
                | Self::InstallUpdates { .. }
        );
        if apt && !report.can_update {
            return no("This works only on Ubuntu and Debian.");
        }
        // While updates run, the change that waits could not take itself back.
        if report.pending.is_some()
            && !matches!(self, Self::Keep | Self::TakeBack | Self::Unblock { .. })
        {
            return no("Another change still waits for you to keep it or take it back.");
        }
        let takes_itself_back = format!(
            "It takes itself back after {KEEP_WITHIN_MINUTES} minutes unless you keep it. When it is \
             done, sign in over SSH in a new terminal, to be sure that you can still get in. Then \
             keep it."
        );
        Ok(match self {
            Self::Firewall { on: true, ports } => {
                if let Some(other) = &report.firewall.other {
                    return Err(Error::conflict(format!(
                        "The firewall {other} already runs on this server. Two would get in each \
                         other's way, so change {other} instead, or switch it off first."
                    )));
                }
                check_ports(ports)?;
                let mut warnings = closing(report, ports);
                warnings.push(takes_itself_back);
                warnings
            }
            Self::Passwords { on: false } => {
                if report.ssh.passwords == Some(false) {
                    return no("SSH on this server already refuses passwords.");
                }
                if report.ssh.working_keys.is_empty() {
                    return no(
                        "No administrator has signed in to this server with an SSH key yet, so \
                         without passwords you could be locked out. Podnest's own key does not \
                         count. Sign in once with your key, look at the server again, and then \
                         try again.",
                    );
                }
                let keys = report.ssh.working_keys.iter();
                let keys: Vec<_> =
                    keys.map(|key| format!("{} with {}", key.user, key.fingerprint)).collect();
                vec![
                    format!("Only keys get in then. These worked: {}.", keys.join(", ")),
                    takes_itself_back,
                ]
            }
            Self::Passwords { on: true } if !report.ssh.managed => {
                return no("Podnest did not switch passwords off on this server.");
            }
            Self::Guard { on: true } => vec![
                "Podnest installs Fail2ban if it is missing. It uses some memory all the time. \
                 Whoever fails to sign in 5 times in 10 minutes is blocked for an hour, also you."
                    .to_owned(),
            ],
            Self::CrowdSec { .. } if report.crowdsec.other => {
                return no(
                    "CrowdSec, or a part of it, was already on this server, so Podnest leaves it \
                           alone.",
                );
            }
            Self::CrowdSec { on: false } if !report.crowdsec.on => {
                return no("Podnest did not switch CrowdSec on on this server.");
            }
            Self::CrowdSec { on: true } => vec![
                "Podnest installs CrowdSec, which uses about 70 MB of memory all the time. It \
                 watches the sign-ins over SSH. Whoever fails about 6 times in a short time, or 11 \
                 times slowly, is blocked for 4 hours, also you."
                    .to_owned(),
                "It works alone and sends nothing to its makers, so it does not get their list of \
                 known attackers. It does not block visitors of your apps. Fail2ban does a similar \
                 job with less memory, so one of the two is enough."
                    .to_owned(),
            ],
            Self::AutomaticUpdates { on: true } => vec![
                "Docker is left out, because a new version restarts every app. Install its updates \
                 here when it suits you."
                    .to_owned(),
            ],
            Self::InstallUpdates { docker } => {
                let mut warnings =
                    vec!["Some programs on the server start again. Apps go on.".to_owned()];
                if *docker {
                    warnings =
                        vec!["Docker starts again, so every app is offline for a moment.".into()];
                }
                warnings
            }
            Self::Keep | Self::TakeBack if report.pending.is_none() => {
                return no("No change waits to be kept or taken back.");
            }
            _ => Vec::new(),
        })
    }
}

fn firewall(on: bool, ports: &[NamedPort]) -> Value {
    let mut ports = if on { ports.to_vec() } else { Vec::new() };
    ports.sort();
    ports.dedup();
    json!({ "firewall": on, "ports": ports })
}

fn check_ports(ports: &[NamedPort]) -> Result<()> {
    if ports.len() > MOST_PORTS {
        return Err(Error::invalid("ports", format!("Name at most {MOST_PORTS} ports.")));
    }
    if ports.iter().any(|named| named.port == 0) {
        return Err(Error::invalid("ports", "A port is a number between 1 and 65535."));
    }
    Ok(())
}

/// What the firewall will close, and what it cannot.
fn closing(report: &Report, ports: &[NamedPort]) -> Vec<String> {
    let stays = |open: &&OpenPort| {
        open.protocol == Protocol::Tcp && (report.ssh.ports.contains(&open.port) || open.port == 80)
            || open.port == 443
            || ports.iter().any(|named| (named.protocol, named.port) == (open.protocol, open.port))
    };
    let list = |open: Vec<&OpenPort>| {
        let names = open.iter().map(|o| format!("{}/{} ({})", o.port, o.protocol.name(), o.by));
        names.collect::<Vec<_>>().join(", ")
    };
    let (docker, own): (Vec<_>, Vec<_>) = report.open.iter().partition(|open| open.docker);
    let closes: Vec<_> = own.into_iter().filter(|open| !stays(open)).collect();
    let past: Vec<_> = docker.into_iter().filter(|open| ![80, 443].contains(&open.port)).collect();
    let mut warnings = Vec::new();
    if !closes.is_empty() {
        warnings.push(format!("These can no longer be reached from outside: {}.", list(closes)));
    }
    if !past.is_empty() {
        warnings.push(format!(
            "These stay open, because Docker leads them past the firewall: {}. To close one, \
             change the container.",
            list(past)
        ));
    }
    warnings
}

#[async_trait]
impl Action for ChangeServerSafety {
    const NAME: &'static str = "server_safety.change";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(more_on_own_server(&self.server_id, self.target(tx).await?))
    }

    async fn needs_feature(&self, tx: &WriteTx) -> Result<Vec<Feature>> {
        let report = read(&**tx, &self.server_id).await?;
        Ok(self.step.needs_feature(&report.unwrap_or_default()))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let report = known(tx, &self.server_id).await?;
        let mut warnings = self.step.check(&report)?;
        if self.server_id == LOCAL_SERVER {
            warnings.push(OWN_SERVER.to_owned());
        }
        Ok(Change { before: self.step.before(&report), after: self.step.after(), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let report = known(tx, &self.server_id).await?;
        let payload = json!({ "handler": Self::NAME, "step": self.step });
        queue::enqueue(tx, job(&self.server_id, payload, cx.clock.now_ms())).await?;
        let undo = match self.step.back(&report) {
            Ok(step) => Undo::Run {
                action: Self::NAME,
                args: json!({ "server_id": self.server_id, "step": step }),
                expects: self.step.after(),
            },
            Err(reason) => Undo::Impossible { reason: reason.to_owned() },
        };
        Ok(((), undo))
    }
}

async fn known(tx: &WriteTx, server_id: &str) -> Result<Report> {
    let report = read(&**tx, server_id).await?;
    report.ok_or_else(|| Error::conflict("Look at the safety of this server first."))
}
