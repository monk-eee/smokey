//! `smokey run`: protocol routing, the optional environment lifecycle hook, and CI-native output.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use clap::{Args, ValueEnum};
use serde_json::Value;
use smokey::core::report::{
    render_ado, render_console, render_fstop_suite, render_github, render_junit,
};
use smokey::core::{
    EnvSecretSource, Redactor, ResolvedProfile, RunOptions, Suite, SuiteReport, expand_suite,
    parse_suite, render_proof_json, resolve_profile, run_suite_with, sha256_hex,
};
use smokey::drivers::exec::ExecDriver;
use smokey::drivers::fstop::{FstopCliAdapter, resolve_endpoint_vars, resolve_named_endpoints};
use smokey::drivers::http::HttpDriver;
use smokey::drivers::mcp::McpDriver;
use smokey::{FstopConfig, FstopLifecycle, SmokeyError, StepDriver, StepRequest, StepResponse};

/// Routes each protocol-tagged request to its driver.
#[derive(Debug, Default)]
pub struct Router {
    http: HttpDriver,
    mcp: McpDriver,
    exec: ExecDriver,
}

#[async_trait]
impl StepDriver for Router {
    async fn execute(&self, request: &StepRequest) -> Result<StepResponse, SmokeyError> {
        match request {
            StepRequest::Http(_) => self.http.execute(request).await,
            StepRequest::Mcp(_) => self.mcp.execute(request).await,
            StepRequest::Exec(_) => self.exec.execute(request).await,
        }
    }
}

/// Report written to stdout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Human-readable pass/fail summary.
    Console,
    /// The `smokey.proof.v1` receipt.
    Json,
    /// JUnit XML.
    Junit,
    /// Exact `{"passed":[...]}` runner summary.
    #[value(alias = "fstop-suite")]
    Summary,
}

/// CI annotation dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Ci {
    /// Detect from `TF_BUILD=True` (Azure Pipelines) or `GITHUB_ACTIONS=true`.
    Auto,
    /// Emit no annotations.
    None,
    /// Azure Pipelines `##vso[task.logissue]` commands.
    Ado,
    /// GitHub Actions `::error::` workflow commands.
    Github,
}

impl Ci {
    /// Resolves `auto` from the CI environment; only the variables' values are compared.
    pub fn detect(self) -> Self {
        if self != Self::Auto {
            return self;
        }
        let is = |var: &str, want: &str| {
            std::env::var(var).is_ok_and(|value| value.eq_ignore_ascii_case(want))
        };
        if is("TF_BUILD", "true") {
            Self::Ado
        } else if is("GITHUB_ACTIONS", "true") {
            Self::Github
        } else {
            Self::None
        }
    }
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Path to the YAML suite file.
    pub suite: PathBuf,
    /// Named environment profile.
    #[arg(long, default_value = "local")]
    pub profile: String,
    /// Run only scenarios carrying this tag (repeatable).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Run only this expanded scenario id or base id (repeatable).
    #[arg(long = "scenario", value_name = "ID")]
    pub scenarios: Vec<String>,
    /// Run scenarios in a seeded pseudo-random order (the seed is printed).
    #[arg(long)]
    pub shuffle: bool,
    /// Shuffle seed to reproduce an order (implies --shuffle).
    #[arg(long)]
    pub seed: Option<u64>,
    /// Report written to stdout.
    #[arg(long, value_enum, default_value_t = Format::Console)]
    pub format: Format,
    /// Also write JUnit XML to this path.
    #[arg(long, value_name = "PATH")]
    pub junit: Option<PathBuf>,
    /// Also write the smokey.proof.v1 receipt to this path.
    #[arg(long, visible_alias = "json", value_name = "PATH")]
    pub proof: Option<PathBuf>,
    /// CI annotation dialect.
    #[arg(long, value_enum, default_value_t = Ci::Auto)]
    pub ci: Ci,
    /// Bring the environment up through the lifecycle CLI (the profile's hook, or the pack in
    /// the current directory).
    #[arg(long)]
    pub fstop: bool,
    /// Tear the environment down after the run, even when it fails.
    #[arg(long)]
    pub teardown: bool,
    /// Remove volumes and state on teardown (requires teardown).
    #[arg(long)]
    pub clean: bool,
}

/// Scrubs an error that may echo resolved values before it reaches the console.
fn scrubbed(err: impl Display, redactor: &Redactor) -> anyhow::Error {
    anyhow!(redactor.scrub(&err.to_string()))
}

/// Merges the profile hook with `--fstop` / `--teardown` / `--clean`.
fn lifecycle_config(args: &RunArgs, declared: Option<FstopConfig>) -> Result<Option<FstopConfig>> {
    let mut cfg = match (declared, args.fstop) {
        (Some(cfg), _) => cfg,
        (None, true) => FstopConfig {
            pack: ".".into(),
            scenario: None,
            slot: Default::default(),
            component: None,
            endpoint_var: None,
            endpoints: Default::default(),
            teardown: false,
            clean: false,
            binary: None,
        },
        (None, false) if args.teardown || args.clean => {
            bail!("--teardown/--clean need a lifecycle hook (a profile hook or --fstop)")
        }
        (None, false) => return Ok(None),
    };
    cfg.teardown |= args.teardown;
    cfg.clean |= args.clean;
    if cfg.clean && !cfg.teardown {
        bail!("--clean requires teardown (pass --teardown or set it on the profile)");
    }
    Ok(Some(cfg))
}

/// Executes `smokey run`; the exit code is success only when every selected scenario passed.
pub async fn run(args: &RunArgs) -> Result<ExitCode> {
    let bytes = std::fs::read(&args.suite)
        .with_context(|| format!("cannot read suite {}", args.suite.display()))?;
    let text = std::str::from_utf8(&bytes).context("suite file is not UTF-8")?;
    let suite = parse_suite(text)?;
    let mut profile = resolve_profile(&suite, &args.profile, &EnvSecretSource)?;
    let redactor = profile.redactor();
    let Some(cfg) = lifecycle_config(args, profile.fstop.clone())? else {
        return execute(args, &suite, &profile, &bytes, &redactor).await;
    };
    let adapter = FstopCliAdapter;
    let found = adapter
        .bring_up(&cfg)
        .await
        .map_err(|err| scrubbed(err, &redactor))?;
    let seeded = found
        .seeded
        .map_or_else(|| "unknown".to_string(), |seeded| seeded.to_string());
    eprintln!(
        "{}",
        redactor.scrub(&format!(
            "smokey: environment '{}' is up (seeded: {seeded})",
            found.project
        ))
    );
    for (name, url) in resolve_endpoint_vars(&cfg, &found) {
        profile.vars.insert(name, Value::String(url));
    }
    let profile = profile.with_endpoints(&resolve_named_endpoints(&cfg, &found));
    let outcome = execute(args, &suite, &profile, &bytes, &redactor).await;
    // Teardown runs whatever the suite outcome; its failure fails the run.
    let down = adapter.tear_down(&found.project, &cfg).await;
    match (outcome, down) {
        (outcome, Ok(())) => outcome,
        (Err(err), Err(down)) => Err(err.context(redactor.scrub(&down.to_string()))),
        (Ok(_), Err(down)) => Err(scrubbed(down, &redactor)),
    }
}

async fn execute(
    args: &RunArgs,
    suite: &Suite,
    profile: &ResolvedProfile,
    bytes: &[u8],
    redactor: &Redactor,
) -> Result<ExitCode> {
    let expanded = expand_suite(suite, profile).map_err(|err| scrubbed(err, redactor))?;
    let shuffle_seed = args.seed.or_else(|| args.shuffle.then(time_seed));
    if let Some(seed) = shuffle_seed {
        eprintln!("smokey: shuffle seed {seed} (reproduce with --seed {seed})");
    }
    let options = RunOptions {
        scenarios: args.scenarios.clone(),
        tags: args.tags.clone(),
        shuffle_seed,
        suite_sha256: Some(sha256_hex(bytes)),
        smokey_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let report = run_suite_with(&expanded, &Router::default(), redactor, &options)
        .await
        .map_err(|err| scrubbed(err, redactor))?;
    emit(args, &report, redactor)?;
    Ok(if report.passed() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn time_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_nanos() % u128::from(u64::MAX)).unwrap_or_default()
        })
}

fn write(path: &Path, contents: &str) -> Result<()> {
    std::fs::write(path, contents).with_context(|| format!("cannot write {}", path.display()))
}

/// Writes requested files, the stdout report, and CI annotations; every renderer redacts.
fn emit(args: &RunArgs, report: &SuiteReport, redactor: &Redactor) -> Result<()> {
    let proof = render_proof_json(report, redactor)?;
    if let Some(path) = &args.junit {
        write(path, &render_junit(report, redactor))?;
    }
    if let Some(path) = &args.proof {
        write(path, &proof)?;
    }
    let source = args.suite.display().to_string();
    let annotations = match args.ci.detect() {
        Ci::Ado => render_ado(report, redactor, &source),
        Ci::Github => render_github(report, redactor, &source),
        Ci::Auto | Ci::None => String::new(),
    };
    match args.format {
        Format::Console => print!("{}", render_console(report, redactor)),
        Format::Junit => print!("{}", render_junit(report, redactor)),
        Format::Json => println!("{proof}"),
        Format::Summary => println!("{}", render_fstop_suite(report, redactor)),
    }
    // Machine-readable stdout must stay parseable, so annotations move to stderr there.
    if matches!(args.format, Format::Json | Format::Summary) {
        eprint!("{annotations}");
    } else {
        print!("{annotations}");
    }
    Ok(())
}
