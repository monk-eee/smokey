use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;

use async_trait::async_trait;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::process::Command;

use crate::driver::{FstopConfig, FstopEndpoints, FstopLifecycle};
use crate::error::SmokeyError;

/// Optional FSTOP CLI lifecycle adapter for Smokey.
#[derive(Debug, Default)]
pub struct FstopCliAdapter;

fn command(cfg: &FstopConfig, verb: &'static str) -> Command {
    let path = Path::new(&cfg.pack);
    let dir = if path.ends_with("pack.yaml") {
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    } else {
        path
    };
    let mut cmd = Command::new(cfg.binary.as_deref().unwrap_or("fstop"));
    cmd.current_dir(dir).kill_on_drop(true).arg(verb);
    cmd
}

async fn run(cmd: &mut Command, operation: &str) -> Result<Vec<u8>, SmokeyError> {
    let output = cmd
        .output()
        .await
        .map_err(|e| SmokeyError::Fstop(format!("could not run fstop {operation}: {e}")))?;
    if !output.status.success() {
        // Child output and arguments can contain credentials. Report only status.
        return Err(SmokeyError::Fstop(format!(
            "fstop {operation} failed ({})",
            output.status
        )));
    }
    Ok(output.stdout)
}

fn parse<T: DeserializeOwned>(bytes: &[u8], operation: &str) -> Result<T, SmokeyError> {
    serde_json::from_slice(bytes).map_err(|e| {
        SmokeyError::Fstop(format!(
            "invalid fstop {operation} JSON at line {}, column {}",
            e.line(),
            e.column()
        ))
    })
}

#[derive(Deserialize)]
struct Project {
    project: String,
}

#[derive(Deserialize)]
struct Resources {
    data: ResourceData,
}

#[derive(Deserialize)]
struct ResourceData {
    endpoints: BTreeMap<String, String>,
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

/// Bind every named endpoint and the selected component's primary URL.
pub fn resolve_endpoint_vars(
    cfg: &FstopConfig,
    found: &FstopEndpoints,
) -> BTreeMap<String, String> {
    let names = named_endpoints(&found.endpoints);
    let mut vars: BTreeMap<_, _> = names
        .iter()
        .map(|(k, v)| (format!("{k}_url"), (*v).clone()))
        .collect();
    let selected = match &cfg.component {
        Some(name) => names.get(name.as_str()).copied(),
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

async fn discover(cfg: &FstopConfig, project: String) -> Result<FstopEndpoints, SmokeyError> {
    let output = run(
        command(cfg, "env").args(["resources", &project, "--json"]),
        "env resources",
    )
    .await?;
    let Resources {
        data: ResourceData { endpoints },
    } = parse(&output, "env resources")?;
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
            return Err(SmokeyError::Fstop(
                "expected a loopback URL in fstop env resources".into(),
            ));
        }
    }
    if endpoints.is_empty()
        || cfg
            .component
            .as_ref()
            .is_some_and(|name| !named_endpoints(&endpoints).contains_key(name.as_str()))
    {
        return Err(SmokeyError::Fstop(
            "no matching endpoint; select an unambiguous component or component.port".into(),
        ));
    }
    Ok(FstopEndpoints { project, endpoints })
}

#[async_trait]
impl FstopLifecycle for FstopCliAdapter {
    async fn bring_up(&self, cfg: &FstopConfig) -> Result<FstopEndpoints, SmokeyError> {
        let mut cmd = command(cfg, "dev");
        cmd.args(["--up-only", "--pack", ".", "--json"]);
        if let Some(scenario) = &cfg.scenario {
            cmd.args(["--scenario", scenario]);
        }
        for (slot, alias) in &cfg.slot {
            cmd.arg("--slot").arg(format!("{slot}={alias}"));
        }
        let output = run(&mut cmd, "dev").await?;
        let result = async {
            let Project { project } = parse(&output, "dev")?;
            if project.is_empty() || project.starts_with('-') {
                return Err(SmokeyError::Fstop(
                    "invalid project in fstop dev JSON".into(),
                ));
            }
            discover(cfg, project).await
        }
        .await;
        if let Err(ref cause) = result
            && cfg.teardown
            && let Err(cleanup) = down(cfg).await
        {
            return Err(SmokeyError::Fstop(format!("{cause}; {cleanup}")));
        }
        result
    }

    async fn tear_down(&self, _project: &str, cfg: &FstopConfig) -> Result<(), SmokeyError> {
        if cfg.teardown {
            down(cfg).await?;
        }
        Ok(())
    }
}

async fn down(cfg: &FstopConfig) -> Result<(), SmokeyError> {
    run(command(cfg, "down").args(["--pack", "."]), "down").await?;
    Ok(())
}
