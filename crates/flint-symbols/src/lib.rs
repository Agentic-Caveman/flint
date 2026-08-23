//! Host-neutral semantic symbol intelligence for Flint.

pub mod client;
pub mod config;
pub mod detection;
pub mod error;
pub mod framing;
pub mod host;
pub mod limits;
mod name_path;
mod types;

pub use client::{ClientHooks, LspClient, OperationKind};
pub use config::{
    parse_settings, EffectiveSymbols, LanguageSelection, SymbolSettingsRequest,
    SETTINGS_SCHEMA_VERSION,
};
pub use detection::{detect, CoverageReason, DetectedLanguage, DetectionResult};
pub use error::{SymbolError, SymbolErrorCode, SymbolSteer, SymbolSteerKind};
pub use host::{
    SymbolApprovalControl, SymbolApprovalRequester, SymbolCapabilityResolver, SymbolClock,
    SymbolEventSink, SymbolEvidenceSink, SymbolInstaller, SymbolProcessSupervisor,
    SymbolWorkspaceMutationSource, SymbolWorkspaceMutator, SymbolWorkspaceReader,
    SymbolWorkspaceTreeReader,
};
pub use name_path::{disambiguate_overloads, NameMatchMode, NamePath, OverloadCandidate};
pub use types::{
    CacheMetadata, CacheState, Completeness, FindReferencesQuery, FindReferencesRequest,
    FindSymbolQuery, FindSymbolRequest, IncompleteReason, LanguageKey, MatchMode, NormalizedSymbol,
    OverviewQuery, OverviewRequest, RenameSymbolRequest, SourcePosition, SourceRange, SymbolKind,
    SymbolTarget,
};
