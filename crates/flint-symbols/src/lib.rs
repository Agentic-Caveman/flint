//! Host-neutral semantic symbol intelligence for Flint.

pub mod client;
pub mod error;
pub mod framing;
pub mod host;
pub mod limits;
mod name_path;
mod types;

pub use error::{SymbolError, SymbolErrorCode, SymbolSteer, SymbolSteerKind};
pub use host::{
    SymbolApprovalControl, SymbolApprovalRequester, SymbolCapabilityResolver, SymbolClock,
    SymbolEventSink, SymbolEvidenceSink, SymbolInstaller, SymbolProcessSupervisor,
    SymbolWorkspaceMutationSource, SymbolWorkspaceMutator, SymbolWorkspaceReader,
};
pub use name_path::{disambiguate_overloads, NameMatchMode, NamePath, OverloadCandidate};
pub use client::{ClientHooks, LspClient, OperationKind};
pub use types::{
    CacheMetadata, CacheState, Completeness, FindReferencesQuery, FindReferencesRequest,
    FindSymbolQuery, FindSymbolRequest, IncompleteReason, LanguageKey, MatchMode, NormalizedSymbol,
    OverviewQuery, OverviewRequest, RenameSymbolRequest, SourcePosition, SourceRange, SymbolKind,
    SymbolTarget,
};
