//! The stdio protocol server: one process binds one canonical project
//! before reading input, negotiates versions before any symbol operation,
//! preserves event order, and never advertises approval authority.

use crate::message::{
    ClientNegotiation, ProtocolErrorEnvelope, Request, RequestId, Response, ServerNegotiation,
    ACTIVATE_METHOD, APPROVAL_RESPOND_METHOD, DEACTIVATE_METHOD, DESCRIBE_METHOD, DETECT_METHOD,
    FIND_METHOD, INITIALIZE_METHOD, OPERATION_CANCEL_METHOD, OVERVIEW_METHOD, REFERENCES_METHOD,
    RENAME_APPLY_METHOD, RENAME_PREPARE_METHOD, STATUS_METHOD,
};
use flint_runtime::symbols::ProjectSymbols;
use flint_symbols::{SymbolCancellation, SymbolError, SymbolErrorCode};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, mpsc};

/// Terminal server outcomes. A fatal protocol violation closes the stream;
/// clean EOF ends the session normally.
#[derive(Debug)]
pub enum ServeError {
    Io(std::io::Error),
    /// Fatal violation; the typed code travels on the wire before close.
    ProtocolViolation(String),
}

impl From<std::io::Error> for ServeError {
    fn from(error: std::io::Error) -> Self {
        ServeError::Io(error)
    }
}

/// Everything the dispatcher needs.
pub struct ServerContext {
    pub symbols: ProjectSymbols,
    pub approvals: Arc<dyn flint_symbols::SymbolApprovalControl>,
}

/// Serve one framed protocol session over any duplex transport.
///
/// `events` carries pre-serialized runtime payloads; the server stamps
/// monotonic sequence numbers and forwards them as
/// `symbols.language_state_changed` notifications on the shared outbound
/// pipe so event order is preserved relative to responses.
pub async fn serve<R, W>(
    read: R,
    write: W,
    symbols: ProjectSymbols,
    approvals: Arc<dyn flint_symbols::SymbolApprovalControl>,
    mut events: broadcast::Receiver<Value>,
) -> Result<(), ServeError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (frames_tx, mut frames_rx) = mpsc::channel::<Value>(256);

    // Writer task: owns the outbound half so responses and events share one
    // ordered pipe without interleaving partial frames.
    let writer = tokio::spawn(async move {
        let mut write = write;
        while let Some(message) = frames_rx.recv().await {
            if flint_symbols::framing::write_message(&mut write, &message)
                .await
                .is_err()
            {
                break;
            }
        }
    });

    // Event forwarding task.
    let event_tx = frames_tx.clone();
    let forwarder = tokio::spawn(async move {
        let mut sequence = 0u64;
        loop {
            match events.recv().await {
                Ok(event) => {
                    sequence += 1;
                    let notification = json!({
                        "jsonrpc": "2.0",
                        "method": "symbols.language_state_changed",
                        "params": {
                            "eventSchemaVersion": 1,
                            "sequence": sequence,
                            "event": event,
                        }
                    });
                    if event_tx.send(notification).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    sequence += 1;
                    let _ = event_tx
                        .send(json!({
                            "jsonrpc": "2.0",
                            "method": "symbols.language_state_changed",
                            "params": {
                                "eventSchemaVersion": 1,
                                "sequence": sequence,
                                "coverageLost": missed,
                            }
                        }))
                        .await;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let mut reader = flint_symbols::framing::FramedReader::new(read);
    let mut session = Session {
        initialized: false,
        negotiation_refused: false,
        cancellations: BTreeMap::new(),
    };

    let result = loop {
        let frame = match reader.read_frame().await {
            Ok(Some(frame)) => frame,
            Ok(None) => break Ok(()),
            Err(violation) => break fatal(&frames_tx, violation).await,
        };
        let message = match flint_symbols::framing::decode_message(&frame) {
            Ok(message) => message,
            Err(violation) => break fatal(&frames_tx, violation).await,
        };

        // Notifications from the client carry no id and are ignored except
        // where explicitly defined (none in v1).
        if !message.as_object().is_some_and(|object| object.contains_key("id")) {
            continue;
        }

        let response = match serde_json::from_value::<Request>(message) {
            Ok(request) => dispatch(&mut session, &symbols, &approvals, request).await,
            Err(_) => Response::err(
                RequestId::Null,
                SymbolError::new(
                    SymbolErrorCode::RequestInvalid,
                    "request is not a valid protocol envelope",
                ),
            ),
        };
        if frames_tx
            .send(serde_json::to_value(&response).unwrap_or(Value::Null))
            .await
            .is_err()
        {
            break Ok(());
        }
    };

    drop(frames_tx);
    drop(reader);
    // Stop the event forwarder first: it holds a sender clone, so the
    // writer can only observe channel closure once it is gone.
    forwarder.abort();
    let _ = writer.await;
    result
}

async fn fatal(frames_tx: &mpsc::Sender<Value>, violation: SymbolError) -> Result<(), ServeError> {
    let message = violation.message.clone();
    let _ = frames_tx
        .send(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": ProtocolErrorEnvelope::from_symbol(violation),
        }))
        .await;
    Err(ServeError::ProtocolViolation(message))
}

/// Session state tracked across the connection.
struct Session {
    initialized: bool,
    negotiation_refused: bool,
    cancellations: BTreeMap<String, SymbolCancellation>,
}

async fn dispatch(
    session: &mut Session,
    symbols: &ProjectSymbols,
    approvals: &Arc<dyn flint_symbols::SymbolApprovalControl>,
    request: Request,
) -> Response {
    let method = request.method.clone();
    let gated = matches!(
        method.as_str(),
        DETECT_METHOD
            | ACTIVATE_METHOD
            | DEACTIVATE_METHOD
            | STATUS_METHOD
            | OVERVIEW_METHOD
            | FIND_METHOD
            | REFERENCES_METHOD
            | RENAME_PREPARE_METHOD
            | RENAME_APPLY_METHOD
            | OPERATION_CANCEL_METHOD
            | APPROVAL_RESPOND_METHOD
    );
    if gated && session.negotiation_refused {
        return Response::err(
            request.id,
            SymbolError::new(
                SymbolErrorCode::OperationUnsupported,
                "protocol negotiation failed; no symbol operations are accepted",
            ),
        );
    }
    if gated && !session.initialized {
        return Response::err(
            request.id,
            SymbolError::new(
                SymbolErrorCode::ToolsDisabled,
                "initialize must complete before symbol operations",
            ),
        );
    }

    match method.as_str() {
        INITIALIZE_METHOD => initialize(session, symbols, request).await,
        DESCRIBE_METHOD => Response::ok(request.id, symbols.describe()),
        DETECT_METHOD => plain(symbols.detect(), request.id).await,
        STATUS_METHOD => plain(symbols.status(), request.id).await,
        DEACTIVATE_METHOD => plain(symbols.deactivate(), request.id).await,
        ACTIVATE_METHOD => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Params {
                languages: Vec<flint_symbols::LanguageKey>,
            }
            match serde_json::from_value::<Params>(request.params) {
                Ok(params) => plain(symbols.activate(params.languages), request.id).await,
                Err(error) => Response::err(request.id, invalid_params("activate", error)),
            }
        }
        OVERVIEW_METHOD | FIND_METHOD | REFERENCES_METHOD | RENAME_PREPARE_METHOD => {
            read_operation(session, symbols, request).await
        }
        RENAME_APPLY_METHOD => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Params {
                plan_id: String,
            }
            match serde_json::from_value::<Params>(request.params) {
                Ok(params) => plain(symbols.apply_rename(&params.plan_id), request.id).await,
                Err(error) => Response::err(request.id, invalid_params("rename.apply", error)),
            }
        }
        OPERATION_CANCEL_METHOD => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Params {
                correlation_id: String,
            }
            match serde_json::from_value::<Params>(request.params) {
                Ok(params) => {
                    if let Some(cancellation) = session.cancellations.get(&params.correlation_id) {
                        cancellation.cancel();
                    }
                    Response::ok(request.id, json!({"cancelled": true}))
                }
                Err(error) => Response::err(request.id, invalid_params("cancel", error)),
            }
        }
        APPROVAL_RESPOND_METHOD => {
            // Host-only channel; never advertised in any capability list.
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Params {
                approval_id: String,
                approved: bool,
            }
            match serde_json::from_value::<Params>(request.params) {
                Ok(params) => {
                    match approvals.respond(&params.approval_id, params.approved).await {
                        Ok(()) => Response::ok(request.id, json!({"accepted": true})),
                        Err(error) => Response::err(request.id, error),
                    }
                }
                Err(error) => Response::err(request.id, invalid_params("approval.respond", error)),
            }
        }
        other => Response::method_not_found(request.id, other),
    }
}

async fn initialize(
    session: &mut Session,
    symbols: &ProjectSymbols,
    request: Request,
) -> Response {
    let negotiation: Result<ClientNegotiation, _> = serde_json::from_value(request.params);
    match negotiation {
        Ok(negotiation) => {
            let compatible = negotiation.flint_protocol_version == crate::FLINT_PROTOCOL_VERSION
                && negotiation.symbol_protocol_version == crate::SYMBOL_PROTOCOL_VERSION
                && negotiation.symbol_schema_version == crate::SYMBOL_SCHEMA_VERSION
                && negotiation.event_schema_version == crate::EVENT_SCHEMA_VERSION;
            if !compatible {
                session.negotiation_refused = true;
                return Response::err(
                    request.id,
                    SymbolError::new(
                        SymbolErrorCode::OperationUnsupported,
                        format!(
                            "protocol version mismatch: client requested flint={}/symbol={}/schema={}/event={}",
                            negotiation.flint_protocol_version,
                            negotiation.symbol_protocol_version,
                            negotiation.symbol_schema_version,
                            negotiation.event_schema_version,
                        ),
                    ),
                );
            }
            session.initialized = true;
            Response::ok(request.id, ServerNegotiation::new(&symbols.describe()))
        }
        Err(error) => Response::err(
            request.id,
            SymbolError::new(
                SymbolErrorCode::RequestInvalid,
                format!("invalid initialize params: {error}"),
            ),
        ),
    }
}

/// Runs one batched read/rename-prepare call with cancellation bookkeeping.
async fn read_operation(
    session: &mut Session,
    symbols: &ProjectSymbols,
    request: Request,
) -> Response {
    let correlation_id = request
        .params
        .get("correlationId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let cancellation = SymbolCancellation::new();
    if let Some(correlation_id) = &correlation_id {
        session
            .cancellations
            .insert(correlation_id.clone(), cancellation.clone());
    }
    let outcome =
        run_read_operation(symbols, request.method.as_str(), request.params, cancellation).await;
    if let Some(correlation_id) = &correlation_id {
        session.cancellations.remove(correlation_id);
    }
    match outcome {
        Ok(result) => Response::ok(request.id, result),
        Err(error) => Response::err(request.id, error),
    }
}

async fn run_read_operation(
    symbols: &ProjectSymbols,
    method: &str,
    params: Value,
    cancellation: SymbolCancellation,
) -> Result<Value, SymbolError> {
    match method {
        OVERVIEW_METHOD => {
            let request =
                serde_json::from_value(params).map_err(|error| invalid_params("overview", error))?;
            serialize(symbols.overview(request, cancellation).await?)
        }
        FIND_METHOD => {
            let request =
                serde_json::from_value(params).map_err(|error| invalid_params("find", error))?;
            serialize(symbols.find(request, cancellation).await?)
        }
        REFERENCES_METHOD => {
            let request =
                serde_json::from_value(params).map_err(|error| invalid_params("references", error))?;
            serialize(symbols.references(request, cancellation).await?)
        }
        RENAME_PREPARE_METHOD => {
            let request = serde_json::from_value(params)
                .map_err(|error| invalid_params("rename.prepare", error))?;
            serialize(symbols.prepare_rename(request, cancellation).await?)
        }
        other => Err(SymbolError::new(
            SymbolErrorCode::OperationUnsupported,
            format!("unknown read operation: {other}"),
        )),
    }
}

fn serialize(value: impl serde::Serialize) -> Result<Value, SymbolError> {
    serde_json::to_value(value)
        .map_err(|error| SymbolError::new(SymbolErrorCode::InternalError, error.to_string()))
}

async fn plain<T, E>(
    future: impl std::future::Future<Output = Result<T, E>>,
    id: RequestId,
) -> Response
where
    T: serde::Serialize,
    SymbolError: From<E>,
{
    match future.await {
        Ok(result) => Response::ok(id, result),
        Err(error) => Response::err(id, SymbolError::from(error)),
    }
}

fn invalid_params(operation: &str, error: serde_json::Error) -> SymbolError {
    SymbolError::new(
        SymbolErrorCode::RequestInvalid,
        format!("invalid {operation} params: {error}"),
    )
}

/// Convenience binding for the CLI: serve over stdio for one opened project.
pub async fn serve_stdio(
    symbols: ProjectSymbols,
    approvals: Arc<dyn flint_symbols::SymbolApprovalControl>,
    events: broadcast::Receiver<Value>,
) -> Result<(), ServeError> {
    serve(tokio::io::stdin(), tokio::io::stdout(), symbols, approvals, events).await
}

/// Host-side bridge from the runtime event stream to the protocol wire.
/// Only symbol-plane events cross this boundary; ordinary command events
/// never become protocol notifications.
pub fn symbol_event_channel(
) -> (Arc<dyn flint_runtime::EventSink>, broadcast::Receiver<Value>) {
    let (tx, rx) = broadcast::channel(64);
    let sink = SymbolProtocolEventSink { events: tx };
    (Arc::new(sink), rx)
}

struct SymbolProtocolEventSink {
    events: broadcast::Sender<Value>,
}

#[async_trait::async_trait]
impl flint_runtime::EventSink for SymbolProtocolEventSink {
    async fn emit(&self, event: flint_runtime::RuntimeEvent) -> Result<(), flint_runtime::HostError> {
        if let flint_runtime::RuntimeEvent::Symbol(payload) = event {
            let value = serde_json::to_value(&payload).map_err(|error| {
                flint_runtime::HostError {
                    code: "event_encode".into(),
                    message: error.to_string(),
                }
            })?;
            let _ = self.events.send(value);
        }
        Ok(())
    }
}
