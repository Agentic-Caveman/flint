//! The CLI must reuse the embedding runtime's existing host services. It must
//! never manufacture a network policy or widen LocalHost's default authority.
use flint_runtime::{LocalHost, LocalHostOptions};
use std::sync::Arc;

#[tokio::test]
async fn cli_context_reuses_runtime_policy_and_approval_identity() {
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: project.path().to_path_buf(),
        state_root: state.path().to_path_buf(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let context = flint_cli::open_symbols_context_from_runtime(
        host.runtime(),
        project.path(),
        state.path().to_path_buf(),
        true,
    )
    .await
    .unwrap();
    assert!(Arc::ptr_eq(
        &context.network_policy,
        &host.runtime().policy_engine()
    ));
    assert!(Arc::ptr_eq(
        &context.broker,
        &host.runtime().symbol_approval_control().unwrap()
    ));
    let decision = context
        .network_policy
        .evaluate(flint_runtime::AuthorizationRequest::NetworkConnect {
            execution_id: "host-identity-contract".into(),
            url: "https://registry.npmjs.org/".into(),
        })
        .await
        .unwrap();
    assert!(matches!(
        decision,
        flint_runtime::PolicyDecision::Deny { .. }
    ));
}

struct DenyManagedInstall;
#[async_trait::async_trait]
impl flint_runtime::PolicyEngine for DenyManagedInstall {
    async fn evaluate(
        &self,
        request: flint_runtime::AuthorizationRequest,
    ) -> Result<flint_runtime::PolicyDecision, flint_runtime::HostError> {
        assert!(matches!(
            request,
            flint_runtime::AuthorizationRequest::FileWrite { .. }
        ));
        Ok(flint_runtime::PolicyDecision::Deny {
            code: flint_core::ErrorCode::PolicyDenied,
            reason: "managed dependency mutation denied by test host".into(),
            steer: None,
        })
    }
}

#[tokio::test]
async fn install_checks_host_managed_state_authority_before_supply() {
    use flint_cli::symbols_cli::{run_outcome, SymbolsCommand};
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let mut context = flint_cli::open_symbols_context(project.path(), state.path().into(), true)
        .await
        .unwrap();
    context.network_policy = Arc::new(DenyManagedInstall);
    let before = snapshot(state.path());
    let result = run_outcome(
        SymbolsCommand::Install {
            language: "typescript".into(),
            catalog_dir: Some(project.path().join("does-not-exist")),
            source_cache: Vec::new(),
            download: false,
        },
        context,
    )
    .await
    .unwrap();
    let value = result.payload.unwrap();
    assert!(
        value
            .to_string()
            .contains("managed dependency mutation denied by test host"),
        "{value}"
    );
    assert_eq!(snapshot(state.path()), before, "denial must leave host state unchanged");
}

fn snapshot(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>> {
    let mut result = std::collections::BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                result.insert(path.strip_prefix(root).unwrap().to_path_buf(), None);
                pending.push(path);
            } else { result.insert(path.strip_prefix(root).unwrap().to_path_buf(), Some(std::fs::read(path).unwrap())); }
        }
    }
    result
}
