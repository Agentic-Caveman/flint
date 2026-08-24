use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use flint_symbols::{LanguageKey, SymbolErrorCode};
use std::collections::BTreeMap;

#[tokio::test]
async fn disabled_local_host_starts_no_symbol_effects_and_does_not_change_commands() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().to_path_buf(),
        state_root: state.path().to_path_buf(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let project = host.runtime().open_project(workspace.path()).await.unwrap();
    assert!(project.symbols().describe().available);
    assert_eq!(
        project.symbols().activate(vec![LanguageKey::Rust]).await.unwrap_err().code,
        SymbolErrorCode::ComponentMissing
    );

    let result = host
        .runtime()
        .start(ExecutionRequest {
            script: "printf ordinary".into(),
            cwd: workspace.path().to_path_buf(),
            state_root: state.path().to_path_buf(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.stdout.retained, b"ordinary");
}
