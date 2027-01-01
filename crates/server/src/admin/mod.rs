//! The mode `admin`: commands for somebody who is signed in to the server itself. On the server,
//! `podnest-admin` passes them on, such as `podnest-admin reset-password`.

mod copy_database;
mod recover;

use clap::Subcommand;
use podnest_actions::{
    Action, Actor, Cx, LOCAL_SERVER, Outcome,
    areas::{
        dashboard_addresses::SetDashboardAddresses,
        system::{OwnDomains, SignEverybodyOut, remember_dashboard},
        tunnel::SwitchTunnelOff,
    },
    instance_team, run,
};
use podnest_core::{Config, Error, Result};
use podnest_db::Db;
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
    /// Let everybody open the dashboard again, if the list of allowed IP addresses locked you out.
    OpenDashboard,
    /// Fail if an app has a domain of its own that Podnest would take away from it with these ones,
    /// or if an app could get a name that the dashboard had.
    CheckDomains {
        /// They were in use before, and going back to them must work. `engine` gives no app the
        /// dashboard's names anyway.
        #[arg(long)]
        back: bool,
        dashboard: String,
        apps: String,
    },
    /// Never give an app this earlier name of the dashboard.
    RememberAddress { host: String },
    /// End all sessions, after the dashboard moved to another address.
    SignEverybodyOut,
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
        Command::OpenDashboard => {
            change(&cx, SetDashboardAddresses { allow: Vec::new(), from: None }).await?;
            println!("Everybody can open the dashboard again, usually within a few seconds.");
            Ok(())
        }
        Command::CheckDomains { back, dashboard, apps } => {
            let names = OwnDomains { dashboard, apps };
            if back {
                names.check_apps(cx.db.read()).await
            } else {
                names.check_free(cx.db.read()).await
            }
        }
        Command::RememberAddress { host } => remember_dashboard(&cx.db, &host).await,
        Command::SignEverybodyOut => match instance_team(cx.db.read()).await {
            // Nobody has an account yet.
            Err(Error::Conflict { .. }) => Ok(()),
            _ => change(&cx, SignEverybodyOut {}).await,
        },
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

/// Makes a change in the name of whoever sits at the terminal.
async fn change<A: Action>(cx: &Cx, action: A) -> Result<A::Output> {
    match run(cx, &Actor::system("terminal"), action).await? {
        Outcome::Done { value, .. } => Ok(value),
        Outcome::Waiting { .. } => Err(Error::conflict("This change waits for approval.")),
    }
}
