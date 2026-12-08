use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

/// Smokey: DRY YAML smoke and scenario testing framework.
#[derive(Debug, Parser)]
#[command(name = "smokey", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Validate a YAML suite offline without executing any calls.
    Check {
        /// Path to the YAML suite file.
        suite: PathBuf,
        /// Optional profile name to validate against.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Execute a YAML smoke/scenario suite.
    Run {
        /// Path to the YAML suite file.
        suite: PathBuf,
        /// Named environment profile (e.g. local, fstop, ppe, prod).
        #[arg(long, default_value = "local")]
        profile: String,
    },
    /// Check local prerequisites (optional FSTOP CLI, environment readiness).
    Doctor,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Check { suite, profile } => {
            println!(
                "smokey check ({}): suite={} profile={}",
                smokey::core::SUITE_API_VERSION,
                suite.display(),
                profile.as_deref().unwrap_or("<default>")
            );
        }
        Commands::Run { suite, profile } => {
            println!(
                "smokey run ({}): suite={} profile={} (full CLI wiring scheduled in Track E)",
                smokey::core::SUITE_API_VERSION,
                suite.display(),
                profile
            );
        }
        Commands::Doctor => {
            println!(
                "smokey doctor: apiVersion={}",
                smokey::core::SUITE_API_VERSION
            );
        }
    }
    Ok(())
}
