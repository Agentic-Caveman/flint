use async_trait::async_trait;
use flint_core::{ErrorCode, Steer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostError {
    pub code: String,
    pub message: String,
}

// Not `Deserialize`: the borrowed names are compile-time constants, never parsed back.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuilderError {
    pub missing: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AuthorizationRequest {
    FileRead {
        execution_id: String,
        path: PathBuf,
    },
    FileWrite {
        execution_id: String,
        path: PathBuf,
    },
    FileDelete {
        execution_id: String,
        path: PathBuf,
    },
    NetworkConnect {
        execution_id: String,
        url: String,
    },
    ExternalProcess {
        execution_id: String,
        command: String,
        executable: PathBuf,
        cwd: PathBuf,
    },
    ArchiveExpand {
        execution_id: String,
        source: PathBuf,
        destination: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PolicyDecision {
    Allow,
    Deny {
        code: ErrorCode,
        reason: String,
        steer: Option<Steer>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityRequest {
    pub execution_id: String,
    pub command: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CapabilityResolution {
    Granted(CapabilityGrant),
    KnownUnavailable(CapabilityRequest),
    Denied { reason: String },
    Unknown,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityGrant {
    pub command: String,
    pub executable: PathBuf,
    pub sha256: String,
    pub environment: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeEvent {
    Started {
        execution_id: String,
    },
    Stdout {
        execution_id: String,
        bytes: Vec<u8>,
    },
    Stderr {
        execution_id: String,
        bytes: Vec<u8>,
    },
    Evidence(crate::evidence::EvidenceEvent),
    Finished {
        execution_id: String,
        outcome: crate::api::ExecutionOutcome,
    },
    #[cfg(feature = "symbols")]
    Symbol(flint_symbols::SymbolRuntimeEvent),
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMutationEvent {
    pub project_root: PathBuf,
    pub epoch: u64,
    pub operation_id: String,
    pub paths: Vec<PathBuf>,
    pub complete: bool,
}

#[async_trait]
pub trait PolicyEngine: Send + Sync {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError>;
}
#[async_trait]
pub trait CapabilityResolver: Send + Sync {
    async fn resolve(&self, request: CapabilityRequest) -> Result<CapabilityResolution, HostError>;
}
#[async_trait]
pub trait EvidenceSink: Send + Sync {
    async fn append(&self, event: crate::evidence::EvidenceEvent) -> Result<(), HostError>;
}
#[async_trait]
pub trait EventSink: Send + Sync {
    async fn emit(&self, event: RuntimeEvent) -> Result<(), HostError>;
}
#[async_trait]
pub trait WorkspaceMutationSink: Send + Sync {
    async fn append(&self, event: WorkspaceMutationEvent) -> Result<(), HostError>;
}
