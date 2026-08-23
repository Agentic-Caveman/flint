use async_trait::async_trait;
use flint_core::CanonicalProjectIdentity;
use flint_runtime::process::host_execution_form;
use flint_runtime::symbol_host::RuntimeSymbolProcessSupervisor;
use flint_symbols::{
    LanguageKey, LanguageSession, LanguageSessionConfig, LanguageSessionState, OperationKind,
    ServerCapability, SessionServices, SessionTimeouts, SpawnedSymbolProcess,
    SymbolCancellation, SymbolError, SymbolErrorCode, SymbolEvidenceSink, SymbolEventSink,
    SymbolOperationEvidence, SymbolProcessSpec, SymbolProcessSupervisor, SymbolRuntimeEvent,
    SymbolWorkspaceReader, VersionedFile,
};
use flint_testkit::fixture_lsp;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct FixtureHost {
    process: RuntimeSymbolProcessSupervisor,
}

#[async_trait]
impl SymbolProcessSupervisor for FixtureHost {
    async fn spawn_language_server(
        &self,
        spec: &SymbolProcessSpec,
    ) -> Result<SpawnedSymbolProcess, SymbolError> {
        self.process.spawn_language_server(spec).await
    }
}

#[async_trait]
impl SymbolWorkspaceReader for FixtureHost {
    async fn read_versioned(&self, _path: &Path) -> Result<VersionedFile, SymbolError> {
        Err(SymbolError::new(SymbolErrorCode::SourceUnreadable, "not used"))
    }
}

#[async_trait]
impl SymbolEventSink for FixtureHost {
    async fn emit(&self, _event: SymbolRuntimeEvent) -> Result<(), SymbolError> {
        Ok(())
    }
}

#[async_trait]
impl SymbolEvidenceSink for FixtureHost {
    async fn record(&self, _evidence: SymbolOperationEvidence) -> Result<(), SymbolError> {
        Ok(())
    }
}

async fn start_fixture(
    scenario: &str,
    timeouts: SessionTimeouts,
) -> Result<(tempfile::TempDir, LanguageSession), SymbolError> {
    let workspace = tempfile::tempdir().unwrap();
    let canonical = std::fs::canonicalize(workspace.path()).unwrap();
    let host = Arc::new(FixtureHost::default());
    let services = SessionServices {
        process: host.clone(),
        workspace: host.clone(),
        events: host.clone(),
        evidence: host,
    };
    let session = LanguageSession::start(
        LanguageSessionConfig {
            project: CanonicalProjectIdentity {
                schema_version: 1,
                project_id: "runtime-fixture".into(),
                canonical_root: canonical.clone(),
            },
            language: LanguageKey::Rust,
            process: SymbolProcessSpec {
                executable: fixture_lsp!(),
                args: vec![scenario.into()],
                working_directory: host_execution_form(&canonical),
                environment: BTreeMap::new(),
            },
            initialization_options: json!({}),
            server_configuration: json!([]),
            workspace_folders: json!([]),
            required_capabilities: vec![
                ServerCapability::DocumentSymbols,
                ServerCapability::References,
                ServerCapability::Rename,
                ServerCapability::PrepareRename,
            ],
            optional_capabilities: vec![ServerCapability::WorkspaceSymbols],
            expected_notifications: Vec::new(),
            initial_gaps: Vec::new(),
            operation_id: "runtime-start".into(),
        },
        services,
        timeouts,
    )
    .await?;
    Ok((workspace, session))
}

#[tokio::test]
async fn runtime_adapter_owns_the_fake_lsp_from_initialize_through_shutdown() {
    let (_workspace, mut session) = start_fixture("normal", SessionTimeouts::test_defaults())
        .await
        .unwrap();

    assert_eq!(session.state(), LanguageSessionState::Ready);
    assert_eq!(
        session
            .request_read(
                OperationKind::Custom,
                "fixture/ping",
                json!({}),
                SymbolCancellation::new(),
            )
            .await
            .unwrap(),
        json!("pong")
    );
    session.shutdown().await.unwrap();
    assert_eq!(session.state(), LanguageSessionState::Stopped);
}

#[tokio::test]
async fn missing_required_capability_fails_initialization_and_reaps_the_process() {
    let error = start_fixture("missing-capability", SessionTimeouts::test_defaults())
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, SymbolErrorCode::ServerInitializationFailed);
}

#[tokio::test]
async fn hung_shutdown_is_force_terminated_inside_the_split_budget() {
    let timeouts = SessionTimeouts {
        spawn: Duration::from_secs(2),
        initialize: Duration::from_secs(2),
        shutdown_request: Duration::from_millis(50),
        exit_wait: Duration::from_millis(50),
    };
    let (_workspace, mut session) = start_fixture("hung-shutdown", timeouts).await.unwrap();
    let started = Instant::now();
    session.shutdown().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(session.state(), LanguageSessionState::Stopped);
}

#[tokio::test]
async fn crash_replacement_increments_generation_and_serves_again() {
    let (_workspace, session) = start_fixture("normal", SessionTimeouts::test_defaults())
        .await
        .unwrap();
    let mut restarted = session
        .restart_after_crash(1_000, "fixture crash")
        .await
        .unwrap();
    assert_eq!(restarted.generation(), 2);
    assert_eq!(restarted.state(), LanguageSessionState::Ready);
    assert_eq!(
        restarted
            .request_read(
                OperationKind::Custom,
                "fixture/ping",
                json!({}),
                SymbolCancellation::new(),
            )
            .await
            .unwrap(),
        json!("pong")
    );
    restarted.shutdown().await.unwrap();
}
