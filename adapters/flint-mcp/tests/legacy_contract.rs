//! Legacy `2025-11-25` profile: connection-pinned initialize, list/call,
//! cancellation, and clean EOF shutdown.

mod common;

use common::{base_builder, rust_workspace, start_session};
use serde_json::json;

fn initialize(id: u64) -> serde_json::Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {"listChanged": true}},
            "clientInfo": {"name": "legacy-client", "version": "0"},
        }
    })
}

#[tokio::test]
async fn legacy_initialize_pins_profile_and_lists_tools_when_ready() {
    let workspace = rust_workspace();
    let state = tempfile::tempdir().unwrap();
    let runtime = base_builder()
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let project = runtime.open_project(workspace.path()).await.unwrap();
    project.symbols().activate(vec![flint_symbols::LanguageKey::Rust]).await.unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session.send_value(&initialize(1)).await;
    let response = session.recv_message().await;
    assert_eq!(response["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(response["result"]["serverInfo"]["name"], "flint-mcp");

    session
        .send_line(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;

    session
        .send_line(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["result"]["tools"].as_array().unwrap().len(), 4);

    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"get_symbols_overview","arguments":{"queries":[{"path":"src/main.rs"}]}}
        }))
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["result"]["isError"], false, "{response}");
    assert_eq!(
        response["result"]["structuredContent"]["results"][0]["items"][0]["name"],
        "fixture_main"
    );

    session.finish().await.unwrap();
}

#[tokio::test]
async fn wrong_protocol_version_is_a_typed_error_not_a_fallback() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2024-01-01","capabilities":{},
                      "clientInfo":{"name":"t","version":"0"}}
        }))
        .await;
    let response = session.recv_any().await;
    assert!(response.get("error").is_some());
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unsupported protocolVersion")
    );
}

#[tokio::test]
async fn cancellation_reaches_the_in_flight_operation() {
    let workspace = rust_workspace();
    let state = tempfile::tempdir().unwrap();
    let runtime = base_builder()
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let project = runtime.open_project(workspace.path()).await.unwrap();
    project.symbols().activate(vec![flint_symbols::LanguageKey::Rust]).await.unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session.send_value(&initialize(1)).await;
    session.recv_message().await;

    // Start a call, then cancel its request id.
    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":7,"method":"tools/call",
            "params":{"name":"find_symbol",
                      "arguments":{"queries":[{"namePath":"slow"}]}}
        }))
        .await;
    session
        .send_line(&json!({
            "jsonrpc":"2.0","method":"notifications/cancelled",
            "params":{"requestId":7}
        }))
        .await;
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        session.recv_message(),
    )
    .await
    .expect("call resolves");
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert_eq!(
        response["result"]["structuredContent"]["code"],
        "symbol_request_cancelled"
    );

    session.finish().await.unwrap();
}

#[tokio::test]
async fn forged_tool_names_and_unknown_methods_are_envelope_faults() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session.send_value(&initialize(1)).await;
    session.recv_message().await;

    // Forged authority tool: envelope fault, never a tool result.
    session
        .send_line(&json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"flint.enable_symbols","arguments":{}}
        }))
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["error"]["code"], -32602);

    // Unknown method (resources are explicitly out of scope).
    session
        .send_line(&json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}))
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["error"]["code"], -32601);

    session.finish().await.unwrap();
}

#[tokio::test]
async fn in_flight_bound_rejects_the_ninth_call_without_evicting_eight() {
    let workspace = rust_workspace();
    let state = tempfile::tempdir().unwrap();
    let runtime = base_builder()
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let project = runtime.open_project(workspace.path()).await.unwrap();
    project.symbols().activate(vec![flint_symbols::LanguageKey::Rust]).await.unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;
    session.send_value(&initialize(1)).await;
    session.recv_message().await;

    for id in 10..=18u64 {
        session
            .send_line(&json!({
                "jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":"find_symbol","arguments":{"queries":[{"namePath":"slow"}]}}
            }))
            .await;
    }
    let busy = tokio::time::timeout(std::time::Duration::from_secs(2), session.recv_message())
        .await
        .unwrap();
    assert_eq!(busy["id"], 18);
    assert_eq!(busy["error"]["code"], -32000);

    for id in 10..18u64 {
        session
            .send_line(&json!({
                "jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}
            }))
            .await;
    }
    for _ in 0..8 {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            session.recv_message(),
        )
        .await
        .unwrap();
        assert_eq!(response["result"]["isError"], true);
    }
    session.finish().await.unwrap();
}
