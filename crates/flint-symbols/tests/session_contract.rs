use async_trait::async_trait;
use flint_core::{
    CanonicalProjectIdentity, FileEncoding, LineEnding, MutationKind, MutationPath,
    MutationSourceClass, WorkspaceMutationEventV2,
};
use flint_symbols::{
    decode_document, lsp_to_source_position, source_to_lsp_position, LanguageSessionState,
    LanguageKey, LanguageSession, LanguageSessionConfig, OperationKind, PositionEncoding,
    RestartBudget, ServerCapability, SessionServices, SessionStateMachine, SessionTimeouts,
    SpawnedSymbolProcess, SymbolCancellation, SymbolError, SymbolErrorCode,
    SymbolEvidenceSink, SymbolEventSink, SymbolOperationEvidence, SymbolProcessControl,
    SymbolProcessSpec, SymbolProcessSupervisor, SymbolRuntimeEvent, SymbolWorkspaceReader,
    VersionedFile,
};
use lsp_types::Position;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::DuplexStream;
use tokio::sync::Mutex;

#[test]
fn state_machine_accepts_only_normative_lifecycle_edges() {
    let mut state = SessionStateMachine::new();
    for next in [
        LanguageSessionState::Starting,
        LanguageSessionState::Initializing,
        LanguageSessionState::Indexing,
        LanguageSessionState::Ready,
        LanguageSessionState::Stopping,
        LanguageSessionState::Stopped,
    ] {
        state.transition(next).unwrap();
    }

    let error = state.transition(LanguageSessionState::Ready).unwrap_err();
    assert_eq!(error.code, SymbolErrorCode::ServerUnhealthy);

    let mut missing = SessionStateMachine::new();
    missing
        .transition(LanguageSessionState::ComponentMissing)
        .unwrap();
    missing.transition(LanguageSessionState::Installing).unwrap();
    missing.transition(LanguageSessionState::Starting).unwrap();
}

#[test]
fn restart_budget_allows_two_crashes_in_one_rolling_minute() {
    let mut budget = RestartBudget::default();
    assert_eq!(budget.record_crash(1_000), Some(Duration::from_secs(1)));
    assert_eq!(budget.record_crash(20_000), Some(Duration::from_secs(5)));
    assert_eq!(budget.record_crash(30_000), None);

    // The rolling window forgets old crashes.
    assert_eq!(budget.record_crash(62_000), Some(Duration::from_secs(5)));
    assert_eq!(budget.record_crash(91_000), Some(Duration::from_secs(5)));
    assert_eq!(budget.record_crash(92_000), None);
}

#[test]
fn versioned_bytes_preserve_encoding_line_endings_and_identity() {
    let file = VersionedFile::from_bytes(b"alpha\r\nbeta\r\n".to_vec(), Some("m1".into()));
    let decoded = decode_document(file).unwrap();
    assert_eq!(decoded.text, "alpha\r\nbeta\r\n");
    assert_eq!(decoded.identity.encoding, FileEncoding::Utf8);
    assert_eq!(decoded.identity.line_ending, LineEnding::Crlf);

    let bom = VersionedFile::from_bytes(
        [vec![0xef, 0xbb, 0xbf], "café".as_bytes().to_vec()].concat(),
        None,
    );
    assert_eq!(decode_document(bom).unwrap().identity.encoding, FileEncoding::Utf8Bom);

    let latin1 = VersionedFile::from_bytes(vec![b'c', b'a', b'f', 0xe9], None);
    let decoded = decode_document(latin1).unwrap();
    assert_eq!(decoded.text, "café");
    assert_eq!(decoded.identity.encoding, FileEncoding::Latin1);
}

#[test]
fn utf8_and_utf16_positions_convert_through_exact_text() {
    let text = "a🙂b\nsecond";
    let utf8 = lsp_to_source_position(text, Position::new(0, 5), PositionEncoding::Utf8).unwrap();
    let utf16 = lsp_to_source_position(text, Position::new(0, 3), PositionEncoding::Utf16).unwrap();
    assert_eq!(utf8, utf16);
    assert_eq!(utf8.line, 1);
    assert_eq!(utf8.column, 3);
    assert_eq!(
        source_to_lsp_position(text, utf8, PositionEncoding::Utf16).unwrap(),
        Position::new(0, 3)
    );

    let split_scalar = lsp_to_source_position(text, Position::new(0, 2), PositionEncoding::Utf16)
        .unwrap_err();
    assert_eq!(split_scalar.code, SymbolErrorCode::PositionInvalid);
}

#[derive(Default)]
struct RecordingHost {
    files: Mutex<BTreeMap<PathBuf, VersionedFile>>,
    events: Mutex<Vec<SymbolRuntimeEvent>>,
    evidence: Mutex<Vec<SymbolOperationEvidence>>,
    processes: Mutex<VecDeque<SpawnedSymbolProcess>>,
}

#[async_trait]
impl SymbolWorkspaceReader for RecordingHost {
    async fn read_versioned(&self, path: &Path) -> Result<VersionedFile, SymbolError> {
        self.files
            .lock()
            .await
            .get(path)
            .cloned()
            .ok_or_else(|| SymbolError::new(SymbolErrorCode::SourceUnreadable, "missing fixture file"))
    }
}

#[async_trait]
impl SymbolEventSink for RecordingHost {
    async fn emit(&self, event: SymbolRuntimeEvent) -> Result<(), SymbolError> {
        self.events.lock().await.push(event);
        Ok(())
    }
}

#[async_trait]
impl SymbolEvidenceSink for RecordingHost {
    async fn record(&self, evidence: SymbolOperationEvidence) -> Result<(), SymbolError> {
        self.evidence.lock().await.push(evidence);
        Ok(())
    }
}

#[async_trait]
impl SymbolProcessSupervisor for RecordingHost {
    async fn spawn_language_server(
        &self,
        _spec: &SymbolProcessSpec,
    ) -> Result<SpawnedSymbolProcess, SymbolError> {
        self.processes
            .lock()
            .await
            .pop_front()
            .ok_or_else(|| SymbolError::new(SymbolErrorCode::ServerStartFailed, "no fixture process"))
    }
}

struct CompletedControl;

#[async_trait]
impl SymbolProcessControl for CompletedControl {
    async fn wait(&self) -> Result<i32, SymbolError> {
        Ok(0)
    }

    async fn terminate(&self) -> Result<(), SymbolError> {
        Ok(())
    }
}

fn fixture_process() -> (SpawnedSymbolProcess, DuplexStream) {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (stdout, stdin) = tokio::io::split(client);
    let (stderr, stderr_writer) = tokio::io::duplex(64);
    drop(stderr_writer);
    (
        SpawnedSymbolProcess {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr: Box::new(stderr),
            control: Arc::new(CompletedControl),
        },
        server,
    )
}

async fn read_message(reader: &mut flint_symbols::framing::FramedReader<tokio::io::ReadHalf<DuplexStream>>) -> Value {
    let frame = reader.read_frame().await.unwrap().unwrap();
    flint_symbols::framing::decode_message(&frame).unwrap()
}

#[tokio::test]
async fn initialized_session_is_degraded_honestly_and_synchronizes_open_documents() {
    let host = Arc::new(RecordingHost::default());
    host.files.lock().await.insert(
        PathBuf::from("src/main.rs"),
        VersionedFile::from_bytes("fn main() { println!(\"🙂\"); }\r\n".as_bytes().to_vec(), Some("v1".into())),
    );
    let (process, server_io) = fixture_process();
    host.processes.lock().await.push_back(process);
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let server_seen = Arc::clone(&seen);
    let server = tokio::spawn(async move {
        let (read, mut write) = tokio::io::split(server_io);
        let mut reader = flint_symbols::framing::FramedReader::new(read);
        loop {
            let message = read_message(&mut reader).await;
            let method = message.get("method").and_then(Value::as_str).unwrap_or("");
            server_seen.lock().await.push(method.to_string());
            match method {
                "initialize" => {
                    assert_eq!(
                        message["params"]["capabilities"]["textDocument"]["documentSymbol"]
                            ["hierarchicalDocumentSymbolSupport"],
                        true
                    );
                    flint_symbols::framing::write_message(
                        &mut write,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": message["id"],
                            "result": {"capabilities": {
                                "documentSymbolProvider": true,
                                "referencesProvider": true,
                                "renameProvider": {"prepareProvider": true},
                                "positionEncoding": "utf-16"
                            }}
                        }),
                    )
                    .await
                    .unwrap();
                }
                "fixture/ping" => {
                    flint_symbols::framing::write_message(
                        &mut write,
                        &json!({"jsonrpc": "2.0", "id": message["id"], "result": "pong"}),
                    )
                    .await
                    .unwrap();
                }
                "shutdown" => {
                    flint_symbols::framing::write_message(
                        &mut write,
                        &json!({"jsonrpc": "2.0", "id": message["id"], "result": null}),
                    )
                    .await
                    .unwrap();
                }
                "exit" => break,
                _ => {}
            }
        }
    });

    let project = CanonicalProjectIdentity {
        schema_version: 1,
        project_id: "project-fixture".into(),
        canonical_root: PathBuf::from("C:/fixture"),
    };
    let services = SessionServices {
        process: host.clone(),
        workspace: host.clone(),
        events: host.clone(),
        evidence: host.clone(),
    };
    let mut session = LanguageSession::start(
        LanguageSessionConfig {
            project: project.clone(),
            language: LanguageKey::Rust,
            process: SymbolProcessSpec {
                executable: PathBuf::from("C:/managed/rust-analyzer.exe"),
                args: Vec::new(),
                working_directory: PathBuf::from("C:/fixture"),
                environment: BTreeMap::new(),
            },
            initialization_options: json!({}),
            required_capabilities: vec![ServerCapability::DocumentSymbols],
            optional_capabilities: vec![ServerCapability::WorkspaceSymbols],
            operation_id: "start-1".into(),
        },
        services,
        SessionTimeouts::test_defaults(),
    )
    .await
    .unwrap();

    assert_eq!(session.state(), LanguageSessionState::Degraded);
    assert_eq!(session.position_encoding(), PositionEncoding::Utf16);
    session.open_document(Path::new("src/main.rs")).await.unwrap();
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

    // Eight requests reach the server and exactly 64 more wait locally.
    let session = Arc::new(session);
    let mut cancellations = Vec::new();
    let mut requests = Vec::new();
    for _ in 0..72 {
        let cancellation = SymbolCancellation::new();
        cancellations.push(cancellation.clone());
        let session = Arc::clone(&session);
        requests.push(tokio::spawn(async move {
            session
                .request_read(OperationKind::Custom, "fixture/hold", json!({}), cancellation)
                .await
        }));
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if session.request_load() == (8, 64) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let overflow = session
        .request_read(
            OperationKind::Custom,
            "fixture/overflow",
            json!({}),
            SymbolCancellation::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(overflow.code, SymbolErrorCode::ServerBusy);
    for cancellation in cancellations {
        cancellation.cancel();
    }
    for request in requests {
        assert_eq!(request.await.unwrap().unwrap_err().code, SymbolErrorCode::RequestCancelled);
    }
    assert_eq!(
        seen.lock().await.iter().filter(|method| method.as_str() == "fixture/hold").count(),
        8
    );
    let mut session = Arc::try_unwrap(session).ok().unwrap();

    host.files.lock().await.insert(
        PathBuf::from("src/main.rs"),
        VersionedFile::from_bytes(b"fn main() {}\r\n".to_vec(), Some("v2".into())),
    );
    session
        .synchronize(&WorkspaceMutationEventV2 {
            schema_version: 2,
            project: project.clone(),
            epoch: 2,
            operation_id: "mutation-1".into(),
            source_class: MutationSourceClass::External,
            paths: vec![MutationPath {
                path: PathBuf::from("src/main.rs"),
                kind: MutationKind::Modified,
                before: None,
                after: None,
                renamed_from: None,
            }],
            transaction_id: None,
            complete: true,
        })
        .await
        .unwrap();
    session
        .synchronize(&WorkspaceMutationEventV2 {
            schema_version: 2,
            project,
            epoch: 3,
            operation_id: "coverage-gap".into(),
            source_class: MutationSourceClass::Watcher,
            paths: vec![MutationPath {
                path: PathBuf::from("src/main.rs"),
                kind: MutationKind::CoverageLost,
                before: None,
                after: None,
                renamed_from: None,
            }],
            transaction_id: None,
            complete: false,
        })
        .await
        .unwrap();
    session.shutdown().await.unwrap();
    server.await.unwrap();

    let seen = seen.lock().await;
    assert!(seen.windows(2).any(|pair| pair == ["initialize", "initialized"]));
    assert!(seen.iter().any(|method| method == "textDocument/didOpen"));
    assert!(seen.iter().any(|method| method == "textDocument/didChange"));
    assert!(seen.iter().any(|method| method == "textDocument/didClose"));
    assert!(host
        .evidence
        .lock()
        .await
        .iter()
        .any(|entry| entry.outcome == "stopped"));
}
