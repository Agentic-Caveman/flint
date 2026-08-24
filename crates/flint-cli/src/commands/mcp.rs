//! `flint mcp --project <path>`: thin stdio entrypoint delegating to the
//! flint-mcp adapter. No HTTP, no SDK, no extra authority.

use crate::{command_failure, open_symbols_context_with_event_tee, CommandFailure};
use std::path::PathBuf;

pub async fn run(project: PathBuf, state_root: PathBuf) -> Result<i32, CommandFailure> {
    let context =
        open_symbols_context_with_event_tee(&project, state_root, false, None).await?;
    let bound_to = context.project_root.display().to_string();
    eprintln!("flint mcp: bound to {bound_to}");
    match flint_mcp::serve_stdio(context.symbols).await {
        Ok(()) => Ok(0),
        Err(error) => {
            eprintln!("flint mcp: {error}");
            Err(command_failure(
                65,
                format!("{}: {}", serde_json::to_value(error.code).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| "symbol_internal_error".into()), error.message),
            ))
        }
    }
}
