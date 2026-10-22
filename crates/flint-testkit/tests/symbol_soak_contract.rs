//! F06 reliability soak (specification Sections 7, 15.6 and 24.1).
//!
//! Repeated start/crash/shutdown cycles against the deterministic fake LSP,
//! asserting that every cycle reaches `Stopped` and that no fixture process
//! survives the run.
//!
//! The orphan check is self-verified: the test first proves the detector can
//! see a live fixture process, so a zero at the end is evidence rather than a
//! detector that silently finds nothing.
//!
//! Cancellation is covered at the process level by
//! `flint-testkit/tests/owned_process_contract.rs`
//! (`run_cancel_terminates_a_long_lived_child`); this fixture adds the
//! repeated session-lifecycle dimension on top.
//!
//! Run:
//!   cargo test -p flint-testkit --test symbol_soak_contract -- --test-threads=1
use async_trait::async_trait;
use flint_core::CanonicalProjectIdentity;
use flint_runtime::process::host_execution_form;
use flint_runtime::symbol_host::RuntimeSymbolProcessSupervisor;
use flint_symbols::{
    BatchStatus, LanguageKey, LanguageSession, LanguageSessionConfig, LanguageSessionState,
    OperationKind, OverviewQuery, OverviewRequest, ServerCapability, SessionServices,
    SessionTimeouts, SpawnedSymbolProcess, SymbolCancellation, SymbolError, SymbolErrorCode,
    SymbolEventSink, SymbolEvidenceSink, SymbolOperationEvidence, SymbolProcessSpec,
    SymbolProcessSupervisor, SymbolRuntimeEvent, SymbolToolEngine, SymbolWorkspaceReader,
    VersionedFile,
};
use flint_testkit::fixture_lsp;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Cycles per lifecycle pattern. Enough to expose accumulation without making
/// the gate slow.
const CYCLES: usize = 20;

/// The orphan check asserts a property of the whole process table, so the two
/// tests in this binary must not overlap. The sibling test holds a live
/// fixture for its whole run, which would otherwise be counted into this
/// test's baseline and make the vacuity check fail for the wrong reason.
static FIXTURE_TABLE: std::sync::LazyLock<Mutex<()>> =
    std::sync::LazyLock::new(|| Mutex::new(()));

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
        self.files.lock().await.get(path).cloned().ok_or_else(|| {
            SymbolError::new(SymbolErrorCode::SourceUnreadable, "fixture file missing")
        })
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
                project_id: "soak-fixture".into(),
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
            operation_id: "soak-start".into(),
        },
        services,
        timeouts,
    )
    .await?;
    Ok((workspace, session))
}

/// Count live fixture server processes for this platform, plus a short
/// description of what the detector actually observed. The description is
/// only used in failure messages: if the detector ever goes blind, the log
/// must say why rather than only that the count was zero.
#[cfg(windows)]
fn fixture_processes_probe() -> (usize, String) {
    let output = std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq flint-fixture-lsp.exe", "/NH"])
        .output();
    match output {
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let count = text
                .lines()
                .filter(|line| line.to_ascii_lowercase().contains("flint-fixture-lsp"))
                .count();
            (
                count,
                format!(
                    "tasklist exit {:?}, {} byte(s) of output",
                    output.status.code(),
                    text.len()
                ),
            )
        }
        Err(error) => (0, format!("tasklist could not run: {error}")),
    }
}

#[cfg(unix)]
fn fixture_processes_probe() -> (usize, String) {
    let output = std::process::Command::new("pgrep")
        .args(["-fc", "flint-fixture-lsp"])
        .output();
    match output {
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let count = text.trim().parse().unwrap_or(0);
            (
                count,
                format!("pgrep exit {:?}, output {text:?}", output.status.code()),
            )
        }
        Err(error) => (0, format!("pgrep could not run: {error}")),
    }
}

fn fixture_processes() -> usize {
    fixture_processes_probe().0
}

async fn ping(session: &mut LanguageSession) {
    let pong = session
        .request_read(
            OperationKind::Custom,
            "fixture/ping",
            json!({}),
            SymbolCancellation::new(),
        )
        .await
        .expect("fixture ping");
    assert_eq!(pong, json!("pong"));
}

#[tokio::test]
async fn repeated_start_crash_and_shutdown_cycles_leave_no_orphans() {
    let _table = FIXTURE_TABLE.lock().await;
    let baseline = fixture_processes();
    let started = Instant::now();

    // --- Cycle A: start, serve, shut down. -----------------------------------
    for cycle in 0..CYCLES {
        let (_workspace, mut session) = start_fixture("normal", SessionTimeouts::test_defaults())
            .await
            .unwrap_or_else(|error| panic!("cycle {cycle} start failed: {error:?}"));
        assert_eq!(
            session.state(),
            LanguageSessionState::Ready,
            "cycle {cycle} did not reach Ready"
        );
        ping(&mut session).await;

        // The detector must be able to see this live server, otherwise the
        // final zero would prove nothing.
        if cycle == 0 {
            let (observed, detail) = fixture_processes_probe();
            assert!(
                observed > baseline,
                "orphan detector cannot see a live fixture process; the leak check would be \
                 vacuous (baseline {baseline}, observed {observed}, detector: {detail})"
            );
        }

        session.shutdown().await.expect("shutdown");
        assert_eq!(
            session.state(),
            LanguageSessionState::Stopped,
            "cycle {cycle} did not reach Stopped"
        );
    }

    // --- Cycle B: start, crash-restart, serve, shut down. -------------------
    for cycle in 0..CYCLES {
        let (_workspace, session) = start_fixture("normal", SessionTimeouts::test_defaults())
            .await
            .unwrap_or_else(|error| panic!("restart cycle {cycle} start failed: {error:?}"));
        let mut restarted = session
            .restart_after_crash(1_000, "soak crash")
            .await
            .unwrap_or_else(|error| panic!("restart cycle {cycle} failed: {error:?}"));
        assert_eq!(
            restarted.generation(),
            2,
            "restart cycle {cycle} did not mint a new generation"
        );
        ping(&mut restarted).await;
        restarted.shutdown().await.expect("shutdown after restart");
        assert_eq!(restarted.state(), LanguageSessionState::Stopped);
    }

    // --- Cycle C: start, hung shutdown, forced termination. -----------------
    let hung_timeouts = SessionTimeouts {
        spawn: Duration::from_secs(2),
        initialize: Duration::from_secs(2),
        shutdown_request: Duration::from_millis(50),
        exit_wait: Duration::from_millis(50),
    };
    for cycle in 0..CYCLES {
        let (_workspace, mut session) = start_fixture("hung-shutdown", hung_timeouts)
            .await
            .unwrap_or_else(|error| panic!("hung cycle {cycle} start failed: {error:?}"));
        let cycle_started = Instant::now();
        session.shutdown().await.expect("forced shutdown");
        assert_eq!(
            session.state(),
            LanguageSessionState::Stopped,
            "hung cycle {cycle} did not reach Stopped"
        );
        assert!(
            cycle_started.elapsed() < Duration::from_secs(2),
            "hung cycle {cycle} exceeded the shutdown budget: {:?}",
            cycle_started.elapsed()
        );
    }

    // --- Orphan check. ------------------------------------------------------
    // Give the OS a moment to reap the last process.
    let mut remaining = fixture_processes();
    for _ in 0..40 {
        if remaining <= baseline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        remaining = fixture_processes();
    }
    assert!(
        remaining <= baseline,
        "{} fixture process(es) survived {} cycles (baseline {baseline})",
        remaining.saturating_sub(baseline),
        CYCLES * 3
    );

    let elapsed = started.elapsed();
    eprintln!(
        "soak: {} cycles ({} start/serve/shutdown, {} crash-restart, {} hung-shutdown) in {:.1}s; orphan baseline {baseline}, remaining {remaining}",
        CYCLES * 3,
        CYCLES,
        CYCLES,
        CYCLES,
        elapsed.as_secs_f64()
    );
    assert!(
        elapsed < Duration::from_secs(300),
        "soak took {elapsed:?}; cycles are accumulating cost"
    );
}

#[tokio::test]
async fn repeated_reads_through_one_session_stay_bounded() {
    // A single long-lived session must keep serving reads without growth in
    // result shape or state. This complements the cycle soak: that one proves
    // teardown, this one proves a live session does not degrade.
    let _table = FIXTURE_TABLE.lock().await;
    let (_workspace, mut session) = start_fixture("normal", SessionTimeouts::test_defaults())
        .await
        .expect("start");
    let mut tools = SymbolToolEngine::new();
    for round in 0..200u32 {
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
        assert_eq!(
            result.status,
            BatchStatus::Success,
            "round {round} failed: {result:?}"
        );
        assert_eq!(
            result.results[0].items.len(),
            1,
            "round {round} changed the result shape"
        );
        assert_eq!(result.results[0].items[0].name, "fixture_main");
    }
    session.shutdown().await.expect("shutdown");
    assert_eq!(session.state(), LanguageSessionState::Stopped);
    eprintln!("soak: 200 sequential reads on one session stayed bounded");
}
