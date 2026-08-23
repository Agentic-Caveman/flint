use async_trait::async_trait;
use flint_core::CanonicalProjectIdentity;
use flint_runtime::process::host_execution_form;
use flint_runtime::symbol_host::RuntimeSymbolProcessSupervisor;
use flint_symbols::{
    LanguageKey, LanguageSession, LanguageSessionConfig, LanguageSessionState, OperationKind,
    ServerCapability, SessionServices, SessionTimeouts, SpawnedSymbolProcess,
    SymbolCancellation, SymbolError, SymbolErrorCode, SymbolEvidenceSink, SymbolEventSink,
    SymbolOperationEvidence, SymbolProcessSpec, SymbolProcessSupervisor, SymbolRuntimeEvent,
    SymbolWorkspaceReader, SymbolToolEngine, VersionedFile, OverviewRequest, OverviewQuery,
    BatchStatus,
};
use flint_testkit::fixture_lsp;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Default)]
struct FixtureHost {
    process: RuntimeSymbolProcessSupervisor,
    files: Mutex<BTreeMap<std::path::PathBuf, VersionedFile>>,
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
    async fn read_versioned(&self, path: &Path) -> Result<VersionedFile, SymbolError> {
        self.files
            .lock()
            .await
            .get(path)
            .cloned()
            .ok_or_else(|| SymbolError::new(SymbolErrorCode::SourceUnreadable, "fixture file missing"))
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
    host.files.lock().await.insert(
        std::path::PathBuf::from("src/main.rs"),
        VersionedFile::from_bytes(b"fn fixture_main() {}\n".to_vec(), Some("v1".into())),
    );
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
            adapter_version: 1,
            server_identity: flint_symbols::ServerIdentity {
                component_id: "fixture-lsp".into(),
                version: "1.0.0".into(),
                entrypoint_sha256: "a".repeat(64),
            },
            catalog_version: "fixture-catalog".into(),
            policy_fingerprint: "fixture-policy".into(),
            settings_fingerprint: "fixture-settings".into(),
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

#[tokio::test]
async fn read_tool_result_comes_through_the_fake_lsp_transport() {
    let (_workspace, mut session) = start_fixture("normal", SessionTimeouts::test_defaults())
        .await
        .unwrap();
    let mut tools = SymbolToolEngine::new();
    let result = tools
        .overview(
            &mut session,
            OverviewRequest {
                queries: vec![OverviewQuery {
                    path: std::path::PathBuf::from("src/main.rs"),
                    depth: 0,
                    kinds: None,
                    limit: 100,
                    cursor: None,
                }],
            },
            SymbolCancellation::new(),
        )
        .await;
    assert_eq!(result.status, BatchStatus::Success);
    assert_eq!(result.results[0].items[0].name, "fixture_main");
    session.shutdown().await.unwrap();
}
