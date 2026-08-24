//! Protocol envelopes, negotiation, and the method/event surface from
//! specification Section 22.2.

use flint_symbols::{SymbolError, SymbolErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Cross-process Flint protocol version (this wire contract).
pub const FLINT_PROTOCOL_VERSION: u32 = 1;
/// Symbol subsystem protocol version negotiated within Flint's envelope.
pub const SYMBOL_PROTOCOL_VERSION: u32 = 1;
/// Normalized-symbol schema version reported during negotiation.
pub const SYMBOL_SCHEMA_VERSION: u32 = 1;
/// Event schema version; hosts must not assume fields beyond it.
pub const EVENT_SCHEMA_VERSION: u32 = 1;

pub const INITIALIZE_METHOD: &str = "initialize";
pub const DESCRIBE_METHOD: &str = "symbols.describe";
pub const DETECT_METHOD: &str = "symbols.detect";
pub const ACTIVATE_METHOD: &str = "symbols.activate";
pub const DEACTIVATE_METHOD: &str = "symbols.deactivate";
pub const STATUS_METHOD: &str = "symbols.status";
pub const OVERVIEW_METHOD: &str = "symbols.overview";
pub const FIND_METHOD: &str = "symbols.find";
pub const REFERENCES_METHOD: &str = "symbols.references";
pub const RENAME_PREPARE_METHOD: &str = "symbols.rename.prepare";
pub const RENAME_APPLY_METHOD: &str = "symbols.rename.apply";
pub const OPERATION_CANCEL_METHOD: &str = "symbols.operation.cancel";
/// Host-only: excluded from every capability advertisement.
pub const APPROVAL_RESPOND_METHOD: &str = "approval.respond";

/// Every event name the v1 wire defines. The server forwards the subset the
/// engine emits today and reserves the rest; names are part of the contract
/// so hosts can subscribe before engines grow into them.
pub mod event_names {
    pub const PROJECT_STATE_CHANGED: &str = "symbols.project_state_changed";
    pub const LANGUAGE_STATE_CHANGED: &str = "symbols.language_state_changed";
    pub const INSTALL_REQUIRED: &str = "symbols.install_required";
    pub const SERVER_STARTED: &str = "symbols.server_started";
    pub const SERVER_PROGRESS: &str = "symbols.server_progress";
    pub const SERVER_DEGRADED: &str = "symbols.server_degraded";
    pub const SERVER_CRASHED: &str = "symbols.server_crashed";
    pub const REQUEST_STARTED: &str = "symbols.request_started";
    pub const REQUEST_COMPLETED: &str = "symbols.request_completed";
    pub const REQUEST_FAILED: &str = "symbols.request_failed";
    pub const RENAME_PREPARED: &str = "symbols.rename_prepared";
    pub const RENAME_AUTHORIZATION_REQUIRED: &str = "symbols.rename_authorization_required";
    pub const RENAME_COMMITTED: &str = "symbols.rename_committed";
    pub const RENAME_ROLLED_BACK: &str = "symbols.rename_rolled_back";
    pub const CACHE_INVALIDATED: &str = "symbols.cache_invalidated";
    pub const EVIDENCE_APPENDED: &str = "symbols.evidence_appended";
}

/// All reserved event names, advertised during negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct EventName(pub &'static str);

pub fn all_event_names() -> BTreeSet<EventName> {
    use event_names::*;
    [
        PROJECT_STATE_CHANGED,
        LANGUAGE_STATE_CHANGED,
        INSTALL_REQUIRED,
        SERVER_STARTED,
        SERVER_PROGRESS,
        SERVER_DEGRADED,
        SERVER_CRASHED,
        REQUEST_STARTED,
        REQUEST_COMPLETED,
        REQUEST_FAILED,
        RENAME_PREPARED,
        RENAME_AUTHORIZATION_REQUIRED,
        RENAME_COMMITTED,
        RENAME_ROLLED_BACK,
        CACHE_INVALIDATED,
        EVIDENCE_APPENDED,
    ]
    .into_iter()
    .map(EventName)
    .collect()
}

/// What a client sends with `initialize`. Incompatible versions fail before
/// any symbol operation is accepted.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientNegotiation {
    pub flint_protocol_version: u32,
    pub symbol_protocol_version: u32,
    pub symbol_schema_version: u32,
    pub event_schema_version: u32,
}

/// The server's capability snapshot returned by `initialize` and
/// `symbols.describe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerNegotiation {
    pub flint_protocol_version: u32,
    pub symbol_protocol_version: u32,
    pub symbol_schema_version: u32,
    pub event_schema_version: u32,
    /// Public describe payload; never contains approval authority.
    pub symbols: serde_json::Value,
    pub position_encodings: Vec<String>,
    pub max_frame_bytes: usize,
    pub max_body_bytes: usize,
    pub events: BTreeSet<EventName>,
    pub methods: BTreeSet<&'static str>,
}

impl ServerNegotiation {
    pub fn new(symbols_description: &impl Serialize) -> Self {
        Self {
            flint_protocol_version: FLINT_PROTOCOL_VERSION,
            symbol_protocol_version: SYMBOL_PROTOCOL_VERSION,
            symbol_schema_version: SYMBOL_SCHEMA_VERSION,
            event_schema_version: EVENT_SCHEMA_VERSION,
            symbols: serde_json::to_value(symbols_description).unwrap_or_else(|_| {
                serde_json::json!({"available": false})
            }),
            position_encodings: vec!["utf-8".into(), "utf-16".into()],
            max_frame_bytes: 8 * 1024 * 1024,
            max_body_bytes: 32 * 1024 * 1024,
            events: all_event_names(),
            methods: advertised_methods(),
        }
    }
}

/// Methods a model-facing client may call. `approval.respond` is host-only
/// and deliberately absent.
pub fn advertised_methods() -> BTreeSet<&'static str> {
    [
        INITIALIZE_METHOD,
        DESCRIBE_METHOD,
        DETECT_METHOD,
        ACTIVATE_METHOD,
        DEACTIVATE_METHOD,
        STATUS_METHOD,
        OVERVIEW_METHOD,
        FIND_METHOD,
        REFERENCES_METHOD,
        RENAME_PREPARE_METHOD,
        RENAME_APPLY_METHOD,
        OPERATION_CANCEL_METHOD,
    ]
    .into_iter()
    .collect()
}

/// JSON-RPC request id: numbers for clients, opaque strings allowed; null
/// appears only for errors that cannot be correlated to a request.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(u64),
    Text(String),
    Null,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: RequestId,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: RequestId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ProtocolErrorEnvelope>,
}

impl Response {
    pub fn ok(id: RequestId, result: impl Serialize) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: Some(serde_json::to_value(result).unwrap_or(serde_json::Value::Null)),
            error: None,
        }
    }

    pub fn err(id: RequestId, error: SymbolError) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(ProtocolErrorEnvelope::from_symbol(error)),
        }
    }

    pub fn method_not_found(id: RequestId, method: &str) -> Self {
        Self::err(
            id,
            SymbolError::new(
                SymbolErrorCode::OperationUnsupported,
                format!("unknown protocol method: {method}"),
            ),
        )
    }
}

/// Typed error envelope: hosts route on `code`, never on prose.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolErrorEnvelope {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steer: Option<flint_symbols::SymbolSteer>,
}

impl ProtocolErrorEnvelope {
    pub fn from_symbol(error: SymbolError) -> Self {
        let code = serde_json::to_value(error.code)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| "symbol_internal_error".into());
        Self {
            code,
            message: error.message,
            steer: error.steer,
        }
    }
}
