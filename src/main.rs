//! A standalone Rust linter that matches clippy's findings, on rust-analyzer's parser.

use std::process::ExitCode;

use clap::Parser;

#[derive(Parser)]
#[command(name = "nagz", version, about)]
struct Cli {}

fn main() -> ExitCode {
    let Cli {} = Cli::parse();
    ExitCode::SUCCESS
}
