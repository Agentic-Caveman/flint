//! Stdio binds one canonical project before protocol input. The trusted launcher
//! selects policy; protocol/model requests cannot change it.
use crate::{command_failure, open_symbols_context_with_policy, selected_policy, CommandFailure};
use flint_runtime::HostPolicyConfig;
use std::path::PathBuf;

pub async fn run(project: PathBuf, state_root: PathBuf) -> Result<i32, CommandFailure> {
    let policy = selected_policy(None, None, &project, &state_root, true)
        .map_err(|error| command_failure(crate::runtime_exit_code(Some(&error)), error.message))?;
    run_with_policy(project, state_root, policy).await
}

pub async fn run_with_policy(project: PathBuf, state_root: PathBuf, policy: HostPolicyConfig) -> Result<i32, CommandFailure> {
    let (bridge, events) = flint_protocol::symbol_event_channel();
    let context = open_symbols_context_with_policy(&project, state_root, false, Some(bridge), policy).await?;
    eprintln!("flint serve: bound to {}", context.project_root.display());
    let approvals: std::sync::Arc<dyn flint_symbols::SymbolApprovalControl> = context.broker.clone();
    match flint_protocol::serve_stdio(context.symbols, approvals, events).await {
        Ok(()) => Ok(0),
        Err(flint_protocol::ServeError::ProtocolViolation(message)) => {
            eprintln!("flint serve: protocol violation: {message}");
            Err(command_failure(65, message))
        }
        Err(flint_protocol::ServeError::Io(error)) => Err(command_failure(70, error.to_string())),
    }
}
