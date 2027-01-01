//! The program `podnest`. It uses only Podnest's public API.

mod api;
mod config;
mod daily;
mod db;
mod dev;
mod doctor;
mod env_file;
mod events;
mod pack;
mod rewrite;
mod target;
mod tunnel;
mod ui;
mod up;

use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};

use crate::target::AppArg;

/// A change waits for a person's approval.
const WAITING: u8 = 3;

/// Deploy and manage apps on your Podnest server.
#[derive(Parser)]
#[command(name = "podnest", version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Json {
    /// Print JSON, for scripts
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Deploy this folder, without Git
    Up(up::Up),
    /// Run the app on this computer, with its settings and a private tunnel to its databases
    Dev(dev::Dev),
    /// Open a database on this computer through a private tunnel, for programs such as TablePlus
    Db(db::Db),
    /// Find problems with the server, and fix them
    Doctor(doctor::Doctor),
    /// Sign in to a server with an API key
    Login(daily::SignIn),
    /// Forget the key of a server
    Logout {
        /// Without it, the server you signed in to last
        address: Option<String>,
    },
    /// Choose the server to work with, if you are signed in to several
    Use { address: String },
    /// Choose which app this folder is
    Link {
        /// The app's name or ID
        service: String,
    },
    /// List apps, databases and services
    List {
        #[command(flatten)]
        json: Json,
    },
    /// Open the app in the browser
    Open(AppArg),
    /// Show what the app writes, as it comes
    Logs(AppArg),
    /// Show or change env vars
    Env {
        #[command(flatten)]
        app: AppArg,
        #[command(flatten)]
        json: Json,
        #[command(subcommand)]
        change: Option<daily::Env>,
    },
    /// List the last deploys
    Deploys {
        #[command(flatten)]
        app: AppArg,
        #[command(flatten)]
        json: Json,
    },
    /// Deploy again: the newest commit from Git, the image, or the files of the last podnest up
    Deploy {
        #[command(flatten)]
        app: AppArg,
        /// Another commit
        #[arg(long)]
        commit: Option<String>,
        /// Do not wait until it is live
        #[arg(long)]
        detach: bool,
    },
    /// Stop a deploy that is not over
    Cancel {
        #[command(flatten)]
        app: AppArg,
        number: i64,
    },
    /// Go back to an earlier deploy
    Rollback {
        #[command(flatten)]
        app: AppArg,
        /// The number that podnest deploys shows
        number: i64,
        /// Do not ask
        #[arg(long, short)]
        yes: bool,
    },
    /// Let new deploys go live again after a rollback
    Resume {
        #[command(flatten)]
        app: AppArg,
        /// Keep the current version until the next deploy
        #[arg(long)]
        wait: bool,
    },
    /// Restart the app without a deploy
    Restart(AppArg),
    /// Stop the app
    Stop(AppArg),
    /// Start the app again
    Start(AppArg),
    /// Take a change back
    Undo {
        /// The ID that was shown after the change
        id: String,
    },
    /// Let an AI app use Podnest. The app starts this command by itself
    ///
    /// Set PODNEST_API_KEY to a key that was made for an AI in the dashboard. Risky changes wait
    /// until a person approves them.
    Mcp {
        /// The address of your dashboard. Without it, PODNEST_URL
        address: Option<String>,
    },
    /// Call any route of the API
    Api {
        /// GET, POST, PATCH or DELETE
        method: String,
        /// Such as /projects
        path: String,
        /// JSON
        body: Option<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let code = match run(Cli::parse().command).await {
        Ok(code) => code,
        Err(error) => {
            ui::note(format!("{error:#}"));
            if error.downcast_ref::<api::Waiting>().is_some() { WAITING } else { 1 }
        }
    };
    ExitCode::from(code)
}

async fn run(command: Command) -> Result<u8> {
    match command {
        Command::Up(args) => up::up(args).await?,
        Command::Dev(args) => return dev::dev(args).await,
        Command::Db(args) => db::db(args).await?,
        Command::Doctor(args) => return doctor::doctor(args).await,
        Command::Login(args) => daily::login(args).await?,
        Command::Logout { address } => daily::logout(address)?,
        Command::Use { address } => daily::use_server(&address)?,
        Command::Link { service } => daily::link(&service).await?,
        Command::List { json } => daily::list(json.json).await?,
        Command::Open(app) => daily::open(&app).await?,
        Command::Logs(app) => daily::logs(&app).await?,
        Command::Env { app, json, change } => daily::env(&app, change, json.json).await?,
        Command::Deploys { app, json } => daily::deploys(&app, json.json).await?,
        Command::Deploy { app, commit, detach } => daily::deploy(&app, commit, detach).await?,
        Command::Cancel { app, number } => daily::cancel(&app, number).await?,
        Command::Rollback { app, number, yes } => daily::rollback(&app, number, yes).await?,
        Command::Resume { app, wait } => daily::resume(&app, wait).await?,
        Command::Restart(app) => daily::power(&app, "restart", "restarts").await?,
        Command::Stop(app) => daily::power(&app, "stop", "stops").await?,
        Command::Start(app) => daily::power(&app, "start", "starts").await?,
        Command::Undo { id } => daily::undo(&id).await?,
        Command::Mcp { address } => daily::mcp(address).await?,
        Command::Api { method, path, body } => daily::api(&method, &path, body.as_deref()).await?,
    }
    Ok(0)
}
