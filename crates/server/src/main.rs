mod admin;
mod web;

use std::{io::IsTerminal, process::ExitCode, sync::Arc};

use clap::{Parser, Subcommand};
use podnest_core::{Config, Error, Result};
use podnest_engine::{host::LocalHost, start};
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;

/// The Podnest server.
#[derive(Parser)]
#[command(name = "podnest-server", version)]
struct Args {
    #[command(subcommand)]
    mode: Mode,
}

#[derive(Subcommand)]
enum Mode {
    /// Serve the dashboard and the API. Never has access to Docker.
    Web,
    /// Build, run and route apps with Docker.
    Engine,
    /// Look after this install from the server's command line.
    #[command(subcommand)]
    Admin(admin::Command),
    /// Print the API description. Used by `make api`.
    #[command(hide = true)]
    ApiDescription,
}

fn main() -> ExitCode {
    match Args::parse().mode {
        Mode::Web => finish(web()),
        Mode::Engine => finish(engine()),
        Mode::Admin(command) => match admin(command) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{}", said_at_the_terminal(&error));
                ExitCode::FAILURE
            }
        },
        Mode::ApiDescription => {
            print!("{}", podnest_api::description_text());
            ExitCode::SUCCESS
        }
    }
}

/// Whoever is at the server's terminal may see everything, and there is no log to look in.
fn said_at_the_terminal(error: &Error) -> String {
    match error {
        Error::Internal(cause) => format!("This did not work: {cause:#}"),
        other => other.public_message(),
    }
}

fn finish(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // This is the server's own log, so it says everything.
            eprintln!("podnest-server: {error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn web() -> Result<()> {
    start_log();
    web::run(&Config::from_env()?, stop_signal()?).await
}

#[tokio::main]
async fn admin(command: admin::Command) -> Result<()> {
    admin::main(&Config::from_env()?, command).await
}

#[tokio::main]
async fn engine() -> Result<()> {
    start_log();
    let config = Config::from_env()?;
    let host = Arc::new(LocalHost::from_env(&config)?);
    // Task 12 of the foundation plan starts the jobs here. Until then they wait in the database.
    let look: start::Look = Arc::new(|_| Box::pin(async { Ok(()) }));
    start::run(&config, host, look, stop_signal()?).await
}

fn start_log() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
}

/// Canceled when Docker, systemd or a person asks the program to stop.
fn stop_signal() -> Result<CancellationToken> {
    let (mut term, mut int) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
    let stop = CancellationToken::new();
    let token = stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        token.cancel();
    });
    Ok(stop)
}
