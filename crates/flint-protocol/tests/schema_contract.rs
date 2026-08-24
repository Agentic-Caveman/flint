//! Protocol schema conformance: negotiation snapshot, version
//! incompatibility failing before any symbol operation, the advertised
//! method surface (approval authority never listed), and typed error
//! envelopes.

mod common;

use flint_protocol::ClientNegotiation;
use common::{base_builder, rust_workspace, start_session};
use flint_symbols::SymbolError;
use serde_json::json;

#[test]
fn error_envelopes_serialize_stable_snake_case_codes() {
    let error = SymbolError::new(
        flint_symbols::SymbolErrorCode::AddressStale,
        "symbol address belongs to an earlier generation",
    )
    .with_steer(flint_symbols::SymbolSteerKind::RepeatSymbolDiscovery);
    let envelope = flint_protocol::ProtocolErrorEnvelope::from_symbol(error);
    assert_eq!(envelope.code, "symbol_address_stale");
    assert_eq!(
        envelope.steer.unwrap().kind,
        flint_symbols::SymbolSteerKind::RepeatSymbolDiscovery
    );
}

#[tokio::test]
async fn negotiation_snapshot_lists_public_methods_and_never_approval_authority() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    let response = session.initialize().await;
    assert_eq!(response["id"], 1);
    let result = &response["result"];
    assert_eq!(result["flintProtocolVersion"], 1);
    assert_eq!(result["symbolProtocolVersion"], 1);
    assert_eq!(result["symbolSchemaVersion"], 1);
    assert_eq!(result["eventSchemaVersion"], 1);

    // The public method surface is complete...
    let methods = result["methods"].as_array().unwrap();
    for expected in [
        "symbols.describe",
        "symbols.detect",
        "symbols.activate",
        "symbols.deactivate",
        "symbols.status",
        "symbols.overview",
        "symbols.find",
        "symbols.references",
        "symbols.rename.prepare",
        "symbols.rename.apply",
        "symbols.operation.cancel",
    ] {
        assert!(
            methods.iter().any(|m| m == expected),
            "{expected} must be advertised"
        );
    }
    // ...and the host-only approval channel is never advertised.
    assert!(!methods.iter().any(|m| m == "approval.respond"));
    assert!(!serde_json::to_string(result).unwrap().contains("approval"));

    // Reserved event names are part of the contract.
    let events = result["events"].as_array().unwrap();
    assert!(events.iter().any(|e| e == "symbols.language_state_changed"));
    assert!(events.iter().any(|e| e == "symbols.rename_committed"));

    session.finish().await.unwrap();
}

#[tokio::test]
async fn describe_is_reachable_before_initialization_but_operations_are_not() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session.send_request(1, "symbols.describe", json!({})).await;
    let response = session.recv_value().await;
    assert!(response["result"]["available"].is_boolean());

    session.send_request(2, "symbols.status", json!({})).await;
    let response = session.recv_value().await;
    assert_eq!(response["error"]["code"], "symbol_tools_disabled");

    session.finish().await.unwrap();
}

#[tokio::test]
async fn version_mismatch_fails_negotiation_and_blocks_every_symbol_operation() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session
        .send_request(
            1,
            "initialize",
            json!({
                "flintProtocolVersion": 1,
                "symbolProtocolVersion": 99,
                "symbolSchemaVersion": 1,
                "eventSchemaVersion": 1,
            }),
        )
        .await;
    let response = session.recv_value().await;
    let code = response["error"]["code"].as_str().unwrap().to_string();
    assert!(code.contains("unsupported"), "got {code}");

    // Even a valid-looking call is refused after failed negotiation.
    session.send_request(2, "symbols.status", json!({})).await;
    let response = session.recv_value().await;
    let code = response["error"]["code"].as_str().unwrap().to_string();
    assert!(code.contains("unsupported"), "got {code}");

    session.finish().await.unwrap();
}

#[tokio::test]
async fn unknown_methods_get_typed_not_found_errors() {
    let workspace = rust_workspace();
    let runtime = base_builder().build().unwrap();
    let mut session = start_session(&runtime, workspace.path()).await;

    session.initialize().await;
    session.send_request(2, "definitely/not/a/method", json!({})).await;
    let response = session.recv_value().await;
    assert_eq!(response["id"], 2);
    let code = response["error"]["code"].as_str().unwrap();
    assert!(code.contains("unsupported"), "got {code}");

    session.finish().await.unwrap();
}

#[tokio::test]
async fn client_negotiation_rejects_unknown_fields_strictly() {
    let value = json!({
        "flintProtocolVersion": 1,
        "symbolProtocolVersion": 1,
        "symbolSchemaVersion": 1,
        "eventSchemaVersion": 1,
        "surprise": true,
    });
    assert!(serde_json::from_value::<ClientNegotiation>(value).is_err());
}
