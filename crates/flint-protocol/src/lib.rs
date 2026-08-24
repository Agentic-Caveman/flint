//! Versioned standalone Flint protocol surface.
//!
//! Envelopes wrap public runtime/symbol types only; LSP values never cross
//! this boundary. Framing reuses the tested symbol Content-Length codec.
//! The host-only `approval.respond` method exists on the wire but is never
//! advertised in any capability description.

pub mod message;
pub mod server;

pub use message::{
    ClientNegotiation, EventName, ProtocolErrorEnvelope, RequestId, ServerNegotiation,
    APPROVAL_RESPOND_METHOD, EVENT_SCHEMA_VERSION, FLINT_PROTOCOL_VERSION,
    SYMBOL_PROTOCOL_VERSION, SYMBOL_SCHEMA_VERSION,
};
pub use server::{serve, serve_stdio, ServeError, ServerContext, symbol_event_channel};
