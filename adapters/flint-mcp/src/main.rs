//! `flint-mcp` stdio entrypoint: binds the operator-supplied project before
//! reading any input, then serves the MCP surface.

use flint_runtime::{ProductionHost, HostPolicyConfig, PolicyProfile, LocalHostOptions};
use std::path::PathBuf;

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mut project: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--project" => project = args.next().map(PathBuf::from),
            "--state-dir" => state_dir = args.next().map(PathBuf::from),
            other => {
                eprintln!("flint-mcp: unknown argument {other}; usage: flint-mcp --project <path> [--state-dir <dir>]");
                std::process::exit(64);
            }
        }
    }
    let Some(project) = project else {
        eprintln!("flint-mcp: --project is required and binds this process to one canonical project");
        std::process::exit(64);
    };
    // Bind the project before any protocol input; a failure here is fatal
    // and printed on stderr only.
    let canonical = project.canonicalize().unwrap_or_else(|_| project.clone());
    let state_root = state_dir.unwrap_or_else(default_state_root);
    // Dedicated agent-facing adapter: no operator fallback and no model-selectable
    // policy flags. Embedders needing custom authority inject their own runtime.
    let policy = match HostPolicyConfig::load(PolicyProfile::Locked, None, &canonical, &state_root) {
        Ok(policy) => policy,
        Err(error) => {
            eprintln!("flint-mcp: {}", error.message);
            std::process::exit(77);
        }
    };
    let host = match ProductionHost::open(LocalHostOptions {
        workspace_root: canonical.clone(),
        state_root,
        noninteractive: true,
    }, policy)
    .await
    {
        Ok(host) => host,
        Err(error) => {
            eprintln!("flint-mcp: {}", error.message);
            std::process::exit(70);
        }
    };
    let handle = match host.runtime().open_project(&canonical).await {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("flint-mcp: {}", error.message);
            std::process::exit(70);
        }
    };
    eprintln!("flint-mcp: bound to {}", canonical.display());
    if let Err(error) = flint_mcp::serve_stdio(handle.symbols()).await {
        eprintln!("flint-mcp: {error}");
        std::process::exit(65);
    }
}

fn default_state_root() -> PathBuf {
    directories::ProjectDirs::from("dev", "Flint", "Flint")
        .map(|paths| paths.data_local_dir().join("state"))
        .unwrap_or_else(|| std::env::temp_dir().join("flint"))
}
