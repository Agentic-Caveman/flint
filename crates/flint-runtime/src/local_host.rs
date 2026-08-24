use crate::api::FlintRuntime;
use crate::evidence::EvidenceEvent;
use crate::host::*;
use async_trait::async_trait;
use flint_core::FlintError;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

pub struct LocalHostOptions {
    pub workspace_root: PathBuf,
    pub state_root: PathBuf,
    pub noninteractive: bool,
}
pub struct LocalHost {
    runtime: FlintRuntime,
    #[cfg(feature = "symbols")]
    symbol_approval: Arc<crate::symbols::SymbolApprovalBroker>,
}

impl LocalHost {
    pub async fn open(options: LocalHostOptions) -> Result<Self, FlintError> {
        Self::open_with_event_tee(options, None).await
    }

    /// Open the local host with an additional event receiver (a protocol
    /// server's bridge). Ordinary behavior is unchanged without one.
    pub async fn open_with_event_tee(
        options: LocalHostOptions,
        event_tee: Option<Arc<dyn EventSink>>,
    ) -> Result<Self, FlintError> {
        let workspace = crate::filesystem::canonicalize_or_create(&options.workspace_root)
            .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
        let prospective_state = crate::filesystem::canonicalize_for_create(&options.state_root)
            .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
        if prospective_state.starts_with(&workspace) {
            return Err(FlintError::new(
                flint_core::ErrorCode::InvalidPath,
                "state root cannot be nested in workspace",
            ));
        }
        let state = crate::filesystem::canonicalize_or_create(&options.state_root)
            .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
        if state.starts_with(&workspace) {
            return Err(FlintError::new(
                flint_core::ErrorCode::InvalidPath,
                "state root cannot be nested in workspace",
            ));
        }
        crate::filesystem::create_host_directory(&state.join("evidence"))
            .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
        let capabilities = load_capabilities(&state.join("capabilities-v1.json"))?;
        let evidence = Arc::new(LocalEvidenceSink {
            path: state.join("evidence/events.jsonl"),
            lock: Mutex::new(()),
        });
        let events: Arc<dyn EventSink> = match event_tee {
            Some(tee) => Arc::new(TeeEventSink { sinks: vec![Arc::new(LocalEventSink), tee] }),
            None => Arc::new(LocalEventSink),
        };
        let policy = Arc::new(LocalPolicy { workspace: workspace.clone() });
        let resolver = Arc::new(LocalCapabilities { capabilities });
        let mutations = Arc::new(LocalMutationSink);
        let builder = FlintRuntime::builder()
            .policy_engine(policy)
            .capability_resolver(resolver)
            .evidence_sink(evidence)
            .event_sink(events)
            .mutation_sink(mutations);
        #[cfg(feature = "symbols")]
        let symbol_approval = Arc::new(crate::symbols::SymbolApprovalBroker::default());
        #[cfg(feature = "symbols")]
        let builder = builder
            .symbol_session_provider(Arc::new(LocalSymbolSessions))
            .symbol_trust_provider(Arc::new(LocalSymbolTrust { workspace }))
            .symbol_approval_broker(symbol_approval.clone())
            .symbol_artifact_provider(Arc::new(LocalSymbolArtifacts))
            .symbol_state_root(state.clone());
        let runtime = builder
            .build()
            .map_err(|e| {
                FlintError::new(
                    flint_core::ErrorCode::InternalError,
                    format!("missing host services: {:?}", e.missing),
                )
            })?;
        Ok(Self {
            runtime,
            #[cfg(feature = "symbols")]
            symbol_approval,
        })
    }
    pub fn runtime(&self) -> &FlintRuntime {
        &self.runtime
    }
    #[cfg(feature = "symbols")]
    pub fn symbol_approval_control(&self) -> Arc<crate::symbols::SymbolApprovalBroker> {
        self.symbol_approval.clone()
    }
}

#[cfg(feature = "symbols")]
struct LocalSymbolTrust {
    workspace: PathBuf,
}

#[cfg(feature = "symbols")]
#[async_trait]
impl crate::symbols::SymbolTrustProvider for LocalSymbolTrust {
    async fn is_trusted(&self, project: &flint_core::CanonicalProjectIdentity) -> bool {
        project.canonical_root == self.workspace
    }
}

#[cfg(feature = "symbols")]
struct LocalSymbolSessions;

#[cfg(feature = "symbols")]
#[async_trait]
impl crate::symbols::SymbolSessionProvider for LocalSymbolSessions {
    async fn session_config(
        &self,
        _project: &flint_core::CanonicalProjectIdentity,
        _language: flint_symbols::LanguageKey,
    ) -> Result<flint_symbols::LanguageSessionConfig, flint_symbols::SymbolError> {
        Err(flint_symbols::SymbolError::new(
            flint_symbols::SymbolErrorCode::ComponentMissing,
            "the standalone production component catalog is not installed",
        ))
    }
}

#[cfg(feature = "symbols")]
struct LocalSymbolArtifacts;

#[cfg(feature = "symbols")]
#[async_trait]
impl flint_symbols::ComponentArtifactProvider for LocalSymbolArtifacts {
    async fn fetch_manifest(
        &self,
        _record: &flint_symbols::CatalogRecord,
    ) -> Result<Vec<u8>, flint_symbols::SymbolError> {
        Err(flint_symbols::SymbolError::new(
            flint_symbols::SymbolErrorCode::ComponentMissing,
            "no standalone catalog manifest is available",
        ))
    }

    async fn fetch_artifact(
        &self,
        _record: &flint_symbols::CatalogRecord,
    ) -> Result<Vec<u8>, flint_symbols::SymbolError> {
        Err(flint_symbols::SymbolError::new(
            flint_symbols::SymbolErrorCode::ComponentMissing,
            "no standalone catalog artifact is available",
        ))
    }
}

fn load_capabilities(path: &Path) -> Result<BTreeMap<String, CapabilityGrant>, FlintError> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let bytes = fs::read(path)
        .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| FlintError::new(flint_core::ErrorCode::InternalError, e.to_string()))?;
    let object = value.as_object().ok_or_else(|| {
        FlintError::new(
            flint_core::ErrorCode::InternalError,
            "capability registry must be an object",
        )
    })?;
    if object
        .keys()
        .any(|key| key != "schemaVersion" && key != "commands")
    {
        return Err(FlintError::new(
            flint_core::ErrorCode::InternalError,
            "unknown capability registry field",
        ));
    }
    if object.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
        return Err(FlintError::new(
            flint_core::ErrorCode::InternalError,
            "unsupported capability schema",
        ));
    }
    let commands = object
        .get("commands")
        .and_then(Value::as_object)
        .ok_or_else(|| FlintError::new(flint_core::ErrorCode::InternalError, "capability commands must be an object"))?;
    let mut result = BTreeMap::new();
    for (name, item) in commands {
            let item = item.as_object().ok_or_else(|| {
                FlintError::new(
                    flint_core::ErrorCode::InternalError,
                    "capability entry must be an object",
                )
            })?;
            if item
                .keys()
                .any(|key| key != "executable" && key != "sha256" && key != "environment")
            {
                return Err(FlintError::new(
                    flint_core::ErrorCode::InternalError,
                    "unknown capability field",
                ));
            }
            let executable = PathBuf::from(
                item.get("executable")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        FlintError::new(
                            flint_core::ErrorCode::InternalError,
                            "capability executable missing",
                        )
                    })?,
            );
            if !executable.is_absolute() {
                return Err(FlintError::new(
                    flint_core::ErrorCode::InvalidPath,
                    "capability executable must be absolute",
                ));
            }
            let sha256 = item
                .get("sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    FlintError::new(
                        flint_core::ErrorCode::InternalError,
                        "capability digest missing",
                    )
                })?
                .to_string();
            if sha256.len() != 64
                || !sha256
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            {
                return Err(FlintError::new(
                    flint_core::ErrorCode::InternalError,
                    "capability digest must be lowercase SHA-256",
                ));
            }
            let environment = match item.get("environment") {
                None => BTreeMap::new(),
                Some(Value::Object(values)) => values
                    .iter()
                    .map(|(key, value)| {
                        value
                            .as_str()
                            .map(|value| (key.clone(), value.to_string()))
                            .ok_or_else(|| {
                                FlintError::new(
                                    flint_core::ErrorCode::InternalError,
                                    "capability environment values must be strings",
                                )
                            })
                    })
                    .collect::<Result<_, _>>()?,
                Some(_) => {
                    return Err(FlintError::new(
                        flint_core::ErrorCode::InternalError,
                        "capability environment must be an object",
                    ))
                }
            };
            result.insert(
                name.clone(),
                CapabilityGrant {
                    command: name.clone(),
                    executable,
                    sha256,
                    environment,
                },
            );
    }
    Ok(result)
}

struct LocalPolicy {
    workspace: PathBuf,
}
#[async_trait]
impl PolicyEngine for LocalPolicy {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        let is_network = matches!(&request, AuthorizationRequest::NetworkConnect { .. });
        let allowed = match request {
            AuthorizationRequest::FileRead { path, .. }
            | AuthorizationRequest::FileWrite { path, .. }
            | AuthorizationRequest::FileDelete { path, .. } => {
                path == Path::new("NUL")
                    || crate::policy::allows_workspace(&self.workspace, &path)
            }
            AuthorizationRequest::ArchiveExpand {
                source,
                destination,
                ..
            } => {
                crate::policy::allows_workspace(&self.workspace, &source)
                    && crate::policy::allows_workspace(&self.workspace, &destination)
            }
            AuthorizationRequest::NetworkConnect { url, .. } => url::Url::parse(&url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .map(|host| {
                    host.eq_ignore_ascii_case("localhost")
                        || host
                            .parse::<std::net::IpAddr>()
                            .map(|address| address.is_loopback())
                            .unwrap_or(false)
                })
                .unwrap_or(false),
            AuthorizationRequest::ExternalProcess { cwd, .. } => {
                crate::policy::allows_workspace(&self.workspace, &cwd)
            }
        };
        if allowed {
            Ok(PolicyDecision::Allow)
        } else {
            Ok(PolicyDecision::Deny {
                code: if is_network {
                    flint_core::ErrorCode::NetworkDenied
                } else {
                    flint_core::ErrorCode::PolicyDenied
                },
                reason: "effect is outside the standalone local policy".into(),
                steer: Some(flint_core::Steer::new("use_local_workspace_or_loopback")),
            })
        }
    }
}
struct LocalCapabilities {
    capabilities: BTreeMap<String, CapabilityGrant>,
}
#[async_trait]
impl CapabilityResolver for LocalCapabilities {
    async fn resolve(&self, request: CapabilityRequest) -> Result<CapabilityResolution, HostError> {
        Ok(self
            .capabilities
            .get(&request.command)
            .cloned()
            .map(CapabilityResolution::Granted)
            .unwrap_or(CapabilityResolution::KnownUnavailable(request)))
    }
}
struct LocalEvidenceSink {
    path: PathBuf,
    lock: Mutex<()>,
}
#[async_trait]
impl EvidenceSink for LocalEvidenceSink {
    async fn append(&self, event: EvidenceEvent) -> Result<(), HostError> {
        let _guard = self.lock.lock().await;
        let line = serde_json::to_string(&event).map_err(|e| HostError {
            code: "internal_error".into(),
            message: e.to_string(),
        })?;
        crate::filesystem::append_host_line(&self.path, &line)
            .map_err(|e| HostError {
                code: "io_denied".into(),
                message: e.to_string(),
            })
    }
}
struct LocalEventSink;
#[async_trait]
impl EventSink for LocalEventSink {
    async fn emit(&self, _event: RuntimeEvent) -> Result<(), HostError> {
        Ok(())
    }
}
struct TeeEventSink {
    sinks: Vec<Arc<dyn EventSink>>,
}
#[async_trait]
impl EventSink for TeeEventSink {
    async fn emit(&self, event: RuntimeEvent) -> Result<(), HostError> {
        for sink in &self.sinks {
            sink.emit(event.clone()).await?;
        }
        Ok(())
    }
}
struct LocalMutationSink;
#[async_trait]
impl WorkspaceMutationSink for LocalMutationSink {
    async fn append(&self, _event: WorkspaceMutationEvent) -> Result<(), HostError> {
        Ok(())
    }
}
