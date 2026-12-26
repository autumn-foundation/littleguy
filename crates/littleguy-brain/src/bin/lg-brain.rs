//! `lg-brain`: the server of the Elder Brain (ADR `the-elder-brain`).
//!
//! zerg installs it on the Sprite of the Elder Brain of an owner, and
//! gives it the serve token in `LG_BRAIN_TOKEN`.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context as _;
use clap::{Parser, Subcommand};
use littleguy_brain::builder::Brain;
use littleguy_brain::hold;
use littleguy_brain::web::{MIN_TOKEN_BYTES, Token, app};

/// The variable that holds the serve token.
const TOKEN_VAR: &str = "LG_BRAIN_TOKEN";

/// The Elder Brain: a warehouse of what the assistants of one owner
/// remember.
#[derive(Debug, Parser)]
#[command(name = "lg-brain", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve the warehouse. The token comes from `LG_BRAIN_TOKEN`.
    Serve {
        /// The directory of the warehouse.
        #[arg(long)]
        data_dir: PathBuf,
        /// The address to serve on.
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: SocketAddr,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let Command::Serve { data_dir, listen } = Cli::parse().command;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("LG_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    // Another crate of this process may have set the provider already.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let token = std::env::var(TOKEN_VAR)
        .ok()
        .and_then(|text| Token::new(&text))
        .with_context(|| format!("set {TOKEN_VAR} to {MIN_TOKEN_BYTES} bytes or more"))?;
    let brain = Brain::open(&data_dir, std::path::Path::new(hold::SOCKET))
        .with_context(|| format!("opening {}", data_dir.display()))?;
    // The restore of a backup writes to the temporary directory of the
    // process. A service can point it at the data directory, so a crash
    // leaves nothing that the next start does not clear.
    std::fs::create_dir_all(std::env::temp_dir()).context("making the temporary directory")?;
    tracing::info!(%listen, "the Elder Brain serves");
    tokio::select! {
        () = app(brain.clone(), token, listen).run() => Ok(()),
        () = brain.wedged() => {
            tracing::error!("a read of a backup hangs; the service starts again");
            // A return waits for the thread that hangs. The Sprite starts
            // the service again after an exit with an error.
            std::process::exit(1);
        }
    }
}
