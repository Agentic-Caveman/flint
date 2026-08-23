//! Normative limits for symbol intelligence operations.
//!
//! Every bound here has a typed terminal outcome when exceeded; nothing in the
//! symbol engine grows without a tested ceiling.

use crate::error::{SymbolError, SymbolErrorCode};

/// Batched query count for overview and find requests.
pub const MAX_QUERIES_READ: usize = 64;
/// Batched query count for reference requests.
pub const MAX_QUERIES_REFERENCES: usize = 32;

/// Hierarchy depth range (0 = direct children only).
pub const MIN_DEPTH: u32 = 0;
pub const MAX_DEPTH: u32 = 4;

/// `get_symbols_overview` limit defaults to 100 and is capped at 200.
pub const DEFAULT_OVERVIEW_LIMIT: u32 = 100;
pub const MAX_OVERVIEW_LIMIT: u32 = 200;
/// `find_symbol` limit defaults to 50 and is capped at 200.
pub const DEFAULT_FIND_LIMIT: u32 = 50;
pub const MAX_FIND_LIMIT: u32 = 200;
/// `find_references` limit defaults to 100 and is capped at 500.
pub const DEFAULT_REFERENCES_LIMIT: u32 = 100;
pub const MAX_REFERENCES_LIMIT: u32 = 500;

/// Reference context lines default to 2 and are capped at 10.
pub const DEFAULT_CONTEXT_LINES: u32 = 2;
pub const MAX_CONTEXT_LINES: u32 = 10;

/// One extracted symbol body is limited to 32 KiB before explicit truncation.
pub const BODY_LIMIT_BYTES: usize = 32 * 1024;
/// One serialized model-facing result is limited to 256 KiB.
pub const RESULT_LIMIT_BYTES: usize = 256 * 1024;

/// The per-project symbol-address registry caps at 50,000 handles or 64 MiB.
pub const HANDLE_REGISTRY_MAX_ENTRIES: usize = 50_000;
pub const HANDLE_REGISTRY_MAX_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn validate_depth(depth: u32) -> Result<(), SymbolError> {
    if depth > MAX_DEPTH {
        return Err(SymbolError::new(
            SymbolErrorCode::RequestInvalid,
            format!("depth must be between {MIN_DEPTH} and {MAX_DEPTH}"),
        ));
    }
    Ok(())
}

pub(crate) fn validate_limit(limit: u32, max: u32) -> Result<(), SymbolError> {
    if limit == 0 || limit > max {
        return Err(SymbolError::new(
            SymbolErrorCode::RequestInvalid,
            format!("limit must be between 1 and {max}"),
        ));
    }
    Ok(())
}
