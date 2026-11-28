use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use lspmux::config::Config;

#[derive(Parser)]
#[command(name = "lspmux", version, about = "stdio LSP multiplexer")]
struct Cli {
    /// Increase log verbosity on stderr (`-v` = debug).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
    /// TOML config. Overrides the user config file. Workspace `lspmux.toml` still overlays.
    #[arg(long, env = "LSPMUX_CONFIG", global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Speak LSP on stdio (default if no subcommand).
    Serve,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let filter = std::env::var("LSPMUX_LOG").unwrap_or_else(|_| {
        match cli.verbose {
            0 => "lspmux=info",
            1 => "lspmux=debug",
            _ => "lspmux=trace",
        }
        .into()
    });
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .init();

    let _ = cli.cmd;
    let config = Config::load(cli.config.as_deref(), None)?;
    lspmux::serve::run(config).await
}
