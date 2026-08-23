//! Host capability seams owned by flint-symbols.
//!
//! Upper layers implement these traits; the symbol engine only depends on
//! the trait surfaces defined here.

use crate::error::SymbolError;
use crate::types::LanguageKey;
use async_trait::async_trait;
use flint_core::WorkspaceMutationEventV2;
use std::path::{Path, PathBuf};

#[async_trait]
pub trait SymbolCapabilityResolver: Send + Sync {
    async fn capabilities(&self, language: LanguageKey) -> Result<Vec<String>, SymbolError>;
}

#[async_trait]
pub trait SymbolProcessSupervisor: Send + Sync {
    async fn run_tool(
        &self,
        program: &str,
        args: &[String],
        working_directory: &Path,
    ) -> Result<i32, SymbolError>;
}

#[async_trait]
pub trait SymbolWorkspaceReader: Send + Sync {
    async fn read_text(&self, path: &Path) -> Result<String, SymbolError>;
    async fn exists(&self, path: &Path) -> Result<bool, SymbolError>;
}

#[async_trait]
pub trait SymbolWorkspaceMutator: Send + Sync {
    async fn write_text(&self, path: &Path, contents: &str) -> Result<(), SymbolError>;
}

#[async_trait]
pub trait SymbolWorkspaceMutationSource: Send + Sync {
    async fn next_event(&mut self) -> Option<WorkspaceMutationEventV2>;
}

#[async_trait]
pub trait SymbolEvidenceSink: Send + Sync {
    async fn record(&self, evidence_id: String, payload: String) -> Result<(), SymbolError>;
}

#[async_trait]
pub trait SymbolEventSink: Send + Sync {
    async fn emit(&self, event: String) -> Result<(), SymbolError>;
}

#[async_trait]
pub trait SymbolClock: Send + Sync {
    fn now_millis(&self) -> u64;
}

#[async_trait]
pub trait SymbolInstaller: Send + Sync {
    async fn install(&self, component: &str) -> Result<PathBuf, SymbolError>;
}

#[async_trait]
pub trait SymbolApprovalRequester: Send + Sync {
    async fn request_approval(&self, operation: &str) -> Result<bool, SymbolError>;
}

#[async_trait]
pub trait SymbolApprovalControl: Send + Sync {
    async fn set_approved(&mut self, operation: &str, approved: bool) -> Result<(), SymbolError>;
}
