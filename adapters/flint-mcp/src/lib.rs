//! The MCP stdio adapter: exactly the four model-facing tools, two pinned
//! profiles, and no authority paths.
//!
//! Profile rules (plan Section 2.3):
//! - modern `2026-07-28`: discovery via `server/discover`, per-request
//!   protocol version through `params._meta.io.modelcontextprotocol/protocolVersion`;
//! - legacy `2025-11-25`: connection-pinned by a legacy `initialize`.
//!
//! The profile is selected from the first message and never mixed silently.
//! The process binds one operator-supplied project before any input is read;
//! tools list empty until that project is active and ready; readiness
//! transitions emit `notifications/tools/list_changed` when the client
//! advertised support. Runtime/tool failures become tool failure content;
//! only envelope faults are JSON-RPC errors.

pub mod wire;

use crate::wire::{write_message, LineReader};
use flint_runtime::symbols::ProjectSymbols;
use flint_symbols::{
    BatchResult, BatchStatus, FindReferencesRequest, FindSymbolRequest, OverviewRequest, RenameSymbolRequest,
    SymbolCancellation,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;

pub const MODERN_PROFILE: &str = "2026-07-28";
pub const LEGACY_PROFILE: &str = "2025-11-25";

/// In-flight request bound (specification Section 16.1 queue discipline).
const MAX_IN_FLIGHT: usize = 8;

/// The four model-facing tools. Nothing else exists on this surface.
const TOOLS: [(&str, &str); 4] = [
    (
        "get_symbols_overview",
        "Hierarchical symbol definitions for one or more project files.",
    ),
    (
        "find_symbol",
        "Find declarations by hierarchical semantic name.",
    ),
    (
        "find_references",
        "Semantic uses of one exact symbol, with bounded context.",
    ),
    (
        "rename_symbol",
        "Prepare a semantic rename. Returns the complete plan for operator approval; never applies.",
    ),
];

fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": TOOLS[0].0,
            "description": TOOLS[0].1,
            "inputSchema": {"$schema": "https://json-schema.org/draft/2020-12/schema", "type": "object", "additionalProperties": false, "required": ["queries"], "properties": {
                "queries": {"type": "array", "minItems": 1, "maxItems": 64, "items": {"type": "object", "additionalProperties": false, "required": ["path"], "properties": {
                    "path": {"type": "string"}, "depth": {"type": "integer", "minimum": 0, "maximum": 4},
                    "kinds": {"type": "array", "items": {"type": "string"}},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200}, "cursor": {"type": ["string", "null"]}}}}
            }}
        }),
        json!({
            "name": TOOLS[1].0,
            "description": TOOLS[1].1,
            "inputSchema": {"$schema": "https://json-schema.org/draft/2020-12/schema", "type": "object", "additionalProperties": false, "required": ["queries"], "properties": {
                "queries": {"type": "array", "minItems": 1, "maxItems": 64, "items": {"type": "object", "additionalProperties": false, "required": ["namePath"], "properties": {
                    "namePath": {"type": "string"}, "path": {"type": "string"},
                    "matchMode": {"enum": ["exact", "substring"]}, "depth": {"type": "integer", "minimum": 0, "maximum": 4},
                    "includeBody": {"type": "boolean"}, "kinds": {"type": "array", "items": {"type": "string"}},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200},
                    "cursor": {"type": ["string", "null"]}}}}
            }}
        }),
        json!({
            "name": TOOLS[2].0,
            "description": TOOLS[2].1,
            "inputSchema": {"$schema": "https://json-schema.org/draft/2020-12/schema", "type": "object", "additionalProperties": false, "required": ["queries"], "properties": {
                "queries": {"type": "array", "minItems": 1, "maxItems": 32, "items": {"type": "object", "additionalProperties": false, "required": ["target"], "properties": {
                    "target": {"oneOf": [
                        {"type": "object", "additionalProperties": false, "required": ["symbolId"], "properties": {"symbolId": {"type": "string"}}},
                        {"type": "object", "additionalProperties": false, "required": ["path", "namePath"], "properties": {"path": {"type": "string"}, "namePath": {"type": "string"}}},
                        {"type": "object", "additionalProperties": false, "required": ["path", "line", "column"], "properties": {"path": {"type": "string"}, "line": {"type": "integer", "minimum": 1}, "column": {"type": "integer", "minimum": 1}}}
                    ]},
                    "includeDeclaration": {"type": "boolean"}, "scopePath": {"type": "string"},
                    "contextLines": {"type": "integer", "minimum": 0, "maximum": 10},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500}, "cursor": {"type": ["string", "null"]}}}}
            }},
        }),
        json!({
            "name": TOOLS[3].0,
            "description": TOOLS[3].1,
            "inputSchema": {"$schema": "https://json-schema.org/draft/2020-12/schema", "type": "object", "additionalProperties": false, "required": ["target", "newName"], "properties": {
                "target": {"oneOf": [
                    {"type": "object", "additionalProperties": false, "required": ["symbolId"], "properties": {"symbolId": {"type": "string"}}},
                    {"type": "object", "additionalProperties": false, "required": ["path", "namePath"], "properties": {"path": {"type": "string"}, "namePath": {"type": "string"}}},
                    {"type": "object", "additionalProperties": false, "required": ["path", "line", "column"], "properties": {"path": {"type": "string"}, "line": {"type": "integer", "minimum": 1}, "column": {"type": "integer", "minimum": 1}}}
                ]},
                "newName": {"type": "string", "minLength": 1, "maxLength": 512}
            }}
        }),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Profile {
    Modern,
    Legacy,
}

/// Server state for one bound project connection.
struct Session {
    symbols: ProjectSymbols,
    profile: Option<Profile>,
    initialized: bool,
    client_supports_list_changed: bool,
    last_advertised_ready: Option<bool>,
    cancellations: HashMap<String, SymbolCancellation>,
    in_flight: usize,
}

impl Session {
    fn new(symbols: ProjectSymbols) -> Self {
        Self {
            symbols,
            profile: None,
            initialized: false,
            client_supports_list_changed: false,
            last_advertised_ready: None,
            cancellations: HashMap::new(),
            in_flight: 0,
        }
    }
}

/// Run one MCP session over a duplex transport. Clean EOF ends normally.
pub async fn serve<R, W>(
    read: R,
    mut write: W,
    symbols: ProjectSymbols,
) -> Result<(), flint_symbols::SymbolError>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let mut reader = LineReader::new(read);
    let mut session = Session::new(symbols);
    let mut calls = JoinSet::<CallCompletion>::new();
    loop {
        let input = tokio::select! {
            completion = calls.join_next(), if !calls.is_empty() => {
                match completion {
                    Some(Ok(completion)) => {
                        finish_call(&mut session, completion, &mut write).await.map_err(mcp_to_symbol)?;
                        continue;
                    }
                    Some(Err(error)) => {
                        return Err(flint_symbols::SymbolError::new(
                            flint_symbols::SymbolErrorCode::InternalError,
                            format!("MCP tool task failed: {error}"),
                        ));
                    }
                    None => continue,
                }
            }
            input = reader.read_message() => input,
        };
        let message = match input {
            Ok(Some(message)) => message,
            Ok(None) => {
                cancel_all(&session);
                while let Some(completion) = calls.join_next().await {
                    if let Ok(completion) = completion {
                        finish_call(&mut session, completion, &mut write).await.map_err(mcp_to_symbol)?;
                    }
                }
                return Ok(());
            }
            Err(error) => {
                let _ = write_message(
                    &mut write,
                    &json!({"jsonrpc": "2.0", "id": null, "error": {
                        "code": -32700, "message": error.message
                    }}),
                )
                .await;
                return Err(error);
            }
        };
        match handle(&mut session, message, &mut write, &mut calls).await {
            Ok(()) => {}
            Err(McpError::Close) => {
                cancel_all(&session);
                while let Some(completion) = calls.join_next().await {
                    if let Ok(completion) = completion {
                        finish_call(&mut session, completion, &mut write)
                            .await
                            .map_err(mcp_to_symbol)?;
                    }
                }
                return Ok(());
            }
            Err(McpError::Fatal(error)) => {
                // Envelope-level fatality: answer once, then close.
                let _ = write_message(
                    &mut write,
                    &json!({"jsonrpc": "2.0", "id": null, "error": {
                        "code": -32700, "message": error
                    }}),
                )
                .await;
                return Err(flint_symbols::SymbolError::new(
                    flint_symbols::SymbolErrorCode::ProtocolViolation,
                    error,
                ));
            }
        }
    }
}

fn mcp_to_symbol(error: McpError) -> flint_symbols::SymbolError {
    let message = match error {
        McpError::Fatal(message) => message,
        McpError::Close => "MCP session closed".into(),
    };
    flint_symbols::SymbolError::new(
        flint_symbols::SymbolErrorCode::ProtocolViolation,
        message,
    )
}

fn cancel_all(session: &Session) {
    for cancellation in session.cancellations.values() {
        cancellation.cancel();
    }
}

enum McpError {
    Fatal(String),
    Close,
}

async fn handle<W: AsyncWrite + Unpin>(
    session: &mut Session,
    message: Value,
    write: &mut W,
    calls: &mut JoinSet<CallCompletion>,
) -> Result<(), McpError> {
    let object = match message.as_object() {
        Some(object) => object,
        None => return Err(McpError::Fatal("MCP message must be an object".into())),
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        if let Some(id) = object.get("id").cloned() {
            return respond_error(write, id, -32600, "invalid JSON-RPC envelope").await;
        }
        return Err(McpError::Fatal("invalid JSON-RPC envelope".into()));
    }
    // Notifications carry no id.
    let id = object.get("id").cloned();
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        if let Some(id) = id {
            return respond_error(write, id, -32600, "request method must be a string").await;
        }
        return Err(McpError::Fatal("notification method must be a string".into()));
    };

    if id.is_none() {
        // Client notification: only cancellation matters.
        if method == "notifications/cancelled" {
            if let Some(params) = object.get("params") {
                if let Some(request_id) = params.get("requestId") {
                    if let Some(cancellation) = session.cancellations.get(&request_key(request_id)) {
                        cancellation.cancel();
                    }
                }
            }
        }
        return Ok(());
    }
    let id = id.unwrap();

    // Profile selection from the first message; mixing is refused loudly.
    let requested_profile = match infer_profile(session, method, object) {
        Ok(profile) => profile,
        Err(error) => return respond_error(write, id, -32008, error).await,
    };
    if (session.profile == Some(Profile::Modern) || requested_profile == Some(Profile::Modern))
        && !has_modern_meta(object)
    {
        return respond_error(
            write,
            id,
            -32008,
            format!("every {MODERN_PROFILE} request requires protocol metadata"),
        )
        .await;
    }
    if let Some(pinned) = session.profile {
        if requested_profile != Some(pinned) && requested_profile.is_some() {
            return respond_error(write, id, -32009, "profile mixing is not allowed").await;
        }
    }

    match method {
        "server/discover" => {
            if let Err(error) = ensure_modern(session, &requested_profile) {
                return respond_error(write, id, -32009, error).await;
            }
            session.initialized = true;
            let params = object.get("params").cloned().unwrap_or(Value::Null);
            session.client_supports_list_changed = params
                .get("capabilities")
                .and_then(|capabilities| capabilities.get("tools"))
                .and_then(|tools| tools.get("listChanged"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let project_ready = ready(&session.symbols).await;
            session.last_advertised_ready = Some(project_ready);
            let response = json!({
                "jsonrpc": "2.0", "id": id,
                "result": discovery_result(session, project_ready),
            });
            write_message(write, &response).await.map_err(to_fatal)
        }
        "initialize" => {
            if let Err(error) = ensure_legacy(session, &requested_profile) {
                return respond_error(write, id, -32009, error).await;
            }
            let params = object.get("params").cloned().unwrap_or(Value::Null);
            if params.get("protocolVersion").and_then(Value::as_str) != Some(LEGACY_PROFILE) {
                return respond_error(
                    write,
                    id,
                    -32008,
                    format!("unsupported protocolVersion; this server speaks {LEGACY_PROFILE}"),
                )
                .await;
            }
            session.initialized = true;
            session.client_supports_list_changed = params
                .get("capabilities")
                .and_then(|capabilities| capabilities.get("tools"))
                .and_then(|tools| tools.get("listChanged"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let response = json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": LEGACY_PROFILE,
                    "capabilities": {"tools": {"listChanged": true}},
                    "serverInfo": {"name": "flint-mcp", "version": env!("CARGO_PKG_VERSION")},
                }
            });
            write_message(write, &response).await.map_err(to_fatal)
        }
        "tools/list" => {
            require_initialized(session, &id, write).await?;
            let ready = ready(&session.symbols).await;
            maybe_emit_list_changed(session, write, ready).await;
            let tools: Vec<Value> = if ready {
                tool_schemas()
            } else {
                Vec::new()
            };
            session.last_advertised_ready = Some(ready);
            let response = json!({
                "jsonrpc": "2.0", "id": id,
                "result": {"tools": tools, "listChanged": true},
            });
            write_message(write, &response).await.map_err(to_fatal)
        }
        "tools/call" => {
            require_initialized(session, &id, write).await?;
            start_tool_call(
                session,
                id,
                object.get("params").cloned().unwrap_or(Value::Null),
                write,
                calls,
            )
            .await
        }
        "shutdown" => {
            let response = json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}});
            write_message(write, &response).await.map_err(to_fatal)?;
            Err(McpError::Close)
        }
        other => {
            let _ = other;
            respond_error(write, id, -32601, "method not found on the MCP surface").await
        }
    }
}

fn has_modern_meta(object: &serde_json::Map<String, Value>) -> bool {
    object
        .get("params")
        .and_then(|params| params.get("_meta"))
        .and_then(|meta| meta.get("io.modelcontextprotocol"))
        .and_then(|io| io.get("protocolVersion"))
        .and_then(Value::as_str)
        == Some(MODERN_PROFILE)
}

fn to_fatal(error: flint_symbols::SymbolError) -> McpError {
    McpError::Fatal(error.message)
}

/// Which profile does this message belong to? `None` means undetermined.
fn infer_profile(
    session: &mut Session,
    method: &str,
    object: &serde_json::Map<String, Value>,
) -> Result<Option<Profile>, String> {
    if method == "initialize" {
        return Ok(Some(Profile::Legacy));
    }
    let meta_version = object
        .get("params")
        .and_then(|params| params.get("_meta"))
        .and_then(|meta| meta.get("io.modelcontextprotocol"))
        .and_then(|io| io.get("protocolVersion"))
        .and_then(Value::as_str);
    if let Some(version) = meta_version {
        return match version {
            MODERN_PROFILE => Ok(Some(Profile::Modern)),
            LEGACY_PROFILE => Ok(Some(Profile::Legacy)),
            other => Err(format!("unknown _meta protocol version: {other}")),
        };
    }
    if session.profile == Some(Profile::Legacy) {
        return Ok(Some(Profile::Legacy));
    }
    if method == "server/discover" || method == "shutdown" {
        return Ok(Some(Profile::Modern));
    }
    Ok(None)
}

fn ensure_modern(
    session: &mut Session,
    requested: &Option<Profile>,
) -> Result<(), String> {
    if matches!(requested, Some(Profile::Legacy)) || session.profile == Some(Profile::Legacy) {
        return Err(format!(
            "server/discover belongs to the {MODERN_PROFILE} profile"
        ));
    }
    if session.profile.is_none() {
        session.profile = Some(Profile::Modern);
    }
    Ok(())
}

fn ensure_legacy(
    session: &mut Session,
    requested: &Option<Profile>,
) -> Result<(), String> {
    if session.profile == Some(Profile::Modern) {
        return Err(format!(
            "initialize belongs to the {LEGACY_PROFILE} profile; this connection already discovered via server/discover"
        ));
    }
    let _ = requested;
    session.profile = Some(Profile::Legacy);
    Ok(())
}

fn discovery_result(_session: &Session, ready: bool) -> Value {
    json!({
        "protocolVersion": MODERN_PROFILE,
        "serverInfo": {"name": "flint-mcp", "version": env!("CARGO_PKG_VERSION")},
        "capabilities": {"tools": {"listChanged": true}},
        "tools": if ready { tool_schemas() } else { Vec::new() },
        "projectBound": true,
    })
}

/// A tool is listed only when the project is authoritatively opted in and
/// its language sessions report usable state.
async fn ready(symbols: &ProjectSymbols) -> bool {
    match symbols.status().await {
        Ok(status) => {
            status.enabled
                && status.languages.iter().any(|language| {
                    matches!(
                        language.state,
                        flint_symbols::LanguageSessionState::Ready
                            | flint_symbols::LanguageSessionState::Degraded
                    )
                })
        }
        Err(_) => false,
    }
}

async fn maybe_emit_list_changed<W: AsyncWrite + Unpin>(
    session: &mut Session,
    write: &mut W,
    ready: bool,
) {
    let transitioned = session.last_advertised_ready.is_some_and(|previous| previous != ready);
    if transitioned && session.client_supports_list_changed {
        let _ = write_message(
            write,
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/tools/list_changed",
                "params": {"ready": ready},
            }),
        )
        .await;
    }
}

async fn require_initialized<W: AsyncWrite + Unpin>(
    session: &Session,
    id: &Value,
    write: &mut W,
) -> Result<(), McpError> {
    if session.initialized {
        Ok(())
    } else {
        respond_error(
            write,
            id.clone(),
            -32002,
            "discovery/initialization must complete before tool calls",
        )
        .await
    }
}

async fn respond_error<W: AsyncWrite + Unpin>(
    write: &mut W,
    id: Value,
    code: i64,
    message: impl Into<String>,
) -> Result<(), McpError> {
    let response = json!({
        "jsonrpc": "2.0", "id": id,
        "error": {"code": code, "message": message.into()},
    });
    write_message(write, &response).await.map_err(to_fatal)
}

struct CallCompletion {
    id: Value,
    key: String,
    outcome: Result<Value, flint_symbols::SymbolError>,
}

async fn start_tool_call<W: AsyncWrite + Unpin>(
    session: &mut Session,
    id: Value,
    params: Value,
    write: &mut W,
    calls: &mut JoinSet<CallCompletion>,
) -> Result<(), McpError> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !TOOLS.iter().any(|(tool_name, _)| *tool_name == name) {
        // Forged calls (enable/install/approval/unknown) land here: envelope fault.
        return respond_error(
            write,
            id,
            -32602,
            format!("unknown tool: {name}"),
        )
        .await;
    }
    if session.in_flight >= MAX_IN_FLIGHT {
        return respond_error(write, id, -32000, "symbol_server_busy: request bound reached").await;
    }
    session.in_flight += 1;

    let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
    let correlation_key = request_key(&id);
    let cancellation = SymbolCancellation::new();
    session
        .cancellations
        .insert(correlation_key.clone(), cancellation.clone());
    let symbols = session.symbols.clone();
    calls.spawn(async move {
        let outcome = execute_tool(&symbols, &name, arguments, cancellation).await;
        CallCompletion {
            id,
            key: correlation_key,
            outcome,
        }
    });
    Ok(())
}

async fn finish_call<W: AsyncWrite + Unpin>(
    session: &mut Session,
    completion: CallCompletion,
    write: &mut W,
) -> Result<(), McpError> {
    session.in_flight = session.in_flight.saturating_sub(1);
    session.cancellations.remove(&completion.key);
    let response = match completion.outcome {
        Ok(structured) => {
            json!({
                "jsonrpc": "2.0", "id": completion.id,
                "result": {
                    "isError": false,
                    "structuredContent": structured,
                    "content": [{"type": "text", "text": serde_json::to_string(&structured).unwrap_or_default()}],
                }
            })
        }
        Err(error) => {
            // Tool failure content keeps the typed code; never a JSON-RPC error.
            let code = serde_json::to_value(error.code)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_else(|| "symbol_internal_error".into());
            let body = json!({
                "code": code,
                "message": error.message,
                "steer": error.steer,
            });
            json!({
                "jsonrpc": "2.0", "id": completion.id,
                "result": {
                    "isError": true,
                    "structuredContent": body,
                    "content": [{"type": "text", "text": serde_json::to_string(&body).unwrap_or_default()}],
                }
            })
        }
    };
    write_message(write, &response).await.map_err(to_fatal)
}

fn request_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| "null".into())
}

async fn execute_tool(
    symbols: &ProjectSymbols,
    name: &str,
    arguments: Value,
    cancellation: SymbolCancellation,
) -> Result<Value, flint_symbols::SymbolError> {
    let arguments = normalize_arguments(name, arguments)?;
    match name {
        "get_symbols_overview" => {
            let request: OverviewRequest = serde_json::from_value(arguments)
                .map_err(|error| invalid_arguments("get_symbols_overview", error))?;
            let batch = symbols.overview(request, cancellation).await?;
            batch_value(batch, "get_symbols_overview")
        }
        "find_symbol" => {
            let request: FindSymbolRequest = serde_json::from_value(arguments)
                .map_err(|error| invalid_arguments("find_symbol", error))?;
            let batch = symbols.find(request, cancellation).await?;
            batch_value(batch, "find_symbol")
        }
        "find_references" => {
            let request: FindReferencesRequest = serde_json::from_value(arguments)
                .map_err(|error| invalid_arguments("find_references", error))?;
            let batch = symbols.references(request, cancellation).await?;
            batch_value(batch, "find_references")
        }
        "rename_symbol" => {
            // Models can prepare but can never apply: preview-only by construction.
            let mut request: RenameSymbolRequest = serde_json::from_value(arguments)
                .map_err(|error| invalid_arguments("rename_symbol", error))?;
            request.preview_only = true;
            let plan = symbols.prepare_rename(request, cancellation).await?;
            serde_json::to_value(json!({
                "prepared": plan,
                "approvalRequired": true,
                "applied": false,
            }))
            .map_err(|error| internal("rename_symbol", error))
        }
        other => Err(flint_symbols::SymbolError::new(
            flint_symbols::SymbolErrorCode::OperationUnsupported,
            format!("unknown tool: {other}"),
        )),
    }
}

fn batch_value<T: serde::Serialize>(
    batch: BatchResult<T>,
    tool: &str,
) -> Result<Value, flint_symbols::SymbolError> {
    if batch.status == BatchStatus::Failed {
        if let Some(error) = batch.results.iter().find_map(|result| result.error.clone()) {
            return Err(error);
        }
    }
    serde_json::to_value(batch).map_err(|error| internal(tool, error))
}

fn normalize_arguments(
    tool: &str,
    mut arguments: Value,
) -> Result<Value, flint_symbols::SymbolError> {
    let object = arguments.as_object_mut().ok_or_else(|| {
        flint_symbols::SymbolError::new(
            flint_symbols::SymbolErrorCode::RequestInvalid,
            format!("{tool} arguments must be an object"),
        )
    })?;
    match tool {
        "get_symbols_overview" => {
            ensure_fields(object, &["queries"], tool)?;
            for query in query_objects(object, tool)? {
                ensure_fields(query, &["path", "depth", "kinds", "limit", "cursor"], tool)?;
                default(query, "depth", json!(0));
                default(query, "limit", json!(100));
                default(query, "cursor", Value::Null);
            }
        }
        "find_symbol" => {
            ensure_fields(object, &["queries"], tool)?;
            for query in query_objects(object, tool)? {
                ensure_fields(
                    query,
                    &["namePath", "path", "matchMode", "depth", "includeBody", "kinds", "limit", "cursor"],
                    tool,
                )?;
                default(query, "path", Value::Null);
                default(query, "matchMode", json!("exact"));
                default(query, "depth", json!(0));
                default(query, "includeBody", json!(false));
                default(query, "limit", json!(50));
                default(query, "cursor", Value::Null);
            }
        }
        "find_references" => {
            ensure_fields(object, &["queries"], tool)?;
            for query in query_objects(object, tool)? {
                ensure_fields(
                    query,
                    &["target", "includeDeclaration", "scopePath", "contextLines", "limit", "cursor"],
                    tool,
                )?;
                validate_target(query.get("target"), tool)?;
                default(query, "includeDeclaration", json!(false));
                default(query, "scopePath", Value::Null);
                default(query, "contextLines", json!(2));
                default(query, "limit", json!(100));
                default(query, "cursor", Value::Null);
            }
        }
        "rename_symbol" => {
            ensure_fields(object, &["target", "newName"], tool)?;
            validate_target(object.get("target"), tool)?;
            default(object, "previewOnly", json!(true));
        }
        _ => {}
    }
    Ok(arguments)
}

fn query_objects<'a>(
    object: &'a mut serde_json::Map<String, Value>,
    tool: &str,
) -> Result<Vec<&'a mut serde_json::Map<String, Value>>, flint_symbols::SymbolError> {
    let queries = object
        .get_mut("queries")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            flint_symbols::SymbolError::new(
                flint_symbols::SymbolErrorCode::RequestInvalid,
                format!("{tool}.queries must be an array"),
            )
        })?;
    queries
        .iter_mut()
        .map(|query| {
            query.as_object_mut().ok_or_else(|| {
                flint_symbols::SymbolError::new(
                    flint_symbols::SymbolErrorCode::RequestInvalid,
                    format!("{tool} query must be an object"),
                )
            })
        })
        .collect()
}

fn default(object: &mut serde_json::Map<String, Value>, field: &str, value: Value) {
    object.entry(field).or_insert(value);
}

fn ensure_fields(
    object: &serde_json::Map<String, Value>,
    allowed: &[&str],
    tool: &str,
) -> Result<(), flint_symbols::SymbolError> {
    if let Some(field) = object.keys().find(|field| !allowed.contains(&field.as_str())) {
        return Err(flint_symbols::SymbolError::new(
            flint_symbols::SymbolErrorCode::RequestInvalid,
            format!("unknown {tool} field: {field}"),
        ));
    }
    Ok(())
}

fn validate_target(
    target: Option<&Value>,
    tool: &str,
) -> Result<(), flint_symbols::SymbolError> {
    let target = target.and_then(Value::as_object).ok_or_else(|| {
        flint_symbols::SymbolError::new(
            flint_symbols::SymbolErrorCode::RequestInvalid,
            format!("{tool}.target must be an object"),
        )
    })?;
    let allowed: &[&str] = if target.contains_key("symbolId") {
        &["symbolId"]
    } else if target.contains_key("namePath") {
        &["path", "namePath"]
    } else {
        &["path", "line", "column"]
    };
    ensure_fields(target, allowed, tool)
}

fn invalid_arguments(tool: &str, error: serde_json::Error) -> flint_symbols::SymbolError {
    flint_symbols::SymbolError::new(
        flint_symbols::SymbolErrorCode::RequestInvalid,
        format!("invalid {tool} arguments: {error}"),
    )
}

fn internal(tool: &str, error: serde_json::Error) -> flint_symbols::SymbolError {
    flint_symbols::SymbolError::new(
        flint_symbols::SymbolErrorCode::InternalError,
        format!("{tool} encode failed: {error}"),
    )
}

/// Convenience binding for the CLI entrypoint.
pub async fn serve_stdio(symbols: ProjectSymbols) -> Result<(), flint_symbols::SymbolError> {
    serve(tokio::io::stdin(), tokio::io::stdout(), symbols).await
}
