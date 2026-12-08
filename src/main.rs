mod cli;
mod init;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use clap::{Parser, Subcommand};
use smokey::core::{
    CiMode, LintSeverity, SUITE_API_VERSION, Suite, lint_suite, list_suite, load_suite_from_path,
    render_lint_ci, render_lint_console, render_lint_json, validate_all_profiles,
};
use smokey::error::SmokeyError;

/// Smokey: DRY YAML smoke and scenario testing framework.
#[derive(Debug, Parser)]
#[command(name = "smokey", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Scaffold a starter suite (default `smokey/suite.yaml`) built on the shipped widgets.
    Init {
        /// Output directory, or an explicit `.yaml`/`.yml` suite file path.
        #[arg(default_value = "smokey")]
        dir: PathBuf,
        /// Also probe an MCP endpoint with the `smokey-mcp-tools-list` widget.
        #[arg(long)]
        mcp: bool,
        /// Overwrite an existing suite file.
        #[arg(long)]
        force: bool,
    },
    /// Validate a YAML suite and every profile offline without executing any calls.
    Check {
        /// Path to the YAML suite file.
        suite: PathBuf,
        /// Also require this profile to exist.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Describe every expanded scenario offline (no network, lifecycle, or secret access).
    List {
        /// Path to the YAML suite file.
        #[arg(conflicts_with = "suite_path")]
        suite: Option<PathBuf>,
        /// Path to the YAML suite file (alternative to the positional argument).
        #[arg(long = "suite", value_name = "PATH")]
        suite_path: Option<PathBuf>,
        /// Profile whose setup/teardown steps contribute to the requirements.
        #[arg(long)]
        profile: Option<String>,
        /// Print the smokey.list.v1 JSON document.
        #[arg(long)]
        json: bool,
    },
    /// Execute a YAML smoke/scenario suite.
    Run(Box<cli::RunArgs>),
    /// Lint a YAML suite offline for weak assertions, hardcoded credentials, and drift.
    Lint {
        /// Path to the YAML suite file.
        suite: PathBuf,
        /// Print the smokey.lint.v1 JSON document.
        #[arg(long)]
        json: bool,
        /// CI annotation dialect.
        #[arg(long, value_enum, default_value_t = cli::Ci::Auto)]
        ci: cli::Ci,
        /// Exit 1 when any warning-severity finding exists.
        #[arg(long)]
        deny_warnings: bool,
    },
    /// Check local runtime readiness.
    Doctor,
}

/// Exit code for usage, validation, and environment errors (failing scenarios exit 1).
const ERROR_EXIT: u8 = 2;

#[tokio::main]
async fn main() -> ExitCode {
    let outcome = match Cli::parse().command {
        Commands::Init { dir, mcp, force } => init::init(&dir, mcp, force),
        Commands::Check { suite, profile } => check(&suite, profile.as_deref()),
        Commands::List {
            suite,
            suite_path,
            profile,
            json,
        } => match suite.or(suite_path) {
            Some(path) => list(&path, profile.as_deref(), json),
            None => Err(anyhow::anyhow!(
                "a suite path is required (<SUITE> or --suite)"
            )),
        },
        Commands::Run(args) => cli::run(&args).await,
        Commands::Lint {
            suite,
            json,
            ci,
            deny_warnings,
        } => lint(&suite, json, ci, deny_warnings),
        Commands::Doctor => doctor(),
    };
    outcome.unwrap_or_else(|err| {
        eprintln!("smokey: error: {err:#}");
        ExitCode::from(ERROR_EXIT)
    })
}

/// Loads a suite and its static `include:` fragments (ADR-0007).
fn load(path: &Path) -> Result<Suite> {
    let loaded = load_suite_from_path(path)
        .with_context(|| format!("cannot load suite {}", path.display()))?;
    Ok(loaded.suite)
}

fn check(path: &Path, profile: Option<&str>) -> Result<ExitCode> {
    let suite = load(path)?;
    validate_all_profiles(&suite)?;
    if let Some(name) = profile
        && !suite.profiles.contains_key(name)
    {
        bail!(SmokeyError::MissingProfile(name.to_string()));
    }
    let listing = list_suite(&suite, profile)?;
    println!(
        "smokey check: suite '{}' is valid ({} profile(s), {} scenario case(s))",
        suite.name,
        suite.profiles.len(),
        listing.scenarios.len()
    );
    Ok(ExitCode::SUCCESS)
}

fn list(path: &Path, profile: Option<&str>, json: bool) -> Result<ExitCode> {
    let listing = list_suite(&load(path)?, profile)?;
    if json {
        println!("{}", serde_json::to_string(&listing)?);
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "suite '{}' ({} scenario case(s))",
        listing.suite,
        listing.scenarios.len()
    );
    println!("required endpoints: {:?}", listing.required_endpoints);
    println!("required fixtures: {:?}", listing.required_fixtures);
    for scenario in &listing.scenarios {
        let steps: Vec<String> = scenario
            .steps
            .iter()
            .map(|step| format!("{}:{}", step.id, step.protocol))
            .collect();
        println!(
            "  {} [{:?}] tags={:?} steps={steps:?}",
            scenario.id, scenario.kind, scenario.tags
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Lints offline: no network, lifecycle, or secret access. Warnings fail only when denied.
fn lint(path: &Path, json: bool, ci: cli::Ci, deny_warnings: bool) -> Result<ExitCode> {
    let report = lint_suite(&load(path)?);
    if json {
        println!("{}", render_lint_json(&report)?);
    } else {
        println!("{}", render_lint_console(&report).trim_end());
    }
    let mode = match ci.detect() {
        cli::Ci::Ado => Some(CiMode::Ado),
        cli::Ci::Github => Some(CiMode::Github),
        cli::Ci::Auto | cli::Ci::None => None,
    };
    if let Some(mode) = mode {
        let annotations = render_lint_ci(&report, &path.display().to_string(), mode);
        // JSON stdout must stay parseable, so annotations move to stderr there.
        if json {
            eprint!("{annotations}");
        } else {
            print!("{annotations}");
        }
    }
    let denied = deny_warnings
        && report
            .findings
            .iter()
            .any(|finding| finding.severity == LintSeverity::Warning);
    Ok(if denied {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Finds `program` on `PATH` without running it.
fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        [
            program.to_string(),
            format!("{program}{}", std::env::consts::EXE_SUFFIX),
        ]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|candidate| candidate.is_file())
    })
}

/// Reports readiness from presence checks only; no environment value is ever printed.
fn doctor() -> Result<ExitCode> {
    println!(
        "smokey {} (apiVersion {SUITE_API_VERSION}) on {}/{}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let ci = match cli::Ci::Auto.detect() {
        cli::Ci::Ado => "Azure Pipelines (annotations: ##vso)",
        cli::Ci::Github => "GitHub Actions (annotations: ::error::)",
        cli::Ci::Auto | cli::Ci::None => "none detected",
    };
    println!("ci: {ci}");
    let http = reqwest::Client::builder().build();
    println!(
        "http client (TLS roots): {}",
        if http.is_ok() { "ok" } else { "FAILED" }
    );
    match which("fstop") {
        Some(path) => println!("default lifecycle CLI: found at {}", path.display()),
        None => println!(
            "default lifecycle CLI: not found on PATH (optional; profiles can specify their own command)"
        ),
    }
    Ok(if http.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
