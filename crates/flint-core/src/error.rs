use crate::ast::Span;
use crate::steer::Steer;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ParseError,
    UnsupportedConstruct,
    InvalidExpansion,
    ArithmeticError,
    InvalidPath,
    IoDenied,
    PolicyDenied,
    ApprovalRequired,
    UnsupportedOption,
    CapabilityRequired,
    CapabilityUnknown,
    CapabilityDrift,
    CapabilitySpawnFailed,
    NetworkDenied,
    SecretEgressDenied,
    NetworkLimitExceeded,
    ArchiveLimitExceeded,
    TimedOut,
    Cancelled,
    OutputLimitExceeded,
    CleanupFailed,
    InternalError,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FlintError {
    pub code: ErrorCode,
    pub message: String,
    pub span: Option<Span>,
    pub construct: Option<String>,
    pub steer: Option<Steer>,
    pub cleanup_complete: Option<bool>,
}

impl FlintError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            span: None,
            construct: None,
            steer: None,
            cleanup_complete: None,
        }
    }
    pub fn at(mut self, span: Span) -> Self {
        self.span = Some(span);
        self
    }
    pub fn construct(mut self, name: impl Into<String>) -> Self {
        self.construct = Some(name.into());
        self
    }
    pub fn with_steer(mut self, steer: Steer) -> Self {
        self.steer = Some(steer);
        self
    }
    pub fn cleanup(mut self, complete: bool) -> Self {
        self.cleanup_complete = Some(complete);
        self
    }
    pub fn details(&self) -> BTreeMap<String, String> {
        BTreeMap::from([(String::from("code"), self.code.to_string())])
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::ParseError => "parse_error",
            Self::UnsupportedConstruct => "unsupported_construct",
            Self::InvalidExpansion => "invalid_expansion",
            Self::ArithmeticError => "arithmetic_error",
            Self::InvalidPath => "invalid_path",
            Self::IoDenied => "io_denied",
            Self::PolicyDenied => "policy_denied",
            Self::ApprovalRequired => "approval_required",
            Self::UnsupportedOption => "unsupported_option",
            Self::CapabilityRequired => "capability_required",
            Self::CapabilityUnknown => "capability_unknown",
            Self::CapabilityDrift => "capability_drift",
            Self::CapabilitySpawnFailed => "capability_spawn_failed",
            Self::NetworkDenied => "network_denied",
            Self::SecretEgressDenied => "secret_egress_denied",
            Self::NetworkLimitExceeded => "network_limit_exceeded",
            Self::ArchiveLimitExceeded => "archive_limit_exceeded",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::OutputLimitExceeded => "output_limit_exceeded",
            Self::CleanupFailed => "cleanup_failed",
            Self::InternalError => "internal_error",
        };
        f.write_str(value)
    }
}
impl fmt::Display for FlintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)?;
        if let Some(construct) = &self.construct {
            write!(f, " (construct: {construct})")?;
        }
        Ok(())
    }
}
impl std::error::Error for FlintError {}
