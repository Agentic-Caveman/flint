//! Tool-surface conformance: newline escaping/purity, malformed-line
//! fatality, initialization gating, and typed tool-failure content.

mod common;

use common::{base_builder, rust_workspace, start_session};
use serde_json::json;

#[tokio::test]
async fn wire_preserves_multiple_messages_from_one_read_and_rejects_mid_line_eof() {
    use tokio::io::AsyncWriteExt;
    let (mut writer, reader) = tokio::io::duplex(4096);
    writer
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"a\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"b\"}\n")
        .await
        .unwrap();
    let mut reader = flint_mcp::wire::LineReader::new(reader);
    assert_eq!(reader.read_message().await.unwrap().unwrap()["id"], 1);
    assert_eq!(reader.read_message().await.unwrap().unwrap()["id"], 2);
    drop(writer);
    assert!(reader.read_message().await.unwrap().is_none());

    let (mut writer, reader) = tokio::io::duplex(64);
    writer.write_all(b"{\"jsonrpc\":\"2.0\"").await.unwrap();
    drop(writer);
    let error = flint_mcp::wire::LineReader::new(reader)
        .read_message()
        .await
        .unwrap_err();
    assert_eq!(error.code, flint_symbols::SymbolErrorCode::ProtocolViolation);
}

#[tokio::test]
async fn wire_rejects_line_and_json_depth_limits_before_dispatch() {
    let mut oversized = flint_mcp::wire::LineReader::new(tokio::io::repeat(b'a'));
    assert_eq!(
        oversized.read_message().await.unwrap_err().code,
        flint_symbols::SymbolErrorCode::ProtocolViolation
    );

    use tokio::io::AsyncWriteExt;
    let (mut writer, reader) = tokio::io::duplex(4096);
    let deep = format!("{}0{}\n", "[".repeat(140), "]".repeat(140));
    tokio::spawn(async move {
        writer.write_all(deep.as_bytes()).await.unwrap();
    });
    assert_eq!(
        flint_mcp::wire::LineReader::new(reader)
            .read_message()
            .await
            .unwrap_err()
            .code,
        flint_symbols::SymbolErrorCode::ProtocolViolation
    );
}

#[tokio::test]
async fn every_outbound_line_is_complete_json_with_no_embedded_newline() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    // A clientInfo containing a raw newline must arrive escaped inside one
    // line; the response round-trips without breaking framing.
    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2025-11-25","capabilities":{},
                      "clientInfo":{"name":"t\nwithnewline","version":"0"}}
        }))
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["result"]["protocolVersion"], "2025-11-25");
    session.finish().await.unwrap();
}

#[tokio::test]
async fn malformed_lines_are_fatal_violations() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session.send_raw(b"this is not json\n").await;
    let response = session.recv_any().await;
    assert_eq!(response["error"]["code"], -32700);
    drop(session);
}

#[tokio::test]
async fn calls_before_initialization_are_refused() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session
        .send_line(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["error"]["code"], -32002);
    session.finish().await.unwrap();
}

#[tokio::test]
async fn tool_failures_carry_typed_codes_instead_of_rpc_errors() {
    let workspace = rust_workspace();
    let state = tempfile::tempdir().unwrap();
    let runtime = base_builder()
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let project = runtime.open_project(workspace.path()).await.unwrap();
    project.symbols().activate(vec![flint_symbols::LanguageKey::Rust]).await.unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2025-11-25","capabilities":{},
                      "clientInfo":{"name":"t","version":"0"}}
        }))
        .await;
    session.recv_message().await;

    // Invalid arguments to a real tool: typed failure content, not -32602,
    // because the envelope itself was fine.
    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"get_symbols_overview","arguments":{"queries":[]}}
        }))
        .await;
    let response = session.recv_message().await;
    assert!(response.get("error").is_none(), "envelope was valid");
    assert_eq!(response["result"]["isError"], true);
    let code = response["result"]["structuredContent"]["code"]
        .as_str()
        .unwrap();
    assert!(code.starts_with("symbol_"), "typed code expected: {response}");

    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"get_symbols_overview","arguments":{
                "queries":[{"path":"src/main.rs","unexpected":true}]
            }}
        }))
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["result"]["structuredContent"]["code"], "symbol_request_invalid");

    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"find_references","arguments":{
                "queries":[{"target":{"symbolId":"sym_v1_forged"}}]
            }}
        }))
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["result"]["structuredContent"]["code"], "symbol_address_stale");

    session.finish().await.unwrap();
}
