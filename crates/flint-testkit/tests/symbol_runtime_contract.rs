use async_trait::async_trait;
use flint_runtime::process::host_execution_form;
use flint_runtime::symbols::{SymbolApprovalBroker, SymbolSessionProvider, SymbolTrustProvider};
use flint_runtime::{
    AuthorizationRequest, CapabilityResolution, CapabilityResolver, EventSink, EvidenceSink,
    FlintRuntime, HostError, PolicyDecision, PolicyEngine, RuntimeEvent, WorkspaceMutationEvent,
    WorkspaceMutationSink,
};
use flint_symbols::{
    BatchStatus, CatalogRecord, ComponentArtifactProvider, LanguageKey, LanguageSessionConfig,
    OverviewQuery, OverviewRequest, ServerCapability, ServerIdentity, SymbolCancellation,
    SymbolApprovalControl, SymbolApprovalRequest, SymbolApprovalRequester, SymbolError,
    SymbolErrorCode, SymbolProcessSpec, SymbolTarget,
};
use flint_testkit::fixture_lsp;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct AllowAll;
#[async_trait]
impl PolicyEngine for AllowAll {
    async fn evaluate(&self, _request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        Ok(PolicyDecision::Allow)
    }
}

struct NoCapabilities;
#[async_trait]
impl CapabilityResolver for NoCapabilities {
    async fn resolve(&self, _request: flint_runtime::CapabilityRequest) -> Result<CapabilityResolution, HostError> {
        Ok(CapabilityResolution::Unknown)
    }
}

struct NoopEvidence;
#[async_trait]
impl EvidenceSink for NoopEvidence {
    async fn append(&self, _event: flint_runtime::evidence::EvidenceEvent) -> Result<(), HostError> {
        Ok(())
    }
}

struct NoopEvents;
#[async_trait]
impl EventSink for NoopEvents {
    async fn emit(&self, _event: RuntimeEvent) -> Result<(), HostError> {
        Ok(())
    }
}

struct NoopMutations;
#[async_trait]
impl WorkspaceMutationSink for NoopMutations {
    async fn append(&self, _event: WorkspaceMutationEvent) -> Result<(), HostError> {
        Ok(())
    }
}

struct NoArtifacts;
#[async_trait]
impl ComponentArtifactProvider for NoArtifacts {
    async fn fetch_manifest(&self, _record: &CatalogRecord) -> Result<Vec<u8>, SymbolError> {
        Err(SymbolError::new(SymbolErrorCode::ComponentMissing, "not used"))
    }

    async fn fetch_artifact(&self, _record: &CatalogRecord) -> Result<Vec<u8>, SymbolError> {
        Err(SymbolError::new(SymbolErrorCode::ComponentMissing, "not used"))
    }
}

struct Trusted;
#[async_trait]
impl SymbolTrustProvider for Trusted {
    async fn is_trusted(&self, _project: &flint_core::CanonicalProjectIdentity) -> bool {
        true
    }
}

struct FixtureSessions(AtomicUsize);
#[async_trait]
impl SymbolSessionProvider for FixtureSessions {
    async fn session_config(
        &self,
        project: &flint_core::CanonicalProjectIdentity,
        language: LanguageKey,
    ) -> Result<LanguageSessionConfig, SymbolError> {
        self.0.fetch_add(1, Ordering::AcqRel);
        Ok(LanguageSessionConfig {
            project: project.clone(),
            language,
            process: SymbolProcessSpec {
                executable: fixture_lsp!(),
                args: vec!["normal".into()],
                working_directory: host_execution_form(&project.canonical_root),
                environment: BTreeMap::new(),
            },
            initialization_options: serde_json::json!({}),
            server_configuration: serde_json::json!([]),
            workspace_folders: serde_json::json!([]),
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
            server_identity: ServerIdentity {
                component_id: "fixture".into(),
                version: "1".into(),
                entrypoint_sha256: "a".repeat(64),
            },
            catalog_version: "fixture-catalog".into(),
            policy_fingerprint: "fixture-policy".into(),
            settings_fingerprint: "fixture-settings".into(),
            operation_id: "runtime-symbol-session".into(),
        })
    }
}

struct RefusingSupervisor(Arc<AtomicUsize>);
#[async_trait]
impl flint_symbols::SymbolProcessSupervisor for RefusingSupervisor {
    async fn spawn_language_server(&self, _spec: &SymbolProcessSpec)
        -> Result<flint_symbols::SpawnedSymbolProcess, SymbolError>
    {
        self.0.fetch_add(1, Ordering::AcqRel);
        Err(SymbolError::new(SymbolErrorCode::ServerInitializationFailed, "host-controlled launch refused"))
    }
}

struct HostControlledSessions(Arc<AtomicUsize>);
#[async_trait]
impl SymbolSessionProvider for HostControlledSessions {
    fn process_supervisor(&self) -> Arc<dyn flint_symbols::SymbolProcessSupervisor> {
        Arc::new(RefusingSupervisor(self.0.clone()))
    }

    async fn session_config(&self, project: &flint_core::CanonicalProjectIdentity, language: LanguageKey)
        -> Result<LanguageSessionConfig, SymbolError>
    {
        FixtureSessions(AtomicUsize::new(0)).session_config(project, language).await
    }
}

#[tokio::test]
async fn injected_supervisor_refusal_never_falls_back_to_standalone_spawn() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let runtime = base_builder()
        .symbol_session_provider(Arc::new(HostControlledSessions(calls.clone())))
        .symbol_trust_provider(Arc::new(Trusted))
        .symbol_approval_broker(Arc::new(SymbolApprovalBroker::default()))
        .symbol_artifact_provider(Arc::new(NoArtifacts))
        .symbol_state_root(state.path().to_path_buf())
        .build().unwrap();
    let project = runtime.open_project(workspace.path()).await.unwrap();
    let error = project.symbols().activate(vec![LanguageKey::Rust]).await.unwrap_err();
    assert_eq!(calls.load(Ordering::Acquire), 1);
    assert_eq!(error.code, SymbolErrorCode::ServerInitializationFailed);
    assert!(error.message.contains("host-controlled launch refused"), "{error:?}");
    assert!(!project.symbols().status().await.unwrap().enabled);
}

fn base_builder() -> flint_runtime::FlintRuntimeBuilder {
    FlintRuntime::builder()
        .policy_engine(Arc::new(AllowAll))
        .capability_resolver(Arc::new(NoCapabilities))
        .evidence_sink(Arc::new(NoopEvidence))
        .event_sink(Arc::new(NoopEvents))
        .mutation_sink(Arc::new(NoopMutations))
}

#[tokio::test]
async fn disabled_detection_has_no_session_effect_then_activation_reads_and_deactivates() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("Cargo.toml"), b"[package]\nname='fixture'\n").unwrap();
    std::fs::write(workspace.path().join("src/main.rs"), b"fn fixture_main() {}\n").unwrap();
    let sessions = Arc::new(FixtureSessions(AtomicUsize::new(0)));
    let approval = Arc::new(SymbolApprovalBroker::default());
    let runtime = base_builder()
        .symbol_session_provider(sessions.clone())
        .symbol_trust_provider(Arc::new(Trusted))
        .symbol_approval_broker(approval)
        .symbol_artifact_provider(Arc::new(NoArtifacts))
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let project = runtime.open_project(workspace.path()).await.unwrap();
    assert!(project.symbols().describe().available);
    let detected = project.symbols().detect().await.unwrap();
    assert!(detected.candidates.iter().any(|language| language.language == LanguageKey::Rust));
    assert_eq!(sessions.0.load(Ordering::Acquire), 0);
    let disabled = project
        .symbols()
        .overview(
            OverviewRequest {
                queries: vec![OverviewQuery {
                    path: PathBuf::from("src/main.rs"),
                    depth: 0,
                    kinds: None,
                    limit: 100,
                    cursor: None,
                }],
            },
            SymbolCancellation::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(disabled.code, SymbolErrorCode::ToolsDisabled);

    let status = project.symbols().activate(vec![LanguageKey::Rust]).await.unwrap();
    assert!(status.enabled);
    assert_eq!(sessions.0.load(Ordering::Acquire), 1);
    let read = project
        .symbols()
        .overview(
            OverviewRequest {
                queries: vec![OverviewQuery {
                    path: PathBuf::from("src/main.rs"),
                    depth: 0,
                    kinds: None,
                    limit: 100,
                    cursor: None,
                }],
            },
            SymbolCancellation::new(),
        )
        .await
        .unwrap();
    assert_eq!(read.status, BatchStatus::Success);
    assert_eq!(read.results[0].items[0].name, "fixture_main");

    let alias = runtime.open_project(workspace.path()).await.unwrap();
    assert!(alias.symbols().status().await.unwrap().enabled);
    assert!(!project.symbols().deactivate().await.unwrap().enabled);
    assert!(!alias.symbols().status().await.unwrap().enabled);
}

#[tokio::test]
async fn absent_symbol_host_services_leave_ordinary_runtime_available() {
    let workspace = tempfile::tempdir().unwrap();
    let runtime = base_builder().build().unwrap();
    let project = runtime.open_project(workspace.path()).await.unwrap();
    assert!(!project.symbols().describe().available);
    assert_eq!(
        project.symbols().activate(vec![LanguageKey::Rust]).await.unwrap_err().code,
        SymbolErrorCode::ComponentMissing
    );
}

#[tokio::test]
async fn approval_broker_is_plan_bound_single_use_and_expires() {
    let broker = Arc::new(SymbolApprovalBroker::new(Duration::from_secs(2)));
    let request = SymbolApprovalRequest {
        approval_id: "approval-plan-a".into(),
        project: flint_core::CanonicalProjectIdentity {
            schema_version: 1,
            project_id: "approval-project".into(),
            canonical_root: PathBuf::from("C:/approval-project"),
        },
        plan_id: "plan-a".into(),
        plan_hash: "a".repeat(64),
        files: vec![PathBuf::from("src/a.rs")],
        edit_count: 1,
        inserted_bytes: 3,
        server: ServerIdentity {
            component_id: "fixture".into(),
            version: "1".into(),
            entrypoint_sha256: "b".repeat(64),
        },
        target: SymbolTarget::Position {
            path: PathBuf::from("src/a.rs"),
            line: 1,
            column: 1,
        },
        new_name: "new".into(),
        assurance_gaps: Vec::new(),
    };
    let waiting = {
        let broker = Arc::clone(&broker);
        let request = request.clone();
        tokio::spawn(async move { broker.request_approval(request).await })
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        while broker.pending().await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(broker.respond("approval-forged", true).await.unwrap_err().code, SymbolErrorCode::AddressStale);
    broker.respond("approval-plan-a", true).await.unwrap();
    assert!(waiting.await.unwrap().unwrap());
    assert_eq!(broker.respond("approval-plan-a", true).await.unwrap_err().code, SymbolErrorCode::AddressStale);

    let expiring = SymbolApprovalBroker::new(Duration::from_millis(10));
    assert_eq!(expiring.request_approval(request).await.unwrap_err().code, SymbolErrorCode::RenameDenied);
}

#[tokio::test]
async fn protected_activation_record_restores_on_next_runtime_open() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("src/main.rs"), b"fn fixture_main() {}\n").unwrap();

    let first_sessions = Arc::new(FixtureSessions(AtomicUsize::new(0)));
    let first = base_builder()
        .symbol_session_provider(first_sessions)
        .symbol_trust_provider(Arc::new(Trusted))
        .symbol_approval_broker(Arc::new(SymbolApprovalBroker::default()))
        .symbol_artifact_provider(Arc::new(NoArtifacts))
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let project = first.open_project(workspace.path()).await.unwrap();
    project.symbols().activate(vec![LanguageKey::Rust]).await.unwrap();
    drop(project);
    drop(first);

    let restored_sessions = Arc::new(FixtureSessions(AtomicUsize::new(0)));
    let second = base_builder()
        .symbol_session_provider(restored_sessions.clone())
        .symbol_trust_provider(Arc::new(Trusted))
        .symbol_approval_broker(Arc::new(SymbolApprovalBroker::default()))
        .symbol_artifact_provider(Arc::new(NoArtifacts))
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let restored = second.open_project(workspace.path()).await.unwrap();
    assert!(restored.symbols().status().await.unwrap().enabled);
    assert_eq!(restored_sessions.0.load(Ordering::Acquire), 1);
    restored.symbols().deactivate().await.unwrap();
}
