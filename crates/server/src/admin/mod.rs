//! The mode `admin`: commands for somebody who is signed in to the server itself. On the server,
//! `podnest-admin` passes them on, such as `podnest-admin reset-password`.

mod recover;

use std::sync::Arc;

use clap::Subcommand;
use podnest_actions::{Action, Actor, Cx, Outcome, Registry, run};
use podnest_core::{Config, Error, Result, SecretBox, SystemClock};
use podnest_db::Db;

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
}

pub async fn main(config: &Config, command: Command) -> Result<()> {
    let cx = Cx {
        db: Db::connect(&config.database_url).await?,
        secrets: Arc::new(SecretBox::load_or_create(&config.key_file())?),
        clock: Arc::new(SystemClock),
        registry: Arc::new(Registry::collect()),
    };
    match command {
        Command::ResetPassword { email } => recover::reset_password(&cx, email).await,
        Command::ResetTwoFactor { email } => recover::reset_two_factor(&cx, email).await,
        Command::ChangeEmail { old, new } => recover::change_email(&cx, &old, &new).await,
    }
}

/// Makes a change in the name of whoever sits at the terminal.
async fn change<A: Action>(cx: &Cx, action: A) -> Result<A::Output> {
    match run(cx, &Actor::system("terminal"), action).await? {
        Outcome::Done { value, .. } => Ok(value),
        Outcome::Waiting { .. } => Err(Error::conflict("This change waits for approval.")),
    }
}
