//! MCP stdio entrypoint. Authority is fixed before any model-facing input.
use crate::{command_failure, open_symbols_context_with_policy, selected_policy, CommandFailure};
use flint_runtime::HostPolicyConfig;
use std::path::PathBuf;

pub async fn run(project: PathBuf, state_root: PathBuf) -> Result<i32, CommandFailure> {
    let policy = selected_policy(None, None, &project, &state_root, true)
        .map_err(|error| command_failure(crate::runtime_exit_code(Some(&error)), error.message))?;
    run_with_policy(project, state_root, policy).await
}

pub async fn run_with_policy(project: PathBuf, state_root: PathBuf, policy: HostPolicyConfig) -> Result<i32, CommandFailure> {
    let context = open_symbols_context_with_policy(&project, state_root, false, None, policy).await?;
    eprintln!("flint mcp: bound to {}", context.project_root.display());
    match flint_mcp::serve_stdio(context.symbols).await {
        Ok(()) => Ok(0),
        Err(error) => {
            eprintln!("flint mcp: {error}");
            Err(command_failure(65, format!("{}: {}",
                serde_json::to_value(error.code).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| "symbol_internal_error".into()), error.message)))
        }
    }
}
