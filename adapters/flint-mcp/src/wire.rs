//! Bounded newline-delimited JSON transport for MCP stdio.

use flint_symbols::{SymbolError, SymbolErrorCode};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_JSON_NESTING: usize = 128;

pub fn violation(message: impl Into<String>) -> SymbolError {
    SymbolError::new(SymbolErrorCode::ProtocolViolation, message)
}

/// Stateful reader; bytes following one newline remain available for the
/// next message instead of being discarded.
pub struct LineReader<R> {
    inner: R,
    buffer: Vec<u8>,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buffer: Vec::with_capacity(4096),
        }
    }

    pub async fn read_message(&mut self) -> Result<Option<Value>, SymbolError> {
        loop {
            if let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
                if position > MAX_LINE_BYTES {
                    return Err(violation(format!("MCP message exceeds {MAX_LINE_BYTES} bytes")));
                }
                let mut line = self.buffer.drain(..=position).collect::<Vec<_>>();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let text = std::str::from_utf8(&line)
                    .map_err(|_| violation("MCP message is not UTF-8"))?;
                let value: Value = serde_json::from_str(text)
                    .map_err(|error| violation(format!("malformed MCP JSON: {error}")))?;
                ensure_nesting(&value, 1)?;
                return Ok(Some(value));
            }
            if self.buffer.len() > MAX_LINE_BYTES {
                return Err(violation(format!("MCP message exceeds {MAX_LINE_BYTES} bytes")));
            }
            let mut chunk = [0u8; 4096];
            let read = self
                .inner
                .read(&mut chunk)
                .await
                .map_err(|error| violation(format!("read failed: {error}")))?;
            if read == 0 {
                if self.buffer.is_empty() {
                    return Ok(None);
                }
                return Err(violation("stream ended inside an MCP message"));
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }
}

fn ensure_nesting(value: &Value, depth: usize) -> Result<(), SymbolError> {
    if depth > MAX_JSON_NESTING {
        return Err(violation(format!(
            "MCP JSON nesting exceeds {MAX_JSON_NESTING}"
        )));
    }
    match value {
        Value::Array(values) => {
            for value in values {
                ensure_nesting(value, depth + 1)?;
            }
        }
        Value::Object(values) => {
            for value in values.values() {
                ensure_nesting(value, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub async fn write_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Value,
) -> Result<(), SymbolError> {
    let mut line = serde_json::to_vec(message)
        .map_err(|error| violation(format!("encode failed: {error}")))?;
    if line.len() > MAX_LINE_BYTES {
        return Err(violation(format!("MCP output exceeds {MAX_LINE_BYTES} bytes")));
    }
    line.push(b'\n');
    writer
        .write_all(&line)
        .await
        .map_err(|error| violation(format!("write failed: {error}")))?;
    writer
        .flush()
        .await
        .map_err(|error| violation(format!("flush failed: {error}")))?;
    Ok(())
}
