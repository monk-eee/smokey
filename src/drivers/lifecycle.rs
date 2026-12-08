use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::Path;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Command;

use crate::core::Redactor;
use crate::driver::{EnvironmentLifecycle, FstopConfig, LifecycleConfig, LifecycleEndpoints};
use crate::error::SmokeyError;

/// Optional environment lifecycle CLI adapter: runs a profile's `lifecycle:` commands (or the
/// legacy `fstop:` block's translated commands) and discovers loopback endpoints.
#[derive(Debug, Default)]
pub struct LifecycleCliAdapter;

fn command(cfg: &LifecycleConfig, args: &[String]) -> Command {
    let mut cmd = Command::new(&cfg.command);
    cmd.kill_on_drop(true).args(args);
    if let Some(legacy) = &cfg.legacy {
        let path = Path::new(&legacy.pack);
        let dir = if path.ends_with("pack.yaml") {
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
        } else {
            path
        };
        cmd.current_dir(dir);
    }
    cmd
}

async fn run(
    cmd: &mut Command,
    operation: &str,
    cfg: &LifecycleConfig,
) -> Result<Vec<u8>, SmokeyError> {
    let output = cmd
        .output()
        .await
        .map_err(|e| SmokeyError::Lifecycle(format!("could not run {operation}: {e}")))?;
    if !output.status.success() {
        let json = serde_json::from_slice(&output.stdout).ok();
        return Err(failure(
            operation,
            &output.status.to_string(),
            json.as_ref(),
            cfg,
        ));
    }
    Ok(output.stdout)
}

fn failure(
    operation: &str,
    status: &str,
    json: Option<&Value>,
    cfg: &LifecycleConfig,
) -> SmokeyError {
    let mut reason = format!("{operation} failed ({status})");
    // Only error.message is a redacted diagnostic in the FSTOP contract.
    if let Some(message) = json.and_then(|v| v.pointer("/error/message")?.as_str()) {
        // The child inherits the environment (including profile secret bindings).
        // Scrub before truncating so a secret crossing the limit cannot leak a prefix.
        let mut redactor =
            Redactor::new(std::env::vars_os().filter_map(|(_, v)| v.into_string().ok()));
        for value in std::iter::once(&cfg.command)
            .chain(&cfg.up)
            .chain(cfg.discover.iter().flatten())
            .chain(cfg.down.iter().flatten())
        {
            redactor.register(value);
        }
        if let Some(cfg) = &cfg.legacy {
            for value in cfg
                .scenario
                .iter()
                .chain(cfg.slot.keys())
                .chain(cfg.slot.values())
                .chain(cfg.binary.iter())
                .chain(std::iter::once(&cfg.pack))
            {
                redactor.register(value);
            }
        }
        let plain: String = redactor
            .scrub(message)
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        let safe: String = redactor.scrub(&plain).chars().take(240).collect();
        if !safe.trim().is_empty() {
            reason.push_str(": ");
            reason.push_str(safe.trim());
        }
    }
    SmokeyError::Lifecycle(reason)
}

fn envelope(bytes: &[u8], operation: &str, cfg: &LifecycleConfig) -> Result<Value, SmokeyError> {
    let json: Value = serde_json::from_slice(bytes).map_err(|e| {
        SmokeyError::Lifecycle(format!(
            "invalid {operation} JSON at line {}, column {}",
            e.line(),
            e.column()
        ))
    })?;
    if (cfg.legacy.is_none() || json.get("outcome").is_some())
        && !matches!(json["outcome"].as_str(), Some("succeeded" | "ok"))
    {
        return Err(failure(operation, "unsuccessful outcome", Some(&json), cfg));
    }
    if cfg.legacy.is_some() && json.get("schema").is_some_and(|v| v != "fstop.cli.v1") {
        return Err(SmokeyError::Lifecycle(format!(
            "unsupported fstop {operation} schema"
        )));
    }
    Ok(json)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Seeded {
    Flag(bool),
    Receipts(Vec<SeedReceipt>),
}

#[derive(Deserialize)]
struct SeedReceipt {
    outcome: String,
}

fn named_endpoints(endpoints: &BTreeMap<String, String>) -> BTreeMap<&str, &String> {
    let mut names: BTreeMap<_, _> = endpoints.iter().map(|(k, v)| (k.as_str(), v)).collect();
    // FSTOP also publishes component.port names. Only alias a unique port.
    let mut aliases = BTreeMap::new();
    for (name, url) in endpoints {
        if let Some((component, _)) = name.split_once('.') {
            aliases
                .entry(component)
                .and_modify(|v| *v = None)
                .or_insert(Some(url));
        }
    }
    for (component, url) in aliases {
        if let Some(url) = url {
            names.entry(component).or_insert(url);
        }
    }
    names
}

/// Bind discovered endpoint names and explicit logical aliases. Explicit names win.
pub fn resolve_named_endpoints(
    aliases: &BTreeMap<String, String>,
    found: &LifecycleEndpoints,
) -> BTreeMap<String, String> {
    let names = named_endpoints(&found.endpoints);
    names
        .iter()
        .map(|(k, v)| (k.to_string(), (*v).clone()))
        .chain(aliases.iter().filter_map(|(alias, component)| {
            Some((alias.clone(), (*names.get(component.as_str())?).clone()))
        }))
        .collect()
}

/// Bind every named endpoint and the selected component's primary URL.
pub fn resolve_endpoint_vars(
    cfg: &FstopConfig,
    found: &LifecycleEndpoints,
) -> BTreeMap<String, String> {
    let mut vars: BTreeMap<_, _> = resolve_named_endpoints(&cfg.endpoints, found)
        .into_iter()
        .map(|(k, v)| (format!("{k}_url"), v))
        .collect();
    let selected = match &cfg.component {
        Some(name) => named_endpoints(&found.endpoints)
            .get(name.as_str())
            .copied(),
        None => found.endpoints.values().next(),
    };
    if let Some(url) = selected {
        vars.insert(
            cfg.endpoint_var.as_deref().unwrap_or("base_url").to_owned(),
            url.clone(),
        );
    }
    vars
}

async fn discover(cfg: &LifecycleConfig, output: &[u8]) -> Result<LifecycleEndpoints, SmokeyError> {
    let mut dev = envelope(output, "up", cfg)?;
    let project = dev["project"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.starts_with('-'))
        .ok_or_else(|| SmokeyError::Lifecycle("invalid project in lifecycle envelope".into()))?
        .to_owned();
    let seeded = match dev.pointer("/data/seeded") {
        None => None,
        Some(value) => Some(
            match Seeded::deserialize(value)
                .map_err(|_| SmokeyError::Lifecycle("invalid fstop seed status".into()))?
            {
                Seeded::Flag(seeded) => seeded,
                Seeded::Receipts(jobs) => {
                    !jobs.is_empty() && jobs.iter().all(|job| job.outcome == "succeeded")
                }
            },
        ),
    };
    if dev
        .pointer("/data/endpoints")
        .is_none_or(|v| v.as_object().is_some_and(|m| m.is_empty()))
        && let Some(discover) = &cfg.discover
    {
        let args = discover
            .iter()
            .map(|arg| arg.replace("{project}", &project))
            .collect::<Vec<_>>();
        let output = run(&mut command(cfg, &args), "discover", cfg).await?;
        dev = envelope(&output, "discover", cfg)?;
    }
    let endpoints = match dev.pointer("/data/endpoints") {
        None if cfg.discover.is_none() => BTreeMap::new(),
        value => BTreeMap::<String, String>::deserialize(value.unwrap_or(&Value::Null))
            .map_err(|_| SmokeyError::Lifecycle("invalid lifecycle endpoints".into()))?,
    };
    for endpoint in endpoints.values() {
        let local = reqwest::Url::parse(endpoint).ok().is_some_and(|url| {
            url.host_str().is_some_and(|h| {
                h == "localhost"
                    || h.trim_matches(['[', ']'])
                        .parse::<IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
        });
        if !local {
            return Err(SmokeyError::Lifecycle(
                "expected a loopback URL in discovered endpoints".into(),
            ));
        }
    }
    let names = named_endpoints(&endpoints);
    let missing: BTreeSet<_> = cfg
        .legacy
        .iter()
        .filter_map(|cfg| cfg.component.as_ref())
        .chain(cfg.endpoints.values())
        .map(String::as_str)
        .filter(|name| !names.contains_key(name))
        .collect();
    if !missing.is_empty() {
        return Err(SmokeyError::Lifecycle(format!(
            "missing or ambiguous endpoint component(s): {}",
            missing.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    if cfg.legacy.is_some() && endpoints.is_empty() {
        return Err(SmokeyError::Lifecycle("fstop returned no endpoints".into()));
    }
    Ok(LifecycleEndpoints {
        project,
        endpoints,
        seeded,
    })
}

#[async_trait]
impl EnvironmentLifecycle for LifecycleCliAdapter {
    async fn bring_up(&self, cfg: &LifecycleConfig) -> Result<LifecycleEndpoints, SmokeyError> {
        cfg.validate().map_err(SmokeyError::Validation)?;
        let output = run(&mut command(cfg, &cfg.up), "up", cfg).await?;
        let result = discover(cfg, &output).await;
        if let Err(ref cause) = result
            && cfg.teardown
            && let Err(cleanup) = down(cfg).await
        {
            return Err(SmokeyError::Lifecycle(format!("{cause}; {cleanup}")));
        }
        result
    }

    async fn tear_down(&self, _project: &str, cfg: &LifecycleConfig) -> Result<(), SmokeyError> {
        if cfg.teardown {
            down(cfg).await?;
        }
        Ok(())
    }
}

async fn down(cfg: &LifecycleConfig) -> Result<(), SmokeyError> {
    let args = cfg.down.as_ref().ok_or_else(|| {
        SmokeyError::Validation("lifecycle.teardown requires down arguments".into())
    })?;
    let mut cmd = command(cfg, args);
    if cfg.clean {
        cmd.arg("--clean");
    }
    run(&mut cmd, "down", cfg).await?;
    Ok(())
}
