use std::{io::IsTerminal, process::ExitCode, sync::Arc};

use clap::{Parser, Subcommand};
use podnest_core::{Config, Result};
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
    Admin,
}

fn main() -> ExitCode {
    let name = match Args::parse().mode {
        Mode::Web => "web",
        Mode::Engine => return finish(engine()),
        Mode::Admin => "admin",
    };
    eprintln!("podnest-server {name}: not built yet");
    ExitCode::FAILURE
}

fn finish(result: Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("podnest-server: {error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn engine() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    let config = Config::from_env()?;
    let host = Arc::new(LocalHost::from_env(&config)?);
    // Task 12 of the foundation plan starts the jobs here. Until then they wait in the database.
    let look: start::Look = Arc::new(|_| Box::pin(async { Ok(()) }));
    start::run(&config, host, look, stop_signal()?).await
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
