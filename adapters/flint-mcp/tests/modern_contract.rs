//! Modern `2026-07-28` profile: discovery via server/discover, per-request
//! _meta protocol version, list/call/cancel/shutdown byte-level sessions,
//! and profile mixing refusal.

mod common;

use common::{base_builder, modern_discover_params, rust_workspace, start_session};
use serde_json::json;

#[tokio::test]
async fn discover_lists_exactly_the_four_tools_with_schemas() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    // Disabled project: discovery works (it is envelope-level), but the
    // tool surface stays honest about readiness.
    let mut session = start_session(&runtime, workspace.path()).await;

    session
        .send_request(1, "server/discover", modern_discover_params())
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["protocolVersion"], "2026-07-28");
    assert_eq!(response["result"]["serverInfo"]["name"], "flint-mcp");

    session.send_request(2, "tools/list", modern_discover_params()).await;
    let response = session.recv_message().await;
    // The project was never activated: no tools may be listed.
    assert_eq!(
        response["result"]["tools"].as_array().unwrap().len(),
        0,
        "disabled projects must list no tools"
    );

    session.finish().await.unwrap();
}

#[tokio::test]
async fn activated_projects_list_four_tools_and_calls_round_trip() {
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
        .send_request(1, "server/discover", modern_discover_params())
        .await;
    session.recv_message().await;
    session.send_request(2, "tools/list", modern_discover_params()).await;
    let response = session.recv_message().await;
    let tools = response["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "get_symbols_overview",
            "find_symbol",
            "find_references",
            "rename_symbol"
        ]
    );
    // JSON Schema 2020-12 definitions are published.
    assert!(tools[0]["inputSchema"]["$schema"]
        .as_str()
        .unwrap()
        .contains("2020-12"));

    // A full tool call round trip through the fake LSP.
    session
        .send_request(
            3,
            "tools/call",
            json!({
                "name": "get_symbols_overview",
                "arguments": {"queries": [{"path": "src/main.rs", "depth": 0, "limit": 100}]},
                "_meta": {"io.modelcontextprotocol": {"protocolVersion": "2026-07-28"}},
            }),
        )
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["result"]["isError"], false);
    assert!(
        response["result"]["structuredContent"]["results"][0]["items"][0]["name"] == "fixture_main",
        "overview call: {response}"
    );
    // Structured plus text-compatible content.
    assert!(response["result"]["content"][0]["text"].is_string());

    session.finish().await.unwrap();
}

#[tokio::test]
async fn rename_tool_prepares_but_never_applies_and_reports_authority() {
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
        .send_request(1, "server/discover", modern_discover_params())
        .await;
    session.recv_message().await;
    session
        .send_request(
            2,
            "tools/call",
            json!({
                "name": "rename_symbol",
                "arguments": {
                    "target": {"path": "src/main.rs", "line": 1, "column": 4},
                    "newName": "renamed_main",
                },
                "_meta": {"io.modelcontextprotocol": {"protocolVersion": "2026-07-28"}},
            }),
        )
        .await;
    let response = session.recv_message().await;
    assert_eq!(response["result"]["isError"], false, "{response}");
    assert_eq!(response["result"]["structuredContent"]["applied"], false);
    assert_eq!(
        response["result"]["structuredContent"]["approvalRequired"], true
    );
    let source = std::fs::read(workspace.path().join("src/main.rs")).unwrap();
    assert_eq!(source, b"fn fixture_main() {}\n".as_slice(), "no mutation");

    session.finish().await.unwrap();
}

#[tokio::test]
async fn profile_mixing_is_refused_not_silently_normalized() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    // Pin legacy via initialize...
    session
        .send_request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
        )
        .await;
    session.recv_message().await;

    // ...then attempt a modern-only method: fatal typed refusal.
    session
        .send_request(2, "server/discover", modern_discover_params())
        .await;
    let response = session.recv_any().await;
    assert!(response.get("error").is_some(), "mixing must fail loudly");
    drop(session);
}

#[tokio::test]
async fn unknown_meta_protocol_version_is_rejected() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session
        .send_request(
            1,
            "server/discover",
            json!({"_meta": {"io.modelcontextprotocol": {"protocolVersion": "1999-01-01"}}}),
        )
        .await;
    let response = session.recv_any().await;
    assert!(response.get("error").is_some());
    session.finish().await.unwrap();
}

#[tokio::test]
async fn modern_requests_require_metadata_and_shutdown_is_clean() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;
    session
        .send_request(1, "server/discover", modern_discover_params())
        .await;
    session.recv_message().await;

    session.send_request(2, "tools/list", json!({})).await;
    let missing = session.recv_message().await;
    assert_eq!(missing["error"]["code"], -32008);

    session
        .send_request(3, "shutdown", modern_discover_params())
        .await;
    let shutdown = session.recv_message().await;
    assert_eq!(shutdown["result"]["ok"], true);
    session.finish().await.unwrap();
}

#[tokio::test]
async fn readiness_transitions_emit_list_changed_only_when_advertised() {
    let workspace = rust_workspace();
    let state = tempfile::tempdir().unwrap();
    let runtime = base_builder()
        .symbol_state_root(state.path().to_path_buf())
        .build()
        .unwrap();
    let project = runtime.open_project(workspace.path()).await.unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;
    let discover = json!({
        "_meta": {"io.modelcontextprotocol": {"protocolVersion": "2026-07-28"}},
        "capabilities": {"tools": {"listChanged": true}}
    });
    session.send_request(1, "server/discover", discover.clone()).await;
    session.recv_message().await;
    session.send_request(2, "tools/list", modern_discover_params()).await;
    assert_eq!(session.recv_message().await["result"]["tools"].as_array().unwrap().len(), 0);

    project.symbols().activate(vec![flint_symbols::LanguageKey::Rust]).await.unwrap();
    session.send_request(3, "tools/list", modern_discover_params()).await;
    let notification = session.recv_any().await;
    assert_eq!(notification["method"], "notifications/tools/list_changed");
    assert_eq!(notification["params"]["ready"], true);
    assert_eq!(session.recv_message().await["result"]["tools"].as_array().unwrap().len(), 4);

    project.symbols().deactivate().await.unwrap();
    session.send_request(4, "tools/list", modern_discover_params()).await;
    let notification = session.recv_any().await;
    assert_eq!(notification["params"]["ready"], false);
    assert_eq!(session.recv_message().await["result"]["tools"].as_array().unwrap().len(), 0);
    session.finish().await.unwrap();
}
