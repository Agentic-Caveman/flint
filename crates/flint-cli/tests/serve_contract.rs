//! The CLI's serve wiring: `open_symbols_context` plus the protocol server
//! over a duplex transport. Full wire conformance lives in
//! flint-protocol's stdio contract; here we prove the CLI library path
//! reaches a live session.

use flint_symbols::framing::{decode_message, FramedReader};
use serde_json::json;
use tokio::io::AsyncWriteExt;

#[tokio::test]
async fn cli_context_serves_the_protocol_over_a_duplex() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    // JSON-mode context; the confirm callback must never fire for describe.
    let context = flint_cli::open_symbols_context(workspace.path(), state.path().to_path_buf(), true)
        .await
        .expect("context opens");
    let approvals: std::sync::Arc<dyn flint_symbols::SymbolApprovalControl> = context.broker;

    let (client_io, peer_io) = tokio::io::duplex(4096);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (peer_read, peer_write) = tokio::io::split(peer_io);
    let (_bridge, events) = flint_protocol::symbol_event_channel();
    let server = tokio::spawn(flint_protocol::serve(
        client_read,
        client_write,
        context.symbols,
        approvals,
        events,
    ));

    let mut reader = FramedReader::new(peer_read);
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "flintProtocolVersion": 1,
            "symbolProtocolVersion": 1,
            "symbolSchemaVersion": 1,
            "eventSchemaVersion": 1,
        }
    });
    let body = serde_json::to_vec(&request).unwrap();
    let mut writer = peer_write;
    writer
        .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
        .await
        .unwrap();
    writer.write_all(&body).await.unwrap();
    writer.flush().await.unwrap();

    let frame = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        reader.read_frame(),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    let response = decode_message(&frame).unwrap();
    assert_eq!(response["id"], 1);
    assert!(response.get("error").is_none(), "{response}");
    assert_eq!(
        response["result"]["symbols"]["available"], true,
        "the CLI-opened project exposes the symbol plane"
    );

    drop(writer);
    drop(reader);
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), server).await;
    assert!(outcome.is_ok(), "server shuts down on EOF");
}
