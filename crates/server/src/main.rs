use std::process::ExitCode;

use clap::{Parser, Subcommand};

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
        Mode::Engine => "engine",
        Mode::Admin => "admin",
    };
    eprintln!("podnest-server {name}: not built yet");
    ExitCode::FAILURE
}
