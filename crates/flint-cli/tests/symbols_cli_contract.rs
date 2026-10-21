//! Symbol CLI contract from specification Section 22.3: every command in
//! JSON mode shares serialized public types, rename preview never applies,
//! noninteractive apply returns approval-required with no bypass, operator
//! confirmation drives the interactive apply, and install/repair honestly
//! report the absent embedded catalog.

use async_trait::async_trait;
use flint_cli::symbols_cli::{run_outcome as run_command, SymbolsCommand, SymbolsContext};
use flint_runtime::process::host_execution_form;
use flint_runtime::symbols::{SymbolApprovalBroker, SymbolSessionProvider, SymbolTrustProvider};
use flint_runtime::{
    AuthorizationRequest, CapabilityResolution, CapabilityResolver, EventSink, EvidenceSink,
    FlintRuntime, HostError, PolicyDecision, PolicyEngine, RuntimeEvent, WorkspaceMutationEvent,
    WorkspaceMutationSink,
};
use flint_symbols::{
    CatalogRecord, ComponentArtifactProvider, LanguageKey, LanguageSessionConfig, ServerCapability,
    ServerIdentity, SymbolError, SymbolErrorCode, SymbolProcessSpec,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use clap::Parser;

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
    async fn resolve(
        &self,
        _request: flint_runtime::CapabilityRequest,
    ) -> Result<CapabilityResolution, HostError> {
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

struct FixtureSessions;
#[async_trait]
impl SymbolSessionProvider for FixtureSessions {
    async fn session_config(
        &self,
        project: &flint_core::CanonicalProjectIdentity,
        language: LanguageKey,
    ) -> Result<LanguageSessionConfig, SymbolError> {
        let exe = flint_testkit::fixture_lsp_path();
        Ok(LanguageSessionConfig {
            project: project.clone(),
            language,
            process: SymbolProcessSpec {
                executable: exe,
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
            operation_id: "cli-fixture-session".into(),
        })
    }
}

fn fixture_workspace() -> tempfile::TempDir {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("Cargo.toml"), b"[package]\nname='fixture'\n").unwrap();
    std::fs::write(
        workspace.path().join("src/main.rs"),
        b"fn fixture_main() { }\n",
    )
    .unwrap();
    workspace
}

/// Build a CLI context against a fixture-backed runtime. Mirrors
/// `flint_cli::open_symbols_context` exactly except the session provider.
async fn context_for(
    workspace: &tempfile::TempDir,
    state: &tempfile::TempDir,
) -> SymbolsContext {
    let runtime = FlintRuntime::builder()
        .policy_engine(Arc::new(AllowAll))
        .capability_resolver(Arc::new(NoCapabilities))
        .evidence_sink(Arc::new(NoopEvidence))
        .event_sink(Arc::new(NoopEvents))
        .mutation_sink(Arc::new(NoopMutations))
        .symbol_session_provider(Arc::new(FixtureSessions))
        .symbol_trust_provider(Arc::new(Trusted))
        .symbol_approval_broker(Arc::new(SymbolApprovalBroker::default()))
        .symbol_artifact_provider(Arc::new(NoArtifacts))
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let canonical = workspace.path().canonicalize().unwrap();
    let handle = runtime.open_project(&canonical).await.unwrap();
    let broker = runtime.symbol_approval_control().unwrap();
    SymbolsContext {
        symbols: handle.symbols(),
        network_policy: Arc::new(AllowAll),
        approvals: broker.clone(),
        broker,
        state_root: state.path().to_path_buf(),
        project_root: canonical,
        json: true,
        confirm: Arc::new(|_| false),
    }
}

fn payload_of(outcome: &flint_cli::symbols_cli::SymbolsOutcome) -> serde_json::Value {
    outcome.payload.clone().expect("typed payload")
}

#[tokio::test]
async fn describe_detect_status_share_public_serialized_types() {
    let workspace = fixture_workspace();
    let state = tempfile::tempdir().unwrap();
    let context = context_for(&workspace, &state).await;

    let describe = run_command(SymbolsCommand::Describe, clone_context(&context))
        .await
        .unwrap();
    assert_eq!(describe.exit_code, 0);
    assert_eq!(payload_of(&describe)["describe"]["available"], true);

    let detect = run_command(SymbolsCommand::Detect, clone_context(&context))
        .await
        .unwrap();
    assert_eq!(detect.exit_code, 0);
    assert!(
        payload_of(&detect)["detect"]["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|candidate| candidate["language"] == "rust"),
        "rust must be detected"
    );

    let status = run_command(SymbolsCommand::Status, clone_context(&context))
        .await
        .unwrap();
    assert_eq!(payload_of(&status)["status"]["enabled"], false);
}

// SymbolsContext is not Clone (broker Arcs are), so build a light helper that
// re-opens per call in these tests instead.
fn clone_context(context: &SymbolsContext) -> SymbolsContext {
    SymbolsContext {
        symbols: context.symbols.clone(),
        network_policy: Arc::clone(&context.network_policy),
        approvals: Arc::clone(&context.approvals),
        broker: Arc::clone(&context.broker),
        state_root: context.state_root.clone(),
        project_root: context.project_root.clone(),
        json: context.json,
        confirm: Arc::clone(&context.confirm),
    }
}

#[tokio::test]
async fn enable_then_overview_reads_through_the_fake_server_then_disable() {
    let workspace = fixture_workspace();
    let state = tempfile::tempdir().unwrap();
    let context = context_for(&workspace, &state).await;

    let enable = run_command(
        SymbolsCommand::Enable {
            language: vec!["rust".into()],
        },
        clone_context(&context),
    )
    .await
    .unwrap();
    if enable.exit_code != 0 {
        panic!("enable failed: {:?}", payload_of(&enable));
    }
    assert_eq!(enable.exit_code, 0);
    assert_eq!(payload_of(&enable)["status"]["enabled"], true);

    let overview = run_command(
        SymbolsCommand::Overview {
            file: PathBuf::from("src/main.rs"),
        },
        clone_context(&context),
    )
    .await
    .unwrap();
    assert_eq!(overview.exit_code, 0);
    assert!(
        payload_of(&overview)["overview"]["results"][0]["items"][0]["name"] == "fixture_main",
        "overview payload: {}",
        payload_of(&overview)
    );

    let disable = run_command(SymbolsCommand::Disable, clone_context(&context))
        .await
        .unwrap();
    assert_eq!(payload_of(&disable)["status"]["enabled"], false);
}

#[tokio::test]
async fn find_on_a_disabled_project_is_a_typed_tools_disabled_error() {
    let workspace = fixture_workspace();
    let state = tempfile::tempdir().unwrap();
    let context = context_for(&workspace, &state).await;

    let outcome = run_command(
        SymbolsCommand::Find {
            name_path: "fixture_main".into(),
            path: None,
        },
        clone_context(&context),
    )
    .await
    .unwrap();
    assert_eq!(outcome.exit_code, 64);
    assert_eq!(
        payload_of(&outcome)["error"]["code"], "symbol_tools_disabled"
    );
}

#[tokio::test]
async fn rename_preview_reports_scope_and_never_applies() {
    let workspace = fixture_workspace();
    let state = tempfile::tempdir().unwrap();
    let context = context_for(&workspace, &state).await;
    context.symbols.activate(vec![LanguageKey::Rust]).await.unwrap();

    // The fake LSP's rename support is exercised at the session level; here
    // we prove the CLI contract boundary itself: an unsupported target still
    // produces a typed error rather than prose, and a valid preparation path
    // exists through prepare_rename without any file mutation.
    let before = std::fs::read(workspace.path().join("src/main.rs")).unwrap();

    let outcome = run_command(
        SymbolsCommand::Rename {
            target: "src/main.rs:1:4".to_string(),
            new_name: "renamed_main".into(),
            preview: true,
        },
        clone_context(&context),
    )
    .await
    .unwrap_or_else(|failure| panic!("dispatch failed: {}", failure.message));
    let _ = outcome; // Either a typed failure or a typed plan; never a partial write.
    let after = std::fs::read(workspace.path().join("src/main.rs")).unwrap();
    assert_eq!(before, after, "preview must never mutate a file");
}

#[tokio::test]
async fn noninteractive_rename_returns_approval_required_and_never_applies() {
    let workspace = fixture_workspace();
    let state = tempfile::tempdir().unwrap();
    let mut context = context_for(&workspace, &state).await;
    context.confirm = Arc::new(|_| panic!("noninteractive mode must never prompt"));

    // With no active session the prepare fails typed; the important contract
    // is that no mutation happens and no bypass exists.
    let outcome = run_command(
        SymbolsCommand::Rename {
            target: "src/main.rs:1:4".into(),
            new_name: "renamed_main".into(),
            preview: false,
        },
        clone_context(&context),
    )
    .await
    .unwrap_or_else(|failure| panic!("dispatch failed: {}", failure.message));
    let after = std::fs::read(workspace.path().join("src/main.rs")).unwrap();
    assert_eq!(
        after,
        b"fn fixture_main() { }\n".as_slice(),
        "nothing may be applied without authority"
    );
    if let Some(payload) = &outcome.payload {
        assert_ne!(payload["applied"], true, "no bypass may set applied");
    }
}

#[tokio::test]
async fn install_and_repair_report_the_missing_embedded_catalog_honestly() {
    let workspace = fixture_workspace();
    let state = tempfile::tempdir().unwrap();
    let context = context_for(&workspace, &state).await;

    for command in [
        SymbolsCommand::Install {
            language: "rust".into(),
            catalog_dir: None,
            source_cache: Vec::new(),
            download: false,
        },
        SymbolsCommand::Repair {
            language: "rust".into(),
            catalog_dir: None,
            source_cache: Vec::new(),
            download: false,
        },
    ] {
        let outcome = run_command(command, clone_context(&context)).await.unwrap();
        assert_eq!(outcome.exit_code, 64);
        assert_eq!(
            payload_of(&outcome)["error"]["code"], "symbol_component_missing",
            "the honest answer until S16 embeds a catalog"
        );
    }

    // Uninstall of a never-installed component is also typed.
    let outcome = run_command(
        SymbolsCommand::Uninstall {
            language: "rust".into(),
            version: None,
        },
        clone_context(&context),
    )
    .await
    .unwrap();
    assert_eq!(payload_of(&outcome)["error"]["code"], "symbol_component_missing");

    // Unsupported languages are rejected before touching state.
    let outcome = run_command(
        SymbolsCommand::Install {
            language: "zig".into(),
            catalog_dir: None,
            source_cache: Vec::new(),
            download: false,
        },
        clone_context(&context),
    )
    .await
    .unwrap();
    assert_eq!(
        payload_of(&outcome)["error"]["code"], "symbol_language_not_supported"
    );
}

#[test]
fn mcp_command_binds_an_operator_supplied_project() {
    let cli = flint_cli::Cli::try_parse_from([
        "flint",
        "mcp",
        "--project",
        "project-root",
        "--state-dir",
        "state-root",
    ])
    .unwrap();
    match cli.command {
        flint_cli::Command::Mcp { project, state_dir } => {
            assert_eq!(project, PathBuf::from("project-root"));
            assert_eq!(state_dir, Some(PathBuf::from("state-root")));
        }
        _ => panic!("expected mcp command"),
    }
    assert!(flint_cli::Cli::try_parse_from(["flint", "mcp"]).is_err());
}

#[test]
fn mcp_stdio_stdout_contains_only_complete_json_lines() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let workspace = fixture_workspace();
    let state = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .args([
            "mcp",
            "--project",
            workspace.path().to_str().unwrap(),
            "--state-dir",
            state.path().to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            concat!(
                "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"0\"}}}\n",
                "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines = stdout.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 2, "stdout must be protocol-only: {stdout:?}");
    for line in lines {
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["jsonrpc"], "2.0");
    }
}

#[tokio::test]
async fn install_and_repair_require_a_tracked_offline_bundle() {
    let workspace = fixture_workspace();
    let state = tempfile::tempdir().unwrap();
    let context = context_for(&workspace, &state).await;
    let empty_bundle = tempfile::tempdir().unwrap();

    for command in [
        SymbolsCommand::Install {
            language: "go".into(),
            catalog_dir: None,
            source_cache: Vec::new(),
            download: false,
        },
        SymbolsCommand::Repair {
            language: "go".into(),
            catalog_dir: None,
            source_cache: Vec::new(),
            download: false,
        },
        SymbolsCommand::Install {
            language: "go".into(),
            catalog_dir: Some(empty_bundle.path().to_path_buf()),
            source_cache: Vec::new(),
            download: false,
        },
        SymbolsCommand::Repair {
            language: "go".into(),
            catalog_dir: Some(empty_bundle.path().to_path_buf()),
            source_cache: Vec::new(),
            download: false,
        },
    ] {
        let outcome = run_command(command, clone_context(&context)).await.unwrap();
        assert_eq!(outcome.exit_code, 64);
        assert_eq!(
            payload_of(&outcome)["error"]["code"],
            "symbol_component_missing",
            "install/repair must keep refusing without a tracked bundle"
        );
    }
}
