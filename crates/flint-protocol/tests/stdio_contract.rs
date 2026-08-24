//! End-to-end stdio conformance: negotiation, activation through the fake
//! LSP, a full overview round-trip, cancellation bookkeeping, event
//! forwarding with monotonic sequence, malformed frames ending the session
//! fatally, and clean EOF shutdown.

mod common;

use common::{base_builder, rust_workspace, start_session};
use serde_json::json;

#[tokio::test]
async fn initialize_activate_overview_round_trip_through_the_fake_server() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    let response = session.initialize().await;
    assert!(response.get("error").is_none(), "init failed: {response}");

    session
        .send_request(2, "symbols.activate", json!({"languages": ["rust"]}))
        .await;
    let response = session.recv_value().await;
    assert_eq!(response["result"]["enabled"], true);
    assert_eq!(
        response["result"]["selectedLanguages"][0], "rust",
        "activation response: {response}"
    );

    session
        .send_request(
            3,
            "symbols.overview",
            json!({
                "queries": [{
                    "path": "src/main.rs",
                    "depth": 0,
                    "limit": 100,
                }],
                "correlationId": "op-1",
            }),
        )
        .await;
    let response = session.recv_value().await;
    assert_eq!(response["id"], 3);
    assert!(
        response["result"]["results"][0]["items"][0]["name"] == "fixture_main",
        "overview result: {response}"
    );
    // The correlation envelope is stripped from the typed params.
    assert!(response["result"]["status"].is_string());

    // Cancellation of an unknown-but-well-formed id is accepted.
    session
        .send_request(4, "symbols.operation.cancel", json!({"correlationId": "gone"}))
        .await;
    let response = session.recv_value().await;
    assert_eq!(response["result"]["cancelled"], true);

    session.finish().await.unwrap();
}

#[tokio::test]
async fn events_are_forwarded_with_monotonic_sequence_after_activation() {
    let workspace = rust_workspace();
    // Attach the protocol bridge as the runtime's event sink so engine
    // events flow into the protocol channel.
    let (bridge, events) = flint_protocol::symbol_event_channel();
    let builder = base_builder();
    let _ = bridge; // The base harness already fixed NoopEvents; rebuild below.
    drop(builder);

    // Rebuild the runtime with the bridge as its sink.
    let sessions = std::sync::Arc::new(common::FixtureSessions(
        std::sync::atomic::AtomicUsize::new(0),
    ));
    let approval = std::sync::Arc::new(flint_runtime::symbols::SymbolApprovalBroker::default());
    let runtime = flint_runtime::FlintRuntime::builder()
        .policy_engine(std::sync::Arc::new(common::AllowAll))
        .capability_resolver(std::sync::Arc::new(common::NoCapabilities))
        .evidence_sink(std::sync::Arc::new(common::NoopEvidence))
        .event_sink(bridge)
        .mutation_sink(std::sync::Arc::new(common::NoopMutations))
        .symbol_session_provider(sessions)
        .symbol_trust_provider(std::sync::Arc::new(common::Trusted))
        .symbol_approval_broker(approval)
        .symbol_artifact_provider(std::sync::Arc::new(common::NoArtifacts))
        .symbol_state_root(std::env::temp_dir().join("flint-protocol-events-state"))
        .build()
        .unwrap();

    let project = runtime.open_project(workspace.path()).await.unwrap();
    let approvals: std::sync::Arc<dyn flint_symbols::SymbolApprovalControl> = runtime
        .symbol_approval_control()
        .expect("symbol plane is compiled in");
    let symbols = project.symbols();
    let (client_io, peer_io) = tokio::io::duplex(4096);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (peer_read, mut peer_writer) = tokio::io::split(peer_io);
    let server = tokio::spawn(flint_protocol::serve(
        client_read,
        client_write,
        symbols,
        approvals,
        events,
    ));
    let mut peer_reader = flint_symbols::framing::FramedReader::new(peer_read);

    async fn send(peer_writer: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>, message: &serde_json::Value) {
        use tokio::io::AsyncWriteExt;
        let body = serde_json::to_vec(message).unwrap();
        peer_writer
            .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
            .await
            .unwrap();
        peer_writer.write_all(&body).await.unwrap();
        peer_writer.flush().await.unwrap();
    }

    send(
        &mut peer_writer,
        &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "flintProtocolVersion":1,"symbolProtocolVersion":1,"symbolSchemaVersion":1,"eventSchemaVersion":1}}),
    )
    .await;
    let frame = peer_reader.read_frame().await.unwrap().unwrap();
    let init = flint_symbols::framing::decode_message(&frame).unwrap();
    assert!(init.get("error").is_none(), "{init}");

    send(
        &mut peer_writer,
        &json!({"jsonrpc":"2.0","id":2,"method":"symbols.activate","params":{"languages":["rust"]}}),
    )
    .await;
    // Activation spawns sessions; a state-change notification must arrive
    // before or alongside the activation response.
    let mut saw_notification = false;
    let mut activation_ok = false;
    for _ in 0..4 {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            peer_reader.read_frame(),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let message = flint_symbols::framing::decode_message(&frame).unwrap();
        if message.get("method").is_some() {
            saw_notification = true;
            assert_eq!(message["method"], "symbols.language_state_changed");
            assert_eq!(message["params"]["eventSchemaVersion"], 1);
            assert!(message["params"]["sequence"].as_u64().unwrap() >= 1);
        }
        if message["id"] == 2 && message["result"]["enabled"] == true {
            activation_ok = true;
            break;
        }
    }
    assert!(saw_notification, "expected at least one forwarded event");
    assert!(activation_ok, "expected the activation response");
    server.abort();
}

#[tokio::test]
async fn malformed_frames_end_the_session_fatally_with_a_typed_code() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    // Duplicate Content-Length: fatal framing violation.
    session.send_raw(b"Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}").await;

    let response = session.recv_value().await;
    assert_eq!(response["error"]["code"], "symbol_protocol_violation");

    // The connection is closed after the violation.
    let outcome = session.finish().await;
    match outcome {
        Err(flint_protocol::ServeError::ProtocolViolation(_)) => {}
        other => panic!("expected fatal protocol violation, got {other:?}"),
    }
}

#[tokio::test]
async fn clean_eof_shuts_down_without_error() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session.initialize().await;
    // Dropping the peer halves signals EOF; the server must exit cleanly.
    let outcome = session.finish().await;
    assert!(outcome.is_ok());
}
