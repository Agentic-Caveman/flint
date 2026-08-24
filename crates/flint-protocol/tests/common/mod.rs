//! Shared harness for protocol contract tests: the same host wiring the
//! S12 runtime tests use, plus a duplex-bound protocol server.

#![allow(dead_code)]

use async_trait::async_trait;
use flint_protocol::{serve, ServerContext};
use flint_runtime::process::host_execution_form;
use flint_runtime::symbols::{SymbolApprovalBroker, SymbolSessionProvider, SymbolTrustProvider};
use flint_runtime::{
    AuthorizationRequest, CapabilityResolution, CapabilityResolver, EventSink, EvidenceSink,
    FlintRuntime, HostError, PolicyDecision, PolicyEngine, RuntimeEvent, WorkspaceMutationEvent,
    WorkspaceMutationSink,
};
use flint_symbols::framing::{decode_message, FramedReader};
use flint_symbols::{
    CatalogRecord, ComponentArtifactProvider, LanguageKey, LanguageSessionConfig, ServerCapability,
    ServerIdentity, SymbolApprovalControl, SymbolApprovalRequester, SymbolError, SymbolErrorCode,
    SymbolProcessSpec,
};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use flint_core::CanonicalProjectIdentity;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

pub struct AllowAll;
#[async_trait]
impl PolicyEngine for AllowAll {
    async fn evaluate(&self, _request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        Ok(PolicyDecision::Allow)
    }
}

pub struct NoCapabilities;
#[async_trait]
impl CapabilityResolver for NoCapabilities {
    async fn resolve(
        &self,
        _request: flint_runtime::CapabilityRequest,
    ) -> Result<CapabilityResolution, HostError> {
        Ok(CapabilityResolution::Unknown)
    }
}

pub struct NoopEvidence;
#[async_trait]
impl EvidenceSink for NoopEvidence {
    async fn append(&self, _event: flint_runtime::evidence::EvidenceEvent) -> Result<(), HostError> {
        Ok(())
    }
}

pub struct NoopEvents;
#[async_trait]
impl EventSink for NoopEvents {
    async fn emit(&self, _event: RuntimeEvent) -> Result<(), HostError> {
        Ok(())
    }
}

pub struct NoopMutations;
#[async_trait]
impl WorkspaceMutationSink for NoopMutations {
    async fn append(&self, event: WorkspaceMutationEvent) -> Result<(), HostError> {
        let _ = event;
        Ok(())
    }
}

pub struct NoArtifacts;
#[async_trait]
impl ComponentArtifactProvider for NoArtifacts {
    async fn fetch_manifest(&self, _record: &CatalogRecord) -> Result<Vec<u8>, SymbolError> {
        Err(SymbolError::new(SymbolErrorCode::ComponentMissing, "not used"))
    }
    async fn fetch_artifact(&self, _record: &CatalogRecord) -> Result<Vec<u8>, SymbolError> {
        Err(SymbolError::new(SymbolErrorCode::ComponentMissing, "not used"))
    }
}

pub struct Trusted;
#[async_trait]
impl SymbolTrustProvider for Trusted {
    async fn is_trusted(&self, _project: &CanonicalProjectIdentity) -> bool {
        true
    }
}

/// Resolve the fake-LSP fixture binary. `CARGO_BIN_EXE_*` is only defined
/// inside flint-testkit's own targets, so fall back to the workspace target
/// directory, building the fixture once if it is missing.
pub fn fixture_lsp_path() -> PathBuf {
    use std::path::PathBuf;
    let mut path = PathBuf::from(std::env::var("CARGO_BIN_EXE_flint-fixture-lsp").unwrap_or_default());
    if path.exists() {
        return path;
    }
    let mut target = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    target.pop();
    target.pop();
    target.push("target");
    target.push("debug");
    #[cfg(windows)]
    {
        path = target.join("flint-fixture-lsp.exe");
    }
    #[cfg(not(windows))]
    {
        path = target.join("flint-fixture-lsp");
    }
    if !path.exists() {
        let status = std::process::Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
            .args(["build", "--offline", "--locked", "-p", "flint-testkit", "--bin", "flint-fixture-lsp"])
            .current_dir(target.parent().and_then(Path::parent).unwrap_or(Path::new(".")))
            .status()
            .expect("build fake LSP fixture");
        assert!(status.success(), "failed to build flint-fixture-lsp");
    }
    path
}

pub struct FixtureSessions(pub std::sync::atomic::AtomicUsize);
#[async_trait]
impl SymbolSessionProvider for FixtureSessions {
    async fn session_config(
        &self,
        project: &CanonicalProjectIdentity,
        language: LanguageKey,
    ) -> Result<LanguageSessionConfig, SymbolError> {
        use std::sync::atomic::Ordering;
        self.0.fetch_add(1, Ordering::AcqRel);
        Ok(LanguageSessionConfig {
            project: project.clone(),
            language,
            process: SymbolProcessSpec {
                executable: fixture_lsp_path(),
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
            operation_id: "protocol-fixture-session".into(),
        })
    }
}

pub fn base_builder() -> flint_runtime::FlintRuntimeBuilder {
    FlintRuntime::builder()
        .policy_engine(Arc::new(AllowAll))
        .capability_resolver(Arc::new(NoCapabilities))
        .evidence_sink(Arc::new(NoopEvidence))
        .event_sink(Arc::new(NoopEvents))
        .mutation_sink(Arc::new(NoopMutations))
        .symbol_session_provider(Arc::new(FixtureSessions(std::sync::atomic::AtomicUsize::new(0))))
        .symbol_trust_provider(Arc::new(Trusted))
        .symbol_approval_broker(Arc::new(SymbolApprovalBroker::default()))
        .symbol_artifact_provider(Arc::new(NoArtifacts))
        .symbol_state_root(Path::new(&std::env::temp_dir()).join("flint-protocol-test-state"))
}

/// A rust workspace whose symbols the fake LSP can report.
pub fn rust_workspace() -> tempfile::TempDir {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("Cargo.toml"), b"[package]\nname='fixture'\n").unwrap();
    std::fs::write(
        workspace.path().join("src/main.rs"),
        b"fn fixture_main() {}\n",
    )
    .unwrap();
    workspace
}

/// One live protocol session bound to a duplex pair.
pub struct TestSession {
    pub peer_reader: FramedReader<ReadHalf<DuplexStream>>,
    pub peer_writer: WriteHalf<DuplexStream>,
    pub server: tokio::task::JoinHandle<Result<(), flint_protocol::ServeError>>,
}

pub async fn start_session(runtime: &FlintRuntime, workspace: &Path) -> TestSession {
    let project = runtime.open_project(workspace).await.unwrap();
    let approvals: std::sync::Arc<dyn SymbolApprovalControl> = runtime
        .symbol_approval_control()
        .expect("symbol plane is compiled in");
    let (_event_sink, events) = if true {
        // Use the protocol bridge so events flow as serialized payloads.
        flint_protocol::symbol_event_channel()
    } else {
        unreachable!()
    };
    // The bridge sink is not attached to this runtime's builder here (the
    // builder already took NoopEvents); attach by wrapping: simplest is to
    // serve with an empty channel for tests that do not assert events.
    let symbols = project.symbols();
    let (client_io, peer_io) = tokio::io::duplex(4096);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (peer_read, peer_writer) = tokio::io::split(peer_io);
    let server = tokio::spawn(serve(
        client_read,
        client_write,
        symbols,
        approvals,
        events,
    ));
    TestSession {
        peer_reader: FramedReader::new(peer_read),
        peer_writer,
        server,
    }
}

impl TestSession {
    pub async fn send_raw(&mut self, bytes: &[u8]) {
        use tokio::io::AsyncWriteExt;
        self.peer_writer.write_all(bytes).await.unwrap();
        self.peer_writer.flush().await.unwrap();
    }

    pub async fn send_request(&mut self, id: u64, method: &str, params: Value) {
        let message = serde_json::json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params
        });
        self.send_value(&message).await;
    }

    pub async fn send_value(&mut self, message: &Value) {
        let body = serde_json::to_vec(message).unwrap();
        self.send_raw(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
            .await;
        self.send_raw(&body).await;
    }

    /// Reads one framed inbound message (response or notification).
    pub async fn recv_value(&mut self) -> Value {
        let frame = self
            .peer_reader
            .read_frame()
            .await
            .expect("well-formed frame")
            .expect("a present frame");
        decode_message(&frame).expect("valid JSON")
    }

    /// Sends the valid initialize request and returns the response.
    pub async fn initialize(&mut self) -> Value {
        self.send_request(
            1,
            "initialize",
            serde_json::json!({
                "flintProtocolVersion": 1,
                "symbolProtocolVersion": 1,
                "symbolSchemaVersion": 1,
                "eventSchemaVersion": 1,
            }),
        )
        .await;
        self.recv_value().await
    }

    pub async fn finish(self) -> Result<(), flint_protocol::ServeError> {
        drop(self.peer_writer);
        drop(self.peer_reader);
        self.server.await.unwrap()
    }
}

/// Pending-request queue used when interleaving sends and receives.
pub type Received = VecDeque<Value>;

// Keep unused imports meaningful for future variants of this harness.
#[allow(unused_imports)]
use SymbolApprovalControl as _SymbolApprovalControlKeep;
#[allow(unused_imports)]
use SymbolApprovalRequester as _SymbolApprovalRequesterKeep;

pub type ServerContextAlias = ServerContext;
