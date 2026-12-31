//! The mode `admin`: commands for somebody who is signed in to the server itself. On the server,
//! `podnest-admin` passes them on, such as `podnest-admin reset-password`.

mod copy_database;
mod recover;

use clap::Subcommand;
use podnest_actions::{
    Action, Actor, Cx, LOCAL_SERVER, Outcome, areas::tunnel::SwitchTunnelOff, run,
};
use podnest_core::{Config, Error, Result};
use podnest_db::{Db, entities::domains, sea_orm::EntityTrait};
use podnest_engine::backups;

#[derive(Subcommand)]
pub enum Command {
    /// Set a new password, and sign that person out everywhere.
    ResetPassword {
        /// Can be left out if there is only one account.
        email: Option<String>,
    },
    /// Switch off two-factor codes and remove passkeys, for somebody who lost their phone.
    ResetTwoFactor {
        /// Can be left out if there is only one account.
        email: Option<String>,
    },
    /// Change the email that somebody signs in with.
    ChangeEmail { old: String, new: String },
    /// Copy Podnest's own data from SQLite to the empty PostgreSQL in PODNEST_NEW_DATABASE_URL.
    /// Stop `web` and `engine` first, or what they write afterwards is missing in the copy.
    CopyDatabase,
    /// Switch the Cloudflare Tunnel off. While a lost one is on, the server lets no visitor in,
    /// so nobody could do it in the dashboard.
    TunnelOff,
    /// Fail if an app has a domain of its own that Podnest would take away from it with these ones.
    CheckDomains { dashboard: String, apps: String },
    /// Print what brings Podnest back on another server. It opens every backup: keep it secret,
    /// and not on this server.
    RecoveryFile,
    /// Fill this new, empty Podnest from its backups. Reads the recovery file from standard input.
    /// Stop `web` and `engine` first.
    RestoreServer,
}

pub async fn main(config: &Config, command: Command) -> Result<()> {
    // Before anything opens the database and the key, because it replaces both.
    if let Command::RestoreServer = command {
        let file = std::io::read_to_string(std::io::stdin())?;
        println!("{}", backups::restore_server(config, &file).await?);
        return Ok(());
    }
    let cx = crate::cx(config, Db::connect(&config.database_url).await?)?;
    match command {
        Command::ResetPassword { email } => recover::reset_password(&cx, email).await,
        Command::ResetTwoFactor { email } => recover::reset_two_factor(&cx, email).await,
        Command::ChangeEmail { old, new } => recover::change_email(&cx, &old, &new).await,
        Command::CopyDatabase => copy_database::run(config, &cx).await,
        Command::TunnelOff => tunnel_off(config, &cx).await,
        Command::CheckDomains { dashboard, apps } => check_domains(&cx, &dashboard, &apps).await,
        Command::RecoveryFile => {
            print!("{}", backups::recovery_file(config, &cx).await?);
            Ok(())
        }
        Command::RestoreServer => unreachable!("handled above"),
    }
}

async fn tunnel_off(config: &Config, cx: &Cx) -> Result<()> {
    change(cx, SwitchTunnelOff { server_id: LOCAL_SERVER.to_owned() }).await?;
    println!(
        "The tunnel is switched off. Usually within a minute, visitors can reach this server directly."
    );
    if let Some(domain) = &config.dashboard_domain {
        println!(
            "If {domain} still leads to Cloudflare's tunnel, change its DNS record, and those of \
             your apps, to the address of this server."
        );
    }
    Ok(())
}

async fn check_domains(cx: &Cx, dashboard: &str, apps: &str) -> Result<()> {
    let below = format!(".{apps}");
    let mut taken: Vec<_> = domains::Entity::find()
        .all(cx.db.read())
        .await?
        .into_iter()
        .map(|domain| domain.host.to_ascii_lowercase())
        .filter(|host| host == dashboard || host == apps || host.ends_with(&below))
        .collect();
    taken.sort();
    taken.dedup();
    if taken.is_empty() {
        return Ok(());
    }
    Err(Error::conflict(format!(
        "Apps already use {} as their own domain. Remove that in the dashboard first, or choose \
         other domains for Podnest.",
        taken.join(", ")
    )))
}

/// Makes a change in the name of whoever sits at the terminal.
async fn change<A: Action>(cx: &Cx, action: A) -> Result<A::Output> {
    match run(cx, &Actor::system("terminal"), action).await? {
        Outcome::Done { value, .. } => Ok(value),
        Outcome::Waiting { .. } => Err(Error::conflict("This change waits for approval.")),
    }
}
