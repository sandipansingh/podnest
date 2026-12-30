use clap::Parser;

/// Deploy and manage apps on your Podnest server.
#[derive(Parser)]
#[command(name = "podnest", version, arg_required_else_help = true)]
struct Args {}

fn main() {
    Args::parse();
}
