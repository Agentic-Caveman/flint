//! `flint serve --stdio`: bind one canonical project, then speak the
//! versioned symbol protocol on stdio.

use crate::{command_failure, open_symbols_context_with_event_tee, CommandFailure};
use std::path::PathBuf;

pub async fn run(project: PathBuf, state_root: PathBuf) -> Result<i32, CommandFailure> {
    // The protocol bridge receives every runtime event; the server forwards
    // only the symbol-plane subset to the client.
    let (bridge, events) = flint_protocol::symbol_event_channel();
    let context =
        open_symbols_context_with_event_tee(&project, state_root, false, Some(bridge)).await?;
    let bound_to = context.project_root.display().to_string();
    eprintln!("flint serve: bound to {bound_to}");
    let approvals: std::sync::Arc<dyn flint_symbols::SymbolApprovalControl> =
        context.broker.clone();
    match flint_protocol::serve_stdio(context.symbols, approvals, events).await {
        Ok(()) => Ok(0),
        Err(flint_protocol::ServeError::ProtocolViolation(message)) => {
            eprintln!("flint serve: protocol violation: {message}");
            Err(command_failure(65, message))
        }
        Err(flint_protocol::ServeError::Io(error)) => Err(command_failure(70, error.to_string())),
    }
}
